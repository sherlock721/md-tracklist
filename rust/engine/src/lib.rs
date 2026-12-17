//! MD 刻录排曲 · 对录台音频引擎（`md-engine`）
//!
//! 结构：
//! - **控制线程**（`Rt`）：持有 cpal 输出流、解码器、无锁环形缓冲的生产端；负责填数据、发事件
//! - **音频回调线程**（CoreAudio IO 线程，已提为实时时间约束线程）：
//!   从环形缓冲取样本 → 调音 DSP → 写设备缓冲 → 发布电平表到原子变量
//! - **界面线程**：只通过 [`EngineHandle`] 发命令 / 读原子变量，永不阻塞音频路径
//!
//! 设计要点：
//! - 全程 f32 立体声交织，输出采样率由我们指定（默认 44.1 kHz），源文件采样率不同则用
//!   rubato 高质量 sinc 重采样对齐，保证光纤那头永远是锁定的 44.1 kHz。
//! - 曲间静音 / 引导静音由引擎按**样本数**精确生成，不依赖 JS 定时器。

pub mod decode;
pub mod device;
pub mod dsp;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{bounded, unbounded, Receiver, RecvTimeoutError, Sender};
use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};

use decode::TrackDecoder;
use device::StreamRequest;
use dsp::{db_to_lin, Dsp, ToneGen};

pub use device::DeviceInfo;
pub use dsp::{BandKind, BandParams, DspParams, MeterFrame, ToneKind};

#[cfg(test)]
mod tests;

/// 对录序列里的一段：一首曲目，或一段纯静音（引导 / 曲间间隔）
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    /// 前端用来识别是哪一段的标识（曲目用 track id，静音段用 "gap" / "lead"）
    pub id: String,
    /// 音频文件路径；None = 静音段
    pub path: Option<String>,
    /// 静音段时长（秒），仅 path=None 时有效
    #[serde(default)]
    pub silence_secs: f64,
}

/// 引擎配置
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EngineConfig {
    /// 设备下标；None = 系统默认输出
    pub device: Option<usize>,
    /// 输出采样率 Hz（MD 光纤必须 44100）
    pub sample_rate: u32,
    /// 缓冲帧数（越小延迟越低、越吃调度）
    pub buffer_frames: u32,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig { device: None, sample_rate: 44100, buffer_frames: 512 }
    }
}

/// 引擎状态快照
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatus {
    pub state: String,
    pub device: String,
    pub sample_rate: u32,
    pub buffer_frames: u32,
    pub buffer_fixed: bool,
    pub channels: u16,
    pub sample_format: String,
    pub latency_ms: f32,
    pub ring_ms: f32,
    pub rt_priority: bool,
    pub tone: bool,
    pub resampling: bool,
    pub error: Option<String>,
}

impl Default for EngineStatus {
    fn default() -> Self {
        EngineStatus {
            state: "idle".into(),
            device: String::new(),
            sample_rate: 0,
            buffer_frames: 0,
            buffer_fixed: false,
            channels: 0,
            sample_format: String::new(),
            latency_ms: 0.0,
            ring_ms: 0.0,
            rt_priority: false,
            tone: false,
            resampling: false,
            error: None,
        }
    }
}

/// 引擎 → 界面的事件
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum EngineEvent {
    /// 某一段开始出声（index 为 `Item` 下标）
    Item { index: usize, id: String, resampled: bool, source_rate: u32 },
    /// 整条序列播完
    Ended,
    Error { message: String },
}

/// 电平表 / 播放进度快照（界面 30 Hz 轮询）
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeterSnapshot {
    pub peak_db: [f32; 2],
    pub hold_db: [f32; 2],
    pub rms_db: [f32; 2],
    pub limiter_gr_db: f32,
    pub clip: u64,
    pub xruns: u64,
    /// 已播出的帧数（含静音段），除以采样率即已对录秒数
    pub frames: u64,
    pub queued_frames: u32,
    pub state: String,
    pub tone: bool,
}

