//! 硬件层：CoreAudio（经 cpal）设备枚举、按指定采样率/缓冲帧数开流、实时线程提权。
//!
//! 这是「对硬件调用」的核心：不经过浏览器/系统混音器的黑盒，直接按我们指定的
//! 采样率（默认 44.1 kHz，MD 光纤要求）和缓冲帧数打开选定的输出设备。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{
    BufferSize, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
    SupportedBufferSize,
};
use serde::{Deserialize, Serialize};

/// 设备信息（给界面下拉框用）
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub index: usize,
    pub name: String,
    pub is_default: bool,
    pub channels: u16,
    pub default_rate: u32,
    /// 设备支持的常见采样率（升序）
    pub sample_rates: Vec<u32>,
    pub max_buffer: u32,
}

/// 开流请求
#[derive(Clone, Debug)]
pub struct StreamRequest {
    /// 设备下标（`output_devices()` 返回的 index）；None = 系统默认输出
    pub device: Option<usize>,
    pub sample_rate: u32,
    /// 期望缓冲帧数（64…4096），实际以设备接受范围为准
    pub buffer_frames: u32,
}

#[derive(Clone, Debug)]
pub struct StreamMeta {
    pub device_name: String,
    pub channels: u16,
    pub sample_format: &'static str,
    pub buffer_frames: u32,
    pub buffer_fixed: bool,
}

/// 测试里串行化所有会触碰系统音频后端的调用（Windows WASAPI 上多线程并发枚举/开流
/// 在无声卡的无头环境可能触发访问冲突）
pub static DEVICE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

const CANDIDATE_RATES: [u32; 10] = [
    8000, 16000, 22050, 32000, 44100, 48000, 88200, 96000, 176400, 192000,
];

/// Windows：cpal 的 WASAPI 后端把 IMMDeviceEnumerator 缓存在进程级 `OnceLock` 里，且只在
/// 首次调用它的线程上做了 COM 初始化（STA）。从其他线程直接复用这个接口指针是未定义行为
/// （在无音频设备的无头环境实测为 STATUS_ACCESS_VIOLATION）。因此 Windows 上把所有 cpal
/// 调用（枚举、开流）集中到同一个专用线程上执行；macOS/Linux 直接调用。
#[cfg(target_os = "windows")]
fn on_audio_host<T, F>(f: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    use std::sync::{mpsc, OnceLock};
    type Job = Box<dyn FnOnce() + Send>;
    static TX: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("md-audio-host".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .expect("无法启动音频宿主线程");
        tx
    });
    let (rtx, rrx) = mpsc::channel();
    if tx.send(Box::new(move || {
        let _ = rtx.send(f());
    })).is_err() {
        panic!("音频宿主线程已退出");
    }
    rrx.recv().expect("音频宿主线程没有返回结果")
}

/// 枚举所有输出设备及其支持的采样率
pub fn output_devices() -> Vec<DeviceInfo> {
    #[cfg(target_os = "windows")]
    {
        on_audio_host(enumerate_devices)
    }
    #[cfg(not(target_os = "windows"))]
    {
        enumerate_devices()
    }
}

fn enumerate_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    let default_name = host.default_output_device().and_then(|d| d.name().ok());
    let mut out = Vec::new();
    let Ok(devs) = host.output_devices() else {
        return out;
    };
    for (i, d) in devs.enumerate() {
        let name = d.name().unwrap_or_else(|_| format!("输出设备 {}", i + 1));
        let mut rates: Vec<u32> = Vec::new();
        let mut channels = 2u16;
        let mut default_rate = 44100u32;
        let mut max_buffer = 4096u32;
        if let Ok(cfg) = d.default_output_config() {
            default_rate = cfg.sample_rate().0;
            channels = cfg.channels();
            if let SupportedBufferSize::Range { max, .. } = cfg.buffer_size() {
                max_buffer = *max;
            }
        }
        if let Ok(configs) = d.supported_output_configs() {
            for c in configs {
                let lo = c.min_sample_rate().0;
                let hi = c.max_sample_rate().0;
                for r in CANDIDATE_RATES {
                    if r >= lo && r <= hi && !rates.contains(&r) {
                        rates.push(r);
                    }
                }
            }
        }
        if rates.is_empty() {
            rates.push(default_rate);
        }
        rates.sort_unstable();
        let is_default = default_name.as_deref() == Some(name.as_str());
        out.push(DeviceInfo {
            index: i,
            name,
            is_default,
            channels,
            default_rate,
            sample_rates: rates,
            max_buffer,
        });
    }
    out
}

