//! 解码：symphonia 解 mp3 / flac / wav → 立体声 f32 交织帧；必要时 rubato 重采样到输出采样率。
//!
//! 流式：每次 `next_stereo` 只产出调用方要的帧数，内存占用恒定（与曲目长度无关）。

use std::collections::VecDeque;
use std::fs::File;
use std::path::Path;

use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{Decoder, DecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// 重采样每批处理帧数
const RS_CHUNK: usize = 1024;

/// 打开文件时探测到的信息
#[derive(Clone, Debug)]
pub struct TrackInfo {
    pub sample_rate: u32,
    pub channels: usize,
}

pub struct TrackDecoder {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    pub info: TrackInfo,
    out_rate: u32,
    resampler: Option<SincFixedIn<f32>>,
    /// 重采样输入侧的交织立体声缓存
    in_buf: Vec<f32>,
    /// 重采样输出侧尚未交付的交织立体声
    pending: VecDeque<f32>,
    /// 重采样比率 = 输出 / 输入
    ratio: f64,
    /// 已送入重采样器的输入帧数 / 已产出的输出帧数
    in_total: u64,
    out_total: u64,
    eof: bool,
    flushed: bool,
    /// EOF 后还需要喂多少个零块把重采样器延迟线冲干净
    flush_left: u8,
    /// 解码包大于请求量时的剩余样本（不丢帧、也不超发）
    carry: VecDeque<f32>,
}

impl TrackDecoder {
    pub fn open(path: &Path, out_rate: u32) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("无法打开文件 {}：{e}", path.display()))?;
        let mss = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let fmt_opts = FormatOptions { enable_gapless: true, ..Default::default() };
        let meta_opts = MetadataOptions::default();
        let probed = symphonia::default::get_probe()
            .format(&hint, mss, &fmt_opts, &meta_opts)
            .map_err(|e| format!("无法识别音频格式 {}：{e}", path.display()))?;
        let reader = probed.format;
        let track = reader
            .default_track()
            .ok_or_else(|| format!("文件里没有可解码的音轨：{}", path.display()))?;
        let track_id = track.id;
        let params = track.codec_params.clone();
        let sample_rate = params
            .sample_rate
            .ok_or_else(|| format!("音轨缺少采样率信息：{}", path.display()))?;
        let channels = params.channels.map(|c| c.count()).unwrap_or(2).max(1);
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|e| format!("不支持的编码 {}：{e}", path.display()))?;

        let resampler = if sample_rate != out_rate {
            let ratio = out_rate as f64 / sample_rate as f64;
            let f_cutoff = (0.95 * ratio.min(1.0)) as f32;
            let rs_params = SincInterpolationParameters {
                sinc_len: 128,
                f_cutoff,
                oversampling_factor: 128,
                interpolation: SincInterpolationType::Linear,
                window: WindowFunction::BlackmanHarris2,
            };
            let rs = SincFixedIn::<f32>::new(ratio, 1.1, rs_params, RS_CHUNK, 2)
                .map_err(|e| format!("初始化重采样器失败：{e}"))?;
            Some(rs)
        } else {
            None
        };

        Ok(TrackDecoder {
            reader,
            decoder,
            track_id,
            info: TrackInfo { sample_rate, channels },
            out_rate,
            resampler,
            in_buf: Vec::with_capacity(RS_CHUNK * 2),
            pending: VecDeque::with_capacity(RS_CHUNK * 4),
            ratio: out_rate as f64 / sample_rate as f64,
            in_total: 0,
            out_total: 0,
            eof: false,
            flushed: false,
            flush_left: 0,
            carry: VecDeque::new(),
        })
    }

    /// 是否正在重采样（输入采样率 ≠ 输出采样率）
    pub fn resampling(&self) -> bool {
        self.resampler.is_some()
    }

    /// 解包，把立体声交织样本追加到 `dst`，直到达到 `want_samples` 或 EOF。
    /// 保证 `dst.len()` 不超过 `want_samples`（多余的样本留在 `carry` 里下次交付）。
    fn decode_some(&mut self, dst: &mut Vec<f32>, want_samples: usize) -> Result<(), String> {
        while dst.len() < want_samples {
            match self.carry.pop_front() {
                Some(v) => dst.push(v),
                None => break,
            }
        }
        while dst.len() < want_samples && !self.eof {
            match self.reader.next_packet() {
                Ok(packet) => {
                    if packet.track_id() != self.track_id {
                        continue;
                    }
                    match self.decoder.decode(&packet) {
                        Ok(decoded) => {
                            let spec: SignalSpec = *decoded.spec();
                            let frames = decoded.frames();
                            let ch = spec.channels.count();
                            let mut sb = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
                            sb.copy_interleaved_ref(decoded);
                            let s = sb.samples();
                            for f in 0..frames {
                                let base = f * ch;
                                let l = s[base];
                                let r = if ch > 1 { s[base + 1] } else { l };
                                if dst.len() + 2 <= want_samples {
                                    dst.push(l);
                                    dst.push(r);
                                } else {
                                    self.carry.push_back(l);
                                    self.carry.push_back(r);
                                }
                            }
                        }
                        Err(SymError::DecodeError(_)) => continue, // 坏帧跳过，继续后面的
                        Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                            self.eof = true;
                        }
                        Err(e) => return Err(format!("解码失败：{e}")),
                    }
                }
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    self.eof = true;
                }
                Err(SymError::ResetRequired) => {
                    self.eof = true;
                }
                Err(e) => return Err(format!("读取失败：{e}")),
            }
        }
        Ok(())
    }

    /// 取最多 `max_frames` 个立体声帧写入 `out`（清空后写入）。返回实际帧数，0 表示结束。
    pub fn next_stereo(&mut self, out: &mut Vec<f32>, max_frames: usize) -> Result<usize, String> {
        out.clear();
        let want = max_frames * 2;
        if out.capacity() < want {
            out.reserve(want - out.capacity());
        }

        if self.resampler.is_none() {
            self.decode_some(out, want)?;
            return Ok(out.len() / 2);
        }

        // —— 重采样路径 ——
        while out.len() < want && !self.flushed {
            while out.len() < want {
                match self.pending.pop_front() {
                    Some(v) => out.push(v),
                    None => break,
                }
            }
            if out.len() >= want {
                break;
            }
            if self.pending.is_empty() {
                // 补满一批输入
                let mut in_buf = std::mem::take(&mut self.in_buf);
                in_buf.clear();
                let r = self.decode_some(&mut in_buf, RS_CHUNK * 2);
                self.in_buf = in_buf;
                r?;
                let frames_in = self.in_buf.len() / 2;
                if frames_in > 0 {
                    let mut l = Vec::with_capacity(frames_in);
                    let mut r = Vec::with_capacity(frames_in);
                    for f in 0..frames_in {
                        l.push(self.in_buf[f * 2]);
                        r.push(self.in_buf[f * 2 + 1]);
                    }
                    let res = self
                        .resampler
                        .as_mut()
                        .unwrap()
                        .process_partial(Some(&[l, r][..]), None)
                        .map_err(|e| format!("重采样失败：{e}"))?;
                    self.in_total += frames_in as u64;
                    // 理论输出帧数：输入帧数 × 比率。最后一块输入不足一整批时，
                    // 重采样器仍会产出整块（尾部补零），这里按理论长度截断
                    let expected = (self.in_total as f64 * self.ratio).round() as usize;
                    let room = expected.saturating_sub(self.out_total as usize);
                    self.push_resampled(&res, Some(room));
                } else if self.eof {
                    // 输入耗尽：rubato 的固定长度重采样器没有「自动清空」，
                    // 需要喂零块把延迟线冲出来，并按理论输出帧数截断，避免尾部多出静音
                    if self.flush_left == 0 && !self.flushed {
                        self.flush_left = 4;
                    }
                    let expected = (self.in_total as f64 * self.ratio).round() as u64;
                    if self.flush_left == 0 || self.out_total >= expected {
                        self.flushed = true;
                        continue;
                    }
                    self.flush_left -= 1;
                    let res = self
                        .resampler
                        .as_mut()
                        .unwrap()
                        .process_partial(None::<&[Vec<f32>]>, None)
                        .map_err(|e| format!("重采样 flush 失败：{e}"))?;
                    let remain = expected.saturating_sub(self.out_total) as usize;
                    let pushed = self.push_resampled(&res, Some(remain));
                    if pushed == 0 {
                        self.flushed = true;
                    }
                } else {
                    // decode_some 没有产出也没到 EOF：异常文件，避免死循环
                    self.flushed = true;
                }
            }
        }
        let _ = self.out_rate;
        Ok(out.len() / 2)
    }

    /// 把重采样结果压入待交付队列；`limit` 为本次最多接受的帧数。返回实际接受的帧数。
    fn push_resampled(&mut self, res: &[Vec<f32>], limit: Option<usize>) -> usize {
        let mut n = res.first().map(|c| c.len()).unwrap_or(0);
        if let Some(lim) = limit {
            n = n.min(lim);
        }
        let (l, r) = (&res[0], &res[1]);
        for i in 0..n {
            self.pending.push_back(l[i]);
            self.pending.push_back(r[i]);
        }
        self.out_total += n as u64;
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 生成 16-bit PCM 正弦 WAV 到临时文件
    fn write_wav(path: &Path, rate: u32, channels: u16, secs: f32, freq: f32) {
        let frames = (rate as f32 * secs) as u32;
        let data_len = frames * channels as u32 * 2;
        let mut f = File::create(path).unwrap();
        f.write_all(b"RIFF").unwrap();
        f.write_all(&(36 + data_len).to_le_bytes()).unwrap();
        f.write_all(b"WAVEfmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&channels.to_le_bytes()).unwrap();
        f.write_all(&rate.to_le_bytes()).unwrap();
        f.write_all(&(rate * channels as u32 * 2).to_le_bytes()).unwrap();
        f.write_all(&(channels * 2).to_le_bytes()).unwrap();
        f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap();
        f.write_all(&data_len.to_le_bytes()).unwrap();
        for i in 0..frames {
            let v = (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.5;
            let s = (v * 32767.0) as i16;
            for _ in 0..channels {
                f.write_all(&s.to_le_bytes()).unwrap();
            }
        }
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("md_engine_test_{name}"))
    }

    #[test]
    fn decodes_wav_without_resampling() {
        let p = tmp("44k.wav");
        write_wav(&p, 44100, 2, 1.0, 440.0);
        let mut d = TrackDecoder::open(&p, 44100).unwrap();
        assert!(!d.resampling());
        assert_eq!(d.info.sample_rate, 44100);
        assert_eq!(d.info.channels, 2);
        let mut out = Vec::new();
        let mut total = 0usize;
        let mut peak = 0.0f32;
        loop {
            let n = d.next_stereo(&mut out, 4096).unwrap();
            if n == 0 {
                break;
            }
            total += n;
            for &v in &out {
                peak = peak.max(v.abs());
            }
        }
        assert!((total as i32 - 44100).abs() <= 2, "total={total}");
        assert!((peak - 0.5).abs() < 0.02, "peak={peak}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn resamples_48k_to_44k1_with_right_length_and_pitch() {
        let p = tmp("48k.wav");
        write_wav(&p, 48000, 2, 1.0, 1000.0);
        let mut d = TrackDecoder::open(&p, 44100).unwrap();
        assert!(d.resampling());
        let mut out = Vec::new();
        let mut all = Vec::new();
        loop {
            let n = d.next_stereo(&mut out, 2048).unwrap();
            if n == 0 {
                break;
            }
            all.extend_from_slice(&out);
        }
        let frames = all.len() / 2;
        // 1 秒 48k → 44100 帧（允许重采样器首尾少量偏差）
        assert!((frames as i32 - 44100).abs() < 600, "frames={frames}");
        // 数过零点：1 kHz 正弦 1 秒 ≈ 2000 次过零
        let mut zc = 0;
        for f in 1..frames {
            if all[(f - 1) * 2] < 0.0 && all[f * 2] >= 0.0 {
                zc += 1;
            }
        }
        assert!((zc as i32 - 1000).abs() <= 3, "zc={zc}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn stereo_channels_are_independent() {
        let p = tmp("mono.wav");
        write_wav(&p, 44100, 1, 0.2, 440.0);
        let mut d = TrackDecoder::open(&p, 44100).unwrap();
        let mut out = Vec::new();
        let n = d.next_stereo(&mut out, 1024).unwrap();
        assert_eq!(n, 1024);
        for f in 0..n {
            assert_eq!(out[f * 2], out[f * 2 + 1]);
        }
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn missing_file_is_an_error_not_a_panic() {
        assert!(TrackDecoder::open(Path::new("/nonexistent/x.mp3"), 44100).is_err());
    }
}