// ───────────────────────── 原子共享区 ─────────────────────────

const ST_IDLE: u8 = 0;
const ST_PLAYING: u8 = 1;
const ST_PAUSED: u8 = 2;

fn state_name(v: u8) -> &'static str {
    match v {
        ST_PLAYING => "playing",
        ST_PAUSED => "paused",
        _ => "idle",
    }
}

struct Shared {
    state: AtomicU8,
    tone_on: AtomicBool,
    tone_kind: AtomicU8,
    tone_freq: AtomicU32,
    tone_level: AtomicU32,
    peak_db: [AtomicU32; 2],
    hold_db: [AtomicU32; 2],
    rms_db: [AtomicU32; 2],
    gr_db: AtomicU32,
    clip: AtomicU64,
    xruns: AtomicU64,
    frames: AtomicU64,
    queued: AtomicU32,
    rt_ok: Arc<AtomicBool>,
    err_msg: Mutex<Option<String>>,
}

impl Shared {
    fn new() -> Self {
        Shared {
            state: AtomicU8::new(ST_IDLE),
            tone_on: AtomicBool::new(false),
            tone_kind: AtomicU8::new(0),
            tone_freq: AtomicU32::new(1000.0f32.to_bits()),
            tone_level: AtomicU32::new(0.1f32.to_bits()),
            peak_db: [AtomicU32::new((-120.0f32).to_bits()), AtomicU32::new((-120.0f32).to_bits())],
            hold_db: [AtomicU32::new((-120.0f32).to_bits()), AtomicU32::new((-120.0f32).to_bits())],
            rms_db: [AtomicU32::new((-120.0f32).to_bits()), AtomicU32::new((-120.0f32).to_bits())],
            gr_db: AtomicU32::new(0.0f32.to_bits()),
            clip: AtomicU64::new(0),
            xruns: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            queued: AtomicU32::new(0),
            rt_ok: Arc::new(AtomicBool::new(false)),
            err_msg: Mutex::new(None),
        }
    }

    #[inline]
    fn publish(&self, m: &MeterFrame) {
        for c in 0..2 {
            self.peak_db[c].store(m.peak_db[c].to_bits(), Ordering::Relaxed);
            self.hold_db[c].store(m.hold_db[c].to_bits(), Ordering::Relaxed);
            self.rms_db[c].store(m.rms_db[c].to_bits(), Ordering::Relaxed);
        }
        self.gr_db.store(m.limiter_gr_db.to_bits(), Ordering::Relaxed);
        if m.clip > 0 {
            self.clip.fetch_add(m.clip, Ordering::Relaxed);
        }
    }

    fn reset_meters(&self) {
        for c in 0..2 {
            self.peak_db[c].store((-120.0f32).to_bits(), Ordering::Relaxed);
            self.hold_db[c].store((-120.0f32).to_bits(), Ordering::Relaxed);
            self.rms_db[c].store((-120.0f32).to_bits(), Ordering::Relaxed);
        }
        self.gr_db.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.clip.store(0, Ordering::Relaxed);
        self.xruns.store(0, Ordering::Relaxed);
        self.frames.store(0, Ordering::Relaxed);
        self.queued.store(0, Ordering::Relaxed);
    }

    fn snapshot(&self) -> MeterSnapshot {
        let g = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Relaxed));
        MeterSnapshot {
            peak_db: [g(&self.peak_db[0]), g(&self.peak_db[1])],
            hold_db: [g(&self.hold_db[0]), g(&self.hold_db[1])],
            rms_db: [g(&self.rms_db[0]), g(&self.rms_db[1])],
            limiter_gr_db: g(&self.gr_db),
            clip: self.clip.load(Ordering::Relaxed),
            xruns: self.xruns.load(Ordering::Relaxed),
            frames: self.frames.load(Ordering::Relaxed),
            queued_frames: self.queued.load(Ordering::Relaxed),
            state: state_name(self.state.load(Ordering::Relaxed)).to_string(),
            tone: self.tone_on.load(Ordering::Relaxed),
        }
    }
}