/// 泛型开流：把引擎给的立体声 f32 交织帧写进设备的原生样本格式
fn spawn_stream<T, F>(
    device: &cpal::Device,
    config: &StreamConfig,
    rt_ok: Arc<AtomicBool>,
    mut fill: F,
    on_error: impl Fn(cpal::StreamError) + Send + 'static,
) -> Result<Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
    F: FnMut(&mut [f32], usize) + Send + 'static,
{
    let channels = config.channels as usize;
    let rate = config.sample_rate.0;
    let mut scratch: Vec<f32> = Vec::new();
    let mut promoted = false;
    device.build_output_stream::<T, _, _>(
        config,
        move |data: &mut [T], _| {
            let frames = data.len() / channels;
            if frames == 0 {
                return;
            }
            if !promoted {
                // 第一次回调时把 CoreAudio 的 IO 线程提为实时时间约束线程
                promoted = promote_current_thread(rate, frames as u32);
                rt_ok.store(promoted, Ordering::Relaxed);
            }
            if scratch.len() < frames * 2 {
                scratch.resize(frames * 2, 0.0);
            }
            fill(&mut scratch[..frames * 2], frames);
            if channels == 1 {
                for i in 0..frames {
                    let m = (scratch[2 * i] + scratch[2 * i + 1]) * 0.5;
                    data[i] = <T as Sample>::from_sample(m);
                }
            } else {
                for i in 0..frames {
                    let base = i * channels;
                    data[base] = <T as Sample>::from_sample(scratch[2 * i]);
                    data[base + 1] = <T as Sample>::from_sample(scratch[2 * i + 1]);
                    for c in 2..channels {
                        data[base + c] = <T as Sample>::from_sample(0.0f32);
                    }
                }
            }
        },
        on_error,
        None,
    )
}

#[cfg(target_os = "windows")]
std::thread_local! {
    /// 流本体只存在于 md-audio-host 线程上（cpal 的 Stream 是 !Send，且 WASAPI 的 COM
    /// 对象必须在创建它的线程上释放）
    static HOST_STREAMS: std::cell::RefCell<std::collections::HashMap<u64, Stream>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}
#[cfg(target_os = "windows")]
static NEXT_STREAM_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// 输出流句柄。macOS/Linux 直接持有 `cpal::Stream`；Windows 上流本体保存在
/// md-audio-host 线程里，句柄只带一个 id，Drop 时回到宿主线程销毁。
pub struct StreamHandle {
    #[cfg(not(target_os = "windows"))]
    stream: Option<Stream>,
    #[cfg(target_os = "windows")]
    id: u64,
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        #[cfg(not(target_os = "windows"))]
        {
            self.stream = None;
        }
        #[cfg(target_os = "windows")]
        {
            let id = self.id;
            on_audio_host(move || {
                HOST_STREAMS.with(|m| {
                    m.borrow_mut().remove(&id);
                });
            });
        }
    }
}

/// 按请求打开输出流。`fill(&mut stereo_interleaved, frames)` 在音频线程里被调用，
/// 必须填满 `frames * 2` 个 f32（L,R 交织）。
pub fn build_output_stream<F, E>(
    req: &StreamRequest,
    rt_ok: Arc<AtomicBool>,
    fill: F,
    on_error: E,
) -> Result<(StreamHandle, StreamMeta), String>
where
    F: FnMut(&mut [f32], usize) + Send + 'static,
    E: Fn(String) + Send + 'static,
{
    #[cfg(target_os = "windows")]
    {
        let req = req.clone();
        let id = NEXT_STREAM_ID.fetch_add(1, Ordering::Relaxed);
        on_audio_host(move || {
            let (stream, meta) = build_output_stream_impl(&req, rt_ok, fill, on_error)?;
            HOST_STREAMS.with(|m| {
                m.borrow_mut().insert(id, stream);
            });
            Ok((StreamHandle { id }, meta))
        })
    }
    #[cfg(not(target_os = "windows"))]
    {
        let (stream, meta) = build_output_stream_impl(req, rt_ok, fill, on_error)?;
        Ok((StreamHandle { stream: Some(stream) }, meta))
    }
}

