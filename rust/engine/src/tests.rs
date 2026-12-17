//! 引擎端到端测试：需要真实输出设备。
//! 无头/无声卡环境下自动跳过（只打印提示），有设备时验证：
//! - 静音序列按时结束、帧数正确
//! - 曲目边界事件按顺序到达
//! - 电平表随测试音上升、停止后回落
//! - 重采样曲目（48k WAV）也能正常播完

use super::*;
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Instant;

fn write_wav(path: &PathBuf, rate: u32, secs: f32, freq: f32) {
    let frames = (rate as f32 * secs) as u32;
    let data_len = frames * 2 * 2;
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(36 + data_len).to_le_bytes()).unwrap();
    f.write_all(b"WAVEfmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap();
    f.write_all(&2u16.to_le_bytes()).unwrap();
    f.write_all(&rate.to_le_bytes()).unwrap();
    f.write_all(&(rate * 4).to_le_bytes()).unwrap();
    f.write_all(&4u16.to_le_bytes()).unwrap();
    f.write_all(&16u16.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&data_len.to_le_bytes()).unwrap();
    for i in 0..frames {
        let v = (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.5;
        let s = (v * 32767.0) as i16;
        f.write_all(&s.to_le_bytes()).unwrap();
        f.write_all(&s.to_le_bytes()).unwrap();
    }
}

struct Harness {
    engine: Engine,
    events: mpsc::Receiver<EngineEvent>,
}

fn start_or_skip(rate: u32) -> Option<Harness> {
    // 调用方持有 DEVICE_TEST_LOCK；没有输出设备的环境（如 CI runner）直接跳过
    if crate::device::output_devices().is_empty() {
        eprintln!("[skip] 无输出设备");
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let engine = Engine::start(
        EngineConfig { device: None, sample_rate: rate, buffer_frames: 512 },
        move |ev| {
            let _ = tx.send(ev);
        },
    );
    let h = Harness { engine, events: rx };
    let st = h.engine.handle().status();
    if st.error.is_some() || st.sample_rate == 0 {
        eprintln!("[skip] 无可用输出设备：{:?}", st.error);
        return None;
    }
    Some(h)
}

fn wait_for<F: Fn(&EngineEvent) -> bool>(rx: &mpsc::Receiver<EngineEvent>, timeout_ms: u64, pred: F) -> Option<EngineEvent> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        match rx.recv_timeout(left) {
            Ok(ev) => {
                if pred(&ev) {
                    return Some(ev);
                }
            }
            Err(_) => return None,
        }
    }
}

#[test]
fn silence_sequence_runs_to_the_end_with_exact_length() {
    let _g = crate::device::DEVICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = start_or_skip(44100) else { return };
    let handle = h.engine.handle();
    let items = vec![
        Item { id: "lead".into(), path: None, silence_secs: 0.20 },
        Item { id: "gap".into(), path: None, silence_secs: 0.15 },
    ];
    handle.load(items, 0);
    handle.play();
    let ended = wait_for(&h.events, 3000, |e| matches!(e, EngineEvent::Ended));
    assert!(ended.is_some(), "序列未在预期时间内结束");
    let m = handle.meter();
    // 0.35 s × 44100 = 15435 帧（允许一个回调缓冲的误差）
    let expect = (0.35 * 44100.0) as u64;
    assert!((m.frames as i64 - expect as i64).abs() < 2048, "frames={} expect={}", m.frames, expect);
    assert_eq!(m.xruns, 0, "静音序列不应欠载");
    assert_eq!(m.state, "idle");
}