// ───────────────────────── 命令与环形缓冲标记 ─────────────────────────

enum Cmd {
    SetDsp(DspParams),
    Load { items: Vec<Item>, start: usize },
    Play,
    Pause,
    Resume,
    Stop,
    Tone { on: bool, kind: ToneKind, freq: f32, level_db: f32 },
    Shutdown,
}

/// 曲目边界标记：播到第 pos 帧（含静音段累计）时，第 index 段开始出声
#[derive(Clone, Copy, Debug)]
struct Marker {
    pos: u64,
    index: u32,
}

#[derive(Clone, Copy, Debug)]
enum Ev {
    Item(u32),
}

// ───────────────────────── 控制线程状态机 ─────────────────────────

struct Rt {
    cfg: EngineConfig,
    shared: Arc<Shared>,
    base: Arc<Mutex<EngineStatus>>,
    on_event: Box<dyn Fn(EngineEvent) + Send>,
    stream: Option<device::StreamHandle>,
    producer: Option<Producer<f32>>,
    marker_tx: Option<Producer<Marker>>,
    ev_rx: Option<Consumer<Ev>>,
    dsp_tx: Option<Sender<DspParams>>,
    dsp_cur: DspParams,
    ring_frames: usize,
    // 序列状态
    items: Vec<Item>,
    item_info: Vec<(bool, u32)>,
    cur: usize,
    item_started: bool,
    cur_dec: Option<TrackDecoder>,
    silence_left: u64,
    pushed_pos: u64,
    all_pushed: bool,
    ended_sent: bool,
    tone: Option<(ToneKind, f32, f32)>,
    buf: Vec<f32>,
    quit: bool,
}

impl Rt {
    fn new(
        cfg: EngineConfig,
        shared: Arc<Shared>,
        base: Arc<Mutex<EngineStatus>>,
        on_event: Box<dyn Fn(EngineEvent) + Send>,
    ) -> Self {
        Rt {
            cfg,
            shared,
            base,
            on_event,
            stream: None,
            producer: None,
            marker_tx: None,
            ev_rx: None,
            dsp_tx: None,
            dsp_cur: DspParams::default(),
            ring_frames: 0,
            items: Vec::new(),
            item_info: Vec::new(),
            cur: 0,
            item_started: false,
            cur_dec: None,
            silence_left: 0,
            pushed_pos: 0,
            all_pushed: true,
            ended_sent: true,
            tone: None,
            buf: Vec::new(),
            quit: false,
        }
    }

    fn rate(&self) -> u32 {
        self.cfg.sample_rate.max(8000)
    }

    fn emit(&self, ev: EngineEvent) {
        (self.on_event)(ev);
    }

    /// 关掉旧流（释放设备）
    fn teardown(&mut self) {
        self.stream = None;
        self.producer = None;
        self.marker_tx = None;
        self.ev_rx = None;
        self.dsp_tx = None;
        self.shared.rt_ok.store(false, Ordering::Relaxed);
    }

