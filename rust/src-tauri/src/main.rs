//! MD 刻录排曲 · Rust 桌面版宿主（Tauri 2）
//!
//! 职责只有两件事：
//! 1. 原生文件能力（目录面板、打包落盘、读文件、Finder 显示）——替代 Electron 主进程 + 255 MB 运行时
//! 2. 对录台音频引擎（`md-engine`）的命令桥与事件转发

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use md_engine::{DspParams, Engine, EngineConfig, EngineStatus, Item, MeterSnapshot, ToneKind};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

struct AppState {
    engine: Mutex<Option<Engine>>,
    last_pack_dir: Mutex<Option<String>>,
}

impl AppState {
    fn new() -> Self {
        AppState { engine: Mutex::new(None), last_pack_dir: Mutex::new(None) }
    }
}

fn engine_handle(state: &State<'_, AppState>) -> Option<md_engine::EngineHandle> {
    state.engine.lock().ok().and_then(|g| g.as_ref().map(|e| e.handle()))
}

// ───────────────────────── 音频引擎命令 ─────────────────────────

#[tauri::command]
fn engine_devices() -> Vec<md_engine::DeviceInfo> {
    md_engine::device::output_devices()
}

/// 按新配置打开引擎（会先关掉旧引擎，设备被重新按指定采样率/缓冲帧数打开）
#[tauri::command]
async fn engine_open(app: AppHandle, state: State<'_, AppState>, cfg: EngineConfig) -> Result<EngineStatus, String> {
    let old = state.engine.lock().ok().and_then(|mut g| g.take());
    let app2 = app.clone();
    let (eng, handle) = tauri::async_runtime::spawn_blocking(move || {
        if let Some(o) = old {
            o.shutdown();
        }
        let a = app2.clone();
        let eng = Engine::start(cfg, move |ev| {
            let _ = a.emit("engine://event", &ev);
        });
        let h = eng.handle();
        (eng, h)
    })
    .await
    .map_err(|e| format!("启动音频引擎失败：{e}"))?;

    // 给控制线程一点时间把设备开起来，这样返回的状态里已经带着设备名/缓冲信息
    std::thread::sleep(std::time::Duration::from_millis(90));
    let status = handle.status();
    if let Ok(mut g) = state.engine.lock() {
        *g = Some(eng);
    }
    Ok(status)
}

#[tauri::command]
async fn engine_close(state: State<'_, AppState>) -> Result<(), String> {
    let old = state.engine.lock().ok().and_then(|mut g| g.take());
    if let Some(o) = old {
        let _ = tauri::async_runtime::spawn_blocking(move || o.shutdown()).await;
    }
    Ok(())
}

#[tauri::command]
fn engine_status(state: State<'_, AppState>) -> Option<EngineStatus> {
    engine_handle(&state).map(|h| h.status())
}

#[tauri::command]
fn engine_meter(state: State<'_, AppState>) -> Option<MeterSnapshot> {
    engine_handle(&state).map(|h| h.meter())
}

#[tauri::command]
fn engine_set_dsp(state: State<'_, AppState>, params: DspParams) -> Result<(), String> {
    let h = engine_handle(&state).ok_or("引擎未启动")?;
    h.set_dsp(params);
    Ok(())
}

#[tauri::command]
fn engine_load(state: State<'_, AppState>, items: Vec<Item>, start: usize) -> Result<(), String> {
    let h = engine_handle(&state).ok_or("引擎未启动")?;
    h.load(items, start);
    Ok(())
}

#[tauri::command]
fn engine_play(state: State<'_, AppState>) -> Result<(), String> {
    engine_handle(&state).ok_or("引擎未启动")?.play();
    Ok(())
}

#[tauri::command]
fn engine_pause(state: State<'_, AppState>) -> Result<(), String> {
    engine_handle(&state).ok_or("引擎未启动")?.pause();
    Ok(())
}

#[tauri::command]
fn engine_resume(state: State<'_, AppState>) -> Result<(), String> {
    engine_handle(&state).ok_or("引擎未启动")?.resume();
    Ok(())
}

#[tauri::command]
fn engine_stop(state: State<'_, AppState>) -> Result<(), String> {
    engine_handle(&state).ok_or("引擎未启动")?.stop();
    Ok(())
}

#[tauri::command]
fn engine_tone(state: State<'_, AppState>, on: bool, kind: ToneKind, freq: f32, level_db: f32) -> Result<(), String> {
    engine_handle(&state).ok_or("引擎未启动")?.tone(on, kind, freq, level_db);
    Ok(())
}

// ───────────────────────── 原生文件能力 ─────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AudioFile {
    path: String,
    name: String,
    size: u64,
    mtime_ms: u64,
}

fn audio_ext(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".mp3") || l.ends_with(".flac") || l.ends_with(".wav")
}

fn file_info(p: &Path) -> Option<AudioFile> {
    let md = fs::metadata(p).ok()?;
    if !md.is_file() {
        return None;
    }
    let name = p.file_name()?.to_string_lossy().into_owned();
    let mtime_ms = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Some(AudioFile { path: p.to_string_lossy().into_owned(), name, size: md.len(), mtime_ms })
}