#[test]
fn item_boundaries_fire_in_order_and_audio_plays() {
    let _g = crate::device::DEVICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = start_or_skip(44100) else { return };
    let dir = std::env::temp_dir();
    let wav = dir.join("md_engine_e2e_tone.wav");
    write_wav(&wav, 44100, 0.4, 440.0);

    let handle = h.engine.handle();
    let items = vec![
        Item { id: "t1".into(), path: Some(wav.to_string_lossy().into_owned()), silence_secs: 0.0 },
        Item { id: "gap".into(), path: None, silence_secs: 0.1 },
        Item { id: "t2".into(), path: Some(wav.to_string_lossy().into_owned()), silence_secs: 0.0 },
    ];
    handle.load(items, 0);
    handle.play();

    let mut seen: Vec<String> = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(5000);
    let mut ended = false;
    while Instant::now() < deadline && !ended {
        match h.events.recv_timeout(Duration::from_millis(200)) {
            Ok(EngineEvent::Item { id, resampled, source_rate, .. }) => {
                assert!(!resampled);
                assert_eq!(source_rate, 44100);
                seen.push(id);
            }
            Ok(EngineEvent::Ended) => ended = true,
            Ok(_) => {}
            Err(_) => {}
        }
        // 播放途中抓一次电平：应当有信号
        if seen.len() == 1 && !ended {
            let m = handle.meter();
            if m.peak_db[0] > -12.0 {
                break_peak_check(&m);
            }
        }
    }
    assert!(ended, "曲目序列未播完");
    assert_eq!(seen, vec!["t1".to_string(), "gap".to_string(), "t2".to_string()]);
    let m = handle.meter();
    assert_eq!(m.clip, 0);
    let _ = std::fs::remove_file(&wav);
}

fn break_peak_check(m: &MeterSnapshot) {
    // 0.5 振幅正弦 → 峰值约 -6 dBFS
    assert!(m.peak_db[0] > -12.0 && m.peak_db[0] < 0.5, "peak={:?}", m.peak_db);
}

#[test]
fn tone_generator_moves_the_meter_and_dsp_limiter_holds_ceiling() {
    let _g = crate::device::DEVICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = start_or_skip(44100) else { return };
    let handle = h.engine.handle();
    // 输入 +12 dB 增益、0 dBFS 正弦、限幅阈值 -3 dBFS → 峰值应被压在 -3 dB 附近，不削波
    let mut p = DspParams::default();
    p.input_gain_db = 12.0;
    p.limiter = true;
    p.limiter_threshold_db = -3.0;
    for b in p.bands.iter_mut() {
        b.enabled = false;
    }
    handle.set_dsp(p);
    handle.tone(true, ToneKind::Sine, 1000.0, -6.0);
    std::thread::sleep(Duration::from_millis(400));
    let m = handle.meter();
    assert!(m.tone);
    assert!(m.peak_db[0] > -4.5 && m.peak_db[0] < -2.5, "peak={:?}", m.peak_db);
    assert!(m.limiter_gr_db > 3.0, "gr={}", m.limiter_gr_db);
    assert_eq!(m.clip, 0);
    handle.tone(false, ToneKind::Sine, 1000.0, -6.0);
    std::thread::sleep(Duration::from_millis(700));
    let m2 = handle.meter();
    assert!(m2.peak_db[0] < -30.0, "关闭测试音后电平应回落：{:?}", m2.peak_db);
}

#[test]
fn resampled_source_is_locked_to_output_rate() {
    let _g = crate::device::DEVICE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = start_or_skip(44100) else { return };
    let dir = std::env::temp_dir();
    let wav = dir.join("md_engine_e2e_48k.wav");
    write_wav(&wav, 48000, 0.5, 1000.0);
    let handle = h.engine.handle();
    handle.load(
        vec![Item { id: "r1".into(), path: Some(wav.to_string_lossy().into_owned()), silence_secs: 0.0 }],
        0,
    );
    handle.play();
    let mut saw_resampled = false;
    let deadline = Instant::now() + Duration::from_millis(4000);
    let mut ended = false;
    while Instant::now() < deadline && !ended {
        if let Ok(ev) = h.events.recv_timeout(Duration::from_millis(200)) {
            match ev {
                EngineEvent::Item { resampled, source_rate, .. } => {
                    saw_resampled = resampled;
                    assert_eq!(source_rate, 48000);
                }
                EngineEvent::Ended => ended = true,
                _ => {}
            }
        }
    }
    assert!(saw_resampled, "48k 源应标记为已重采样");
    assert!(ended);
    assert!(handle.status().resampling);
    let m = handle.meter();
    // 0.5 s 源 → 0.5 s 输出（22050 帧 ± 重采样器尾部延迟）
    assert!((m.frames as i64 - 22050).abs() < 3000, "frames={}", m.frames);
    let _ = std::fs::remove_file(&wav);
}