    /// 按当前配置重新开流并重置所有播放状态
    fn build(&mut self) -> Result<(), String> {
        self.teardown();
        let rate = self.rate();
        let buffer = self.cfg.buffer_frames.max(16);
        let ring_frames = ((rate as usize) / 2).max(buffer as usize * 8).max(4096);
        self.ring_frames = ring_frames;

        let (p_tx, mut consumer) = RingBuffer::<f32>::new(ring_frames * 2);
        let (m_tx, mut marker_rx) = RingBuffer::<Marker>::new(1024);
        let (mut ev_tx, e_rx) = RingBuffer::<Ev>::new(1024);
        let (d_tx, d_rx) = bounded::<DspParams>(64);
        let _ = d_tx.try_send(self.dsp_cur.clone());

        let shared = self.shared.clone();
        let mut dsp = Dsp::new(rate as f32, self.dsp_cur.clone());
        let mut tone = ToneGen::new(rate as f32);
        let dsp_rx = d_rx;
        let mut pos: u64 = 0;
        let mut next_marker: Option<Marker> = None;

        let shared_for_err = self.shared.clone();
        let req = StreamRequest {
            device: self.cfg.device,
            sample_rate: rate,
            buffer_frames: buffer,
        };

        let (stream, meta) = device::build_output_stream(
            &req,
            self.shared.rt_ok.clone(),
            move |out: &mut [f32], frames: usize| {
                // 1) 热更新调音参数
                while let Ok(p) = dsp_rx.try_recv() {
                    dsp.set_params(p);
                }
                let tone_on = shared.tone_on.load(Ordering::Relaxed);
                let st = shared.state.load(Ordering::Relaxed);

                if tone_on {
                    // 测试音：绕过环形缓冲，直接发生器 → DSP
                    let kind = match shared.tone_kind.load(Ordering::Relaxed) {
                        1 => ToneKind::Pink,
                        2 => ToneKind::White,
                        _ => ToneKind::Sine,
                    };
                    let freq = f32::from_bits(shared.tone_freq.load(Ordering::Relaxed));
                    let level = f32::from_bits(shared.tone_level.load(Ordering::Relaxed));
                    for i in 0..frames {
                        let (l, r) = tone.next(kind, freq, level);
                        let (l, r) = dsp.process(l, r);
                        out[2 * i] = l;
                        out[2 * i + 1] = r;
                    }
                } else if st == ST_PLAYING {
                    let mut under = 0u32;
                    for i in 0..frames {
                        let l = match consumer.pop() {
                            Ok(v) => v,
                            Err(_) => {
                                under += 1;
                                0.0
                            }
                        };
                        let r = consumer.pop().unwrap_or(0.0);
                        let (l, r) = dsp.process(l, r);
                        out[2 * i] = l;
                        out[2 * i + 1] = r;
                    }
                    if under > 0 {
                        shared.xruns.fetch_add(under as u64, Ordering::Relaxed);
                    }
                    pos += frames as u64;
                    // 曲目边界事件（按已播帧数精确触发）
                    loop {
                        if next_marker.is_none() {
                            next_marker = marker_rx.pop().ok();
                        }
                        match next_marker {
                            Some(m) if (m.pos) <= pos => {
                                let _ = ev_tx.push(Ev::Item(m.index));
                                next_marker = None;
                            }
                            _ => break,
                        }
                    }
                    shared.frames.store(pos, Ordering::Relaxed);
                } else {
                    out.fill(0.0);
                }

                // 2) 电平表发布（每缓冲一次）
                let hold_decay = 0.85f32.powf(frames as f32 / 512.0);
                let m = dsp.flush_meter(hold_decay);
                shared.publish(&m);
                shared.queued.store(consumer.slots() as u32 / 2, Ordering::Relaxed);
            },
            move |msg| {
                if let Ok(mut g) = shared_for_err.err_msg.lock() {
                    *g = Some(msg);
                }
            },
        )?;

        let latency_ms = meta.buffer_frames as f32 * 1000.0 / rate as f32;
        {
            let mut b = self.base.lock().unwrap();
            b.device = meta.device_name.clone();
            b.sample_rate = rate;
            b.buffer_frames = meta.buffer_frames;
            b.buffer_fixed = meta.buffer_fixed;
            b.channels = meta.channels;
            b.sample_format = meta.sample_format.to_string();
            b.latency_ms = latency_ms;
            b.ring_ms = ring_frames as f32 * 1000.0 / rate as f32;
            b.resampling = false;
            b.error = None;
        }

        self.stream = Some(stream);
        self.producer = Some(p_tx);
        self.marker_tx = Some(m_tx);
        self.ev_rx = Some(e_rx);
        self.dsp_tx = Some(d_tx);
        Ok(())
    }