/// 递归收集音频文件（深度上限 8，防止误拖整个磁盘）
fn collect_audio(paths: &[String]) -> Vec<AudioFile> {
    fn walk(dir: &Path, depth: u8, out: &mut Vec<AudioFile>) {
        if depth == 0 || out.len() >= 5000 {
            return;
        }
        let Ok(rd) = fs::read_dir(dir) else { return };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        for p in entries {
            let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            if name.starts_with('.') {
                continue;
            }
            if p.is_dir() {
                walk(&p, depth - 1, out);
            } else if audio_ext(&name) {
                if let Some(info) = file_info(&p) {
                    out.push(info);
                }
            }
        }
    }

    let mut out = Vec::new();
    for s in paths {
        let p = PathBuf::from(s);
        if p.is_dir() {
            walk(&p, 8, &mut out);
        } else if let Some(info) = file_info(&p) {
            if audio_ext(&info.name) {
                out.push(info);
            }
        }
    }
    out
}

/// 拖拽进窗口的路径（文件或目录）→ 音频文件清单
#[tauri::command]
fn native_collect_audio(paths: Vec<String>) -> Vec<AudioFile> {
    collect_audio(&paths)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackFile {
    name: String,
    src: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackReq {
    base_dir: String,
    folder_name: String,
    files: Vec<PackFile>,
    tracklist: Option<String>,
    m3u: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PackError {
    name: String,
    message: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PackRes {
    ok: bool,
    dir: String,
    written: Vec<String>,
    errors: Vec<PackError>,
    error: Option<String>,
}

/// 打包到文件夹：在 base_dir 下新建以专辑名命名的子目录，复制曲目并写清单
#[tauri::command]
async fn native_pack(app: AppHandle, req: PackReq) -> PackRes {
    tauri::async_runtime::spawn_blocking(move || pack_impl(&app, req))
        .await
        .unwrap_or_else(|e| PackRes {
            ok: false,
            dir: String::new(),
            written: Vec::new(),
            errors: Vec::new(),
            error: Some(format!("打包任务异常：{e}")),
        })
}

fn pack_impl(app: &AppHandle, req: PackReq) -> PackRes {
    if req.base_dir.is_empty() || req.folder_name.is_empty() {
        return PackRes {
            ok: false,
            dir: String::new(),
            written: Vec::new(),
            errors: Vec::new(),
            error: Some("bad-args".into()),
        };
    }
    let dir = Path::new(&req.base_dir).join(&req.folder_name);
    if let Err(e) = fs::create_dir_all(&dir) {
        return PackRes {
            ok: false,
            dir: dir.to_string_lossy().into_owned(),
            written: Vec::new(),
            errors: Vec::new(),
            error: Some(format!("创建目录失败：{e}")),
        };
    }

    let total = req.files.len();
    let mut written = Vec::new();
    let mut errors = Vec::new();
    for (i, f) in req.files.iter().enumerate() {
        let dest = dir.join(&f.name);
        match fs::copy(&f.src, &dest) {
            Ok(_) => written.push(f.name.clone()),
            Err(err) => errors.push(PackError { name: f.name.clone(), message: err.to_string() }),
        }
        let _ = app.emit("pack-progress", serde_json::json!({ "i": i + 1, "total": total, "name": f.name }));
    }

    // 曲目清单带 BOM（记事本/Excel 打开中文不乱码），m3u8 不带 BOM
    let mut text_err: Option<PackError> = None;
    if let Some(t) = &req.tracklist {
        if let Err(err) = fs::write(dir.join("曲目清单.txt"), format!("\u{feff}{t}")) {
            text_err = Some(PackError { name: "tracklist".into(), message: err.to_string() });
        }
    }
    if let Some(m) = &req.m3u {
        if let Err(err) = fs::write(dir.join("playlist.m3u8"), m) {
            text_err = Some(PackError { name: "m3u".into(), message: err.to_string() });
        }
    }
    if let Some(e) = text_err {
        errors.push(e);
    }

    PackRes {
        ok: true,
        dir: dir.to_string_lossy().into_owned(),
        written,
        errors,
        error: None,
    }
}

#[tauri::command]
async fn native_pick_folder(app: AppHandle, state: State<'_, AppState>, default_path: Option<String>) -> Result<Option<String>, String> {
    let fallback = default_path
        .filter(|s| !s.is_empty())
        .or_else(|| state.last_pack_dir.lock().ok().and_then(|g| g.clone()));
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let mut dlg = rfd::FileDialog::new().set_title("选择打包位置");
        if let Some(p) = fallback {
            if Path::new(&p).is_dir() {
                dlg = dlg.set_directory(&p);
            }
        }
        let picked = dlg.pick_folder().map(|p| p.to_string_lossy().into_owned());
        let _ = tx.send(picked);
    })
    .map_err(|e| e.to_string())?;
    let picked = rx.recv().map_err(|e| e.to_string())?;
    if let Some(p) = &picked {
        if let Ok(mut g) = state.last_pack_dir.lock() {
            *g = Some(p.clone());
        }
    }
    Ok(picked)
}

/// 原生文件面板挑音频：kind = "files" 多选文件 / "folder" 选文件夹（递归收集）
#[tauri::command]
async fn native_pick_audio(app: AppHandle, kind: String) -> Result<Vec<AudioFile>, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let dlg = rfd::FileDialog::new().set_title("选择音频文件或文件夹");
        let paths: Vec<String> = if kind == "folder" {
            dlg.pick_folder().map(|p| vec![p.to_string_lossy().into_owned()]).unwrap_or_default()
        } else {
            dlg.add_filter("音频", &["mp3", "flac", "wav"])
                .pick_files()
                .map(|v| v.into_iter().map(|p| p.to_string_lossy().into_owned()).collect())
                .unwrap_or_default()
        };
        let _ = tx.send(paths);
    })
    .map_err(|e| e.to_string())?;
    let paths = rx.recv().map_err(|e| e.to_string())?;
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    tauri::async_runtime::spawn_blocking(move || collect_audio(&paths))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn native_folder_exists(base_dir: String, folder_name: String) -> bool {
    Path::new(&base_dir).join(&folder_name).is_dir()
}