fn build_output_stream_impl<F, E>(
    req: &StreamRequest,
    rt_ok: Arc<AtomicBool>,
    fill: F,
    on_error: E,
) -> Result<(Stream, StreamMeta), String>
where
    F: FnMut(&mut [f32], usize) + Send + 'static,
    E: Fn(String) + Send + 'static,
{
    let host = cpal::default_host();
    let device = match req.device {
        Some(idx) => {
            // 显式逐个枚举（不用 nth：WASAPI 的 Filter 迭代器在无音频服务的无头环境里
            // 走 nth 路径曾出现访问冲突）
            let mut picked = None;
            for (i, d) in host
                .output_devices()
                .map_err(|e| format!("枚举输出设备失败：{e}"))?
                .enumerate()
            {
                if i == idx {
                    picked = Some(d);
                    break;
                }
            }
            picked.ok_or_else(|| "找不到所选的输出设备（可能已拔出）".to_string())?
        }
        None => host
            .default_output_device()
            .ok_or_else(|| "系统没有可用的输出设备".to_string())?,
    };
    let device_name = device.name().unwrap_or_else(|_| "未知输出设备".into());

    let configs: Vec<_> = device
        .supported_output_configs()
        .map_err(|e| format!("读取设备能力失败：{e}"))?
        .collect();

    // 选配置：采样率在范围内；F32 优先，其次声道数多者
    let score = |c: &cpal::SupportedStreamConfigRange| -> i32 {
        let fmt = match c.sample_format() {
            SampleFormat::F32 => 300,
            SampleFormat::I16 => 200,
            SampleFormat::U16 => 100,
            _ => 0,
        };
        fmt + c.channels() as i32
    };
    let mut best: Option<cpal::SupportedStreamConfigRange> = None;
    for c in &configs {
        if req.sample_rate >= c.min_sample_rate().0 && req.sample_rate <= c.max_sample_rate().0 {
            if score(c) > 0 && best.as_ref().map(|b| score(c) > score(b)).unwrap_or(true) {
                best = Some(c.clone());
            }
        }
    }
    let range = best.ok_or_else(|| {
        format!(
            "设备「{device_name}」不支持 {} Hz 输出，请换一个采样率",
            req.sample_rate
        )
    })?;
    let sample_format = range.sample_format();
    let channels = range.channels();

    // 缓冲：设备报告了范围就钉在范围内（真正的低延迟），否则用默认
    let (buffer_size, buffer_fixed, eff_frames) = match range.buffer_size() {
        SupportedBufferSize::Range { min, max } => {
            let f = req.buffer_frames.clamp((*min).max(16), (*max).min(8192));
            (BufferSize::Fixed(f), true, f)
        }
        SupportedBufferSize::Unknown => (BufferSize::Default, false, req.buffer_frames),
    };
    let config = StreamConfig {
        channels,
        sample_rate: cpal::SampleRate(req.sample_rate),
        buffer_size,
    };

    let err_cb = move |e: cpal::StreamError| on_error(format!("音频流错误：{e}"));

    let stream = match sample_format {
        SampleFormat::F32 => spawn_stream::<f32, F>(&device, &config, rt_ok, fill, err_cb),
        SampleFormat::I16 => spawn_stream::<i16, F>(&device, &config, rt_ok, fill, err_cb),
        SampleFormat::U16 => spawn_stream::<u16, F>(&device, &config, rt_ok, fill, err_cb),
        other => return Err(format!("不支持的设备采样格式：{other:?}")),
    }
    .map_err(|e| format!("打开音频输出失败：{e}"))?;

    let meta = StreamMeta {
        device_name,
        channels,
        sample_format: match sample_format {
            SampleFormat::F32 => "F32",
            SampleFormat::I16 => "I16",
            _ => "U16",
        },
        buffer_frames: eff_frames,
        buffer_fixed,
    };
    Ok((stream, meta))
}