    fn reset_playlist(&mut self) {
        self.cur = 0;
        self.item_started = false;
        self.cur_dec = None;
        self.silence_left = 0;
        self.pushed_pos = 0;
        self.all_pushed = self.items.is_empty();
        self.ended_sent = false;
        self.item_info = vec![(false, self.rate()); self.items.len()];
        self.shared.reset_meters();
        self.shared.state.store(ST_IDLE, Ordering::Relaxed);
    }

    fn advance(&mut self) {
        self.cur += 1;
        self.item_started = false;
        self.cur_dec = None;
        self.silence_left = 0;
        if self.cur >= self.items.len() {
            self.all_pushed = true;
        }
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::SetDsp(p) => {
                self.dsp_cur = p.clone();
                if let Some(tx) = &self.dsp_tx {
                    let _ = tx.try_send(p);
                }
            }
            Cmd::Load { items, start } => {
                let res = self.build();
                self.items = items;
                if let Err(e) = res {
                    self.items.clear();
                    self.reset_playlist();
                    if let Ok(mut b) = self.base.lock() {
                        b.error = Some(e.clone());
                    }
                    self.emit(EngineEvent::Error { message: e });
                    return;
                }
                let start = start.min(self.items.len());
                self.reset_playlist();
                self.cur = start;
                self.all_pushed = start >= self.items.len();
            }
            Cmd::Play => {
                let st = self.shared.state.load(Ordering::Relaxed);
                if self.stream.is_none() || self.items.is_empty() || st == ST_PLAYING {
                    return;
                }
                if st == ST_PAUSED {
                    self.shared.state.store(ST_PLAYING, Ordering::Relaxed);
                    return;
                }
                // 先把环形缓冲灌满再放行，避免开头欠载
                self.pump();
                if self.all_pushed && self.pushed_pos == 0 {
                    if !self.ended_sent {
                        self.ended_sent = true;
                        self.emit(EngineEvent::Ended);
                    }
                    return;
                }
                self.shared.state.store(ST_PLAYING, Ordering::Relaxed);
            }
            Cmd::Pause => {
                if self.shared.state.load(Ordering::Relaxed) == ST_PLAYING {
                    self.shared.state.store(ST_PAUSED, Ordering::Relaxed);
                }
            }
            Cmd::Resume => {
                if self.shared.state.load(Ordering::Relaxed) == ST_PAUSED {
                    self.shared.state.store(ST_PLAYING, Ordering::Relaxed);
                }
            }
            Cmd::Stop => {
                let _ = self.build();
                self.items.clear();
                self.item_info.clear();
                self.reset_playlist();
                self.ended_sent = true;
            }
            Cmd::Tone { on, kind, freq, level_db } => {
                self.shared.tone_kind.store(match kind {
                    ToneKind::Sine => 0,
                    ToneKind::Pink => 1,
                    ToneKind::White => 2,
                }, Ordering::Relaxed);
                self.shared.tone_freq.store(freq.max(1.0).to_bits(), Ordering::Relaxed);
                self.shared.tone_level.store(db_to_lin(level_db.clamp(-80.0, 0.0)).to_bits(), Ordering::Relaxed);
                self.shared.tone_on.store(on, Ordering::Relaxed);
                self.tone = if on { Some((kind, freq, level_db)) } else { None };
            }
            Cmd::Shutdown => self.quit = true,
        }
    }

    /// 往环形缓冲里填数据：曲目解码 → 重采样 → 立体声 f32；静音段按样本数补零
    fn pump(&mut self) {
        let Some(mut prod) = self.producer.take() else { return };
        let rate = self.rate();
        let mut failed = false;

        loop {
            if self.cur >= self.items.len() {
                self.all_pushed = true;
                break;
            }
            let free_frames = prod.slots() / 2;
            if free_frames < 256 {
                break; // 缓冲基本满，等音频回调消耗
            }

            if !self.item_started {
                if let Some(mt) = self.marker_tx.as_mut() {
                    let _ = mt.push(Marker { pos: self.pushed_pos, index: self.cur as u32 });
                }
                self.item_started = true;
                if self.items[self.cur].path.is_none() {
                    let secs = self.items[self.cur].silence_secs.max(0.0);
                    self.silence_left = (secs * rate as f64).round() as u64;
                }
            }

            let want_frames = free_frames.min(4096);
            let path = self.items[self.cur].path.clone();
            match path {
                None => {
                    let n = self.silence_left.min(want_frames as u64) as usize;
                    if n == 0 {
                        self.advance();
                        continue;
                    }
                    for _ in 0..n * 2 {
                        let _ = prod.push(0.0f32);
                    }
                    self.pushed_pos += n as u64;
                    self.silence_left -= n as u64;
                    if self.silence_left == 0 {
                        self.advance();
                    }
                }
                Some(p) => {
                    if self.cur_dec.is_none() {
                        match TrackDecoder::open(&PathBuf::from(&p), rate) {
                            Ok(d) => {
                                let info = (d.resampling(), d.info.sample_rate);
                                if self.cur < self.item_info.len() {
                                    self.item_info[self.cur] = info;
                                }
                                if info.0 {
                                    if let Ok(mut b) = self.base.lock() {
                                        b.resampling = true;
                                    }
                                }
                                self.cur_dec = Some(d);
                            }
                            Err(e) => {
                                self.emit(EngineEvent::Error { message: e });
                                failed = true;
                                self.advance();
                                continue;
                            }
                        }
                    }
                    let dec = self.cur_dec.as_mut().unwrap();
                    let n = match dec.next_stereo(&mut self.buf, want_frames) {
                        Ok(n) => n,
                        Err(e) => {
                            self.emit(EngineEvent::Error { message: e });
                            failed = true;
                            self.advance();
                            continue;
                        }
                    };
                    if n > 0 {
                        for &v in &self.buf[..n * 2] {
                            let _ = prod.push(v);
                        }
                        self.pushed_pos += n as u64;
                    }
                    if n < want_frames {
                        // 当前曲目解码到结尾
                        self.advance();
                    }
                }
            }
        }

        self.producer = Some(prod);
        let _ = failed;
    }

    /// 把音频线程发来的边界事件转成界面事件
    fn drain_events(&mut self) {
        loop {
            let Some(rx) = self.ev_rx.as_mut() else { return };
            let Ok(Ev::Item(index)) = rx.pop() else { return };
            let idx = index as usize;
            let Some(item) = self.items.get(idx) else { continue };
            let (resampled, source_rate) = self.item_info.get(idx).copied().unwrap_or((false, self.rate()));
            let id = item.id.clone();
            self.emit(EngineEvent::Item { index: idx, id, resampled, source_rate });
        }
    }

    /// 序列全部播完 → 发 Ended
    fn check_end(&mut self) {
        if self.ended_sent || !self.all_pushed {
            return;
        }
        if self.shared.state.load(Ordering::Relaxed) != ST_PLAYING {
            return;
        }
        let played = self.shared.frames.load(Ordering::Relaxed);
        if played >= self.pushed_pos {
            self.ended_sent = true;
            self.shared.state.store(ST_IDLE, Ordering::Relaxed);
            self.emit(EngineEvent::Ended);
        }
    }

    fn check_stream_error(&mut self) {
        let msg = {
            let Ok(mut g) = self.shared.err_msg.lock() else { return };
            g.take()
        };
        if let Some(m) = msg {
            if let Ok(mut b) = self.base.lock() {
                b.error = Some(m.clone());
            }
            self.emit(EngineEvent::Error { message: m });
        }
    }
}