#[tauri::command]
fn native_reveal(path: String) -> bool {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg("-R").arg(&path).spawn().is_ok()
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let win_path = path.replace('/', "\\");
        std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{win_path}\""))
            .spawn()
            .is_ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = path;
        false
    }
}

#[tauri::command]
fn native_open(path: String) -> bool {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(&path).spawn().is_ok()
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer")
            .raw_arg(format!("\"{}\"", path.replace('/', "\\")))
            .spawn()
            .is_ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = path;
        false
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatRes {
    path: String,
    exists: bool,
    size: u64,
    mtime_ms: u64,
}

#[tauri::command]
fn native_stat(paths: Vec<String>) -> Vec<StatRes> {
    paths
        .into_iter()
        .map(|p| match fs::metadata(&p) {
            Ok(md) if md.is_file() => {
                let mtime_ms = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                StatRes { path: p, exists: true, size: md.len(), mtime_ms }
            }
            _ => StatRes { path: p, exists: false, size: 0, mtime_ms: 0 },
        })
        .collect()
}

/// 读取整个文件，以原始字节（ArrayBuffer）返回，避免 JSON 数组膨胀
#[tauri::command]
async fn native_read_file(path: String) -> Result<tauri::ipc::Response, String> {
    let bytes = tauri::async_runtime::spawn_blocking(move || fs::read(&path))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("读取失败：{e}"))?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
fn native_music_dir() -> String {
    // Windows 没有 HOME，用 USERPROFILE；macOS/Linux 用 HOME
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    let music = Path::new(&home).join("Music");
    if music.is_dir() {
        music.to_string_lossy().into_owned()
    } else {
        home
    }
}

#[tauri::command]
fn native_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

// ───────────────────────── 自测钩子（MD_SELFTEST=1 时启用） ─────────────────────────

/// 自测日志：直接打到标准输出，供命令行/CI 断言
#[tauri::command]
fn selftest_log(msg: String) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "[selftest] {msg}");
    let _ = out.flush();
}

#[tauri::command]
fn selftest_exit(app: AppHandle, code: i32) {
    use std::io::Write;
    let _ = writeln!(std::io::stdout(), "[selftest] exit {code}");
    let _ = std::io::stdout().flush();
    app.exit(code);
}

/// 生成一段 4 秒 440 Hz / -6 dBFS 的 44.1 kHz 立体声 WAV 给自测用
#[tauri::command]
fn selftest_wav_path() -> String {
    let path = std::env::temp_dir().join("md-selftest-tone.wav");
    let rate = 44100u32;
    let frames = rate * 4;
    let data_len = frames * 4;
    let mut v: Vec<u8> = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * 4).to_le_bytes());
    v.extend_from_slice(&4u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let s = ((2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin() * 0.5 * 32767.0) as i16;
        v.extend_from_slice(&s.to_le_bytes());
        v.extend_from_slice(&s.to_le_bytes());
    }
    let _ = fs::write(&path, &v);
    path.to_string_lossy().into_owned()
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            if std::env::var("MD_SELFTEST").is_ok() {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    if let Some(w) = handle.get_webview_window("main") {
                        let _ = w.eval(include_str!("../selftest.js"));
                    }
                });
            }
            Ok(())
        })
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            engine_devices,
            engine_open,
            engine_close,
            engine_status,
            engine_meter,
            engine_set_dsp,
            engine_load,
            engine_play,
            engine_pause,
            engine_resume,
            engine_stop,
            engine_tone,
            native_collect_audio,
            native_pack,
            native_pick_folder,
            native_pick_audio,
            native_folder_exists,
            native_reveal,
            native_open,
            native_stat,
            native_read_file,
            native_music_dir,
            native_version,
            selftest_log,
            selftest_exit,
            selftest_wav_path,
        ])
        .run(tauri::generate_context!())
        .expect("启动 MD 刻录排曲失败");
}