/// 把当前线程提为 macOS 的实时时间约束线程（period/computation/constraint）。
/// 失败也不影响出声，只是调度优先级低一些。
#[cfg(target_os = "macos")]
pub fn promote_current_thread(rate: u32, frames: u32) -> bool {
    #[repr(C)]
    struct TimeConstraintPolicy {
        period: u32,
        computation: u32,
        constraint: u32,
        preemptible: u32,
    }
    #[link(name = "System")]
    extern "C" {
        fn mach_thread_self() -> u32;
        fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
        fn thread_policy_set(thread: u32, flavor: i32, policy: *mut TimeConstraintPolicy, count: u32) -> i32;
    }
    const THREAD_TIME_CONSTRAINT_POLICY: i32 = 2;
    const COUNT: u32 = 4;

    let mut tb = [0u32; 2];
    unsafe {
        if mach_timebase_info(&mut tb) != 0 || tb[1] == 0 {
            return false;
        }
    }
    // mach 绝对时间：ns = ticks × numer / denom → ticks = ns × denom / numer
    let to_ticks = |ns: f64| -> u32 { (ns * tb[1] as f64 / tb[0] as f64).round().max(1.0) as u32 };
    let period_ns = frames as f64 * 1e9 / rate.max(1) as f64;
    // 内核要求 period >= constraint >= computation，否则 thread_policy_set 返回 EINVAL
    let mut policy = TimeConstraintPolicy {
        period: to_ticks(period_ns),
        computation: to_ticks(period_ns * 0.25),
        constraint: to_ticks(period_ns),
        preemptible: 0,
    };
    unsafe { thread_policy_set(mach_thread_self(), THREAD_TIME_CONSTRAINT_POLICY, &mut policy, COUNT) == 0 }
}

/// Windows：把当前线程注册进 MMCSS 的 "Pro Audio" 任务（WASAPI 实时播放的标准做法）
#[cfg(target_os = "windows")]
pub fn promote_current_thread(_rate: u32, _frames: u32) -> bool {
    #[link(name = "avrt")]
    extern "system" {
        fn AvSetMmThreadCharacteristicsW(task_name: *const u16, task_index: *mut u32) -> isize;
    }
    let mut name: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
    let mut idx: u32 = 0;
    unsafe { AvSetMmThreadCharacteristicsW(name.as_mut_ptr(), &mut idx) != 0 }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn promote_current_thread(_rate: u32, _frames: u32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_devices_without_panicking() {
        let _g = DEVICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let devs = output_devices();
        // 无头环境可能为空，只要求不崩溃且字段自洽
        for d in &devs {
            assert!(!d.name.is_empty());
            assert!(!d.sample_rates.is_empty());
            assert!(d.sample_rates.windows(2).all(|w| w[0] < w[1]));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn realtime_thread_promotion_succeeds() {
        // 在普通线程上申请时间约束策略应当成功（period >= constraint >= computation）
        let ok = std::thread::spawn(|| promote_current_thread(44100, 512)).join().unwrap();
        assert!(ok, "thread_policy_set 被拒绝");
    }

    #[test]
    fn invalid_device_index_is_a_clean_error() {
        let _g = DEVICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if output_devices().is_empty() {
            // 无输出设备的无头环境（如 Windows CI runner）：WASAPI 枚举行为不代表真机，跳过
            eprintln!("[skip] 无输出设备，跳过无效设备索引测试");
            return;
        }
        eprintln!("[dbg] invalid-index: devices enumerated ok");
        let req = StreamRequest { device: Some(9999), sample_rate: 44100, buffer_frames: 512 };
        eprintln!("[dbg] invalid-index: calling build_output_stream");
        let r = build_output_stream::<_, _>(
            &req,
            Arc::new(AtomicBool::new(false)),
            |buf, frames| buf[..frames * 2].fill(0.0),
            |_| {},
        );
        eprintln!("[dbg] invalid-index: returned is_err={}", r.is_err());
        assert!(r.is_err());
    }
}