// ───────────────────────── 对外句柄 ─────────────────────────

/// 线程安全的引擎句柄：发命令、读电平表/状态。可跨线程克隆。
#[derive(Clone)]
pub struct EngineHandle {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
    base: Arc<Mutex<EngineStatus>>,
}

impl EngineHandle {
    fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn set_dsp(&self, p: DspParams) {
        self.send(Cmd::SetDsp(p));
    }

    /// 装载对录序列；`start` 为起始段下标
    pub fn load(&self, items: Vec<Item>, start: usize) {
        self.send(Cmd::Load { items, start });
    }

    pub fn play(&self) {
        self.send(Cmd::Play);
    }

    pub fn pause(&self) {
        self.send(Cmd::Pause);
    }

    pub fn resume(&self) {
        self.send(Cmd::Resume);
    }

    pub fn stop(&self) {
        self.send(Cmd::Stop);
    }

    /// 测试音：1 kHz 正弦 / 粉噪 / 白噪，电平为 dBFS
    pub fn tone(&self, on: bool, kind: ToneKind, freq: f32, level_db: f32) {
        self.send(Cmd::Tone { on, kind, freq, level_db });
    }

    pub fn meter(&self) -> MeterSnapshot {
        self.shared.snapshot()
    }

    pub fn status(&self) -> EngineStatus {
        let mut s = self.base.lock().map(|g| g.clone()).unwrap_or_default();
        s.state = state_name(self.shared.state.load(Ordering::Relaxed)).to_string();
        s.tone = self.shared.tone_on.load(Ordering::Relaxed);
        s.rt_priority = self.shared.rt_ok.load(Ordering::Relaxed);
        s
    }
}

/// 引擎实例：持有控制线程，drop 时自动停流退出
pub struct Engine {
    handle: EngineHandle,
    join: Option<JoinHandle<()>>,
}

impl Engine {
    /// 启动引擎（立即按 `cfg` 打开输出设备；失败时仍返回实例，错误体现在 `status().error` 与 Error 事件）
    pub fn start<F>(cfg: EngineConfig, on_event: F) -> Engine
    where
        F: Fn(EngineEvent) + Send + 'static,
    {
        let shared = Arc::new(Shared::new());
        let base = Arc::new(Mutex::new(EngineStatus::default()));
        let (tx, rx) = unbounded::<Cmd>();

        let shared_t = shared.clone();
        let base_t = base.clone();
        let join = thread::Builder::new()
            .name("md-engine-ctl".into())
            .spawn(move || {
                let mut rt = Rt::new(cfg, shared_t, base_t, Box::new(on_event));
                if let Err(e) = rt.build() {
                    if let Ok(mut b) = rt.base.lock() {
                        b.error = Some(e.clone());
                    }
                    rt.emit(EngineEvent::Error { message: e });
                }
                control_loop(&mut rt, &rx);
                rt.teardown();
            })
            .ok();

        Engine { handle: EngineHandle { tx, shared, base }, join }
    }

    pub fn handle(&self) -> EngineHandle {
        self.handle.clone()
    }

    pub fn shutdown(mut self) {
        let _ = self.handle.tx.send(Cmd::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.handle.tx.send(Cmd::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn control_loop(rt: &mut Rt, rx: &Receiver<Cmd>) {
    loop {
        if rt.quit {
            break;
        }
        // 播放中需要持续补数据：短超时；空闲时可以睡久一点
        let playing = rt.shared.state.load(Ordering::Relaxed) == ST_PLAYING;
        let timeout = if playing { Duration::from_millis(4) } else { Duration::from_millis(25) };
        match rx.recv_timeout(timeout) {
            Ok(cmd) => {
                rt.handle(cmd);
                while let Ok(c) = rx.try_recv() {
                    rt.handle(c);
                    if rt.quit {
                        break;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if rt.quit {
            break;
        }
        rt.pump();
        rt.drain_events();
        rt.check_end();
        rt.check_stream_error();
    }
}
