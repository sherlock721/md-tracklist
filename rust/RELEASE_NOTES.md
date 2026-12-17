# MD 刻录排曲 2.0.0 · Rust 重写 + 专业对录台

2.0 把桌面版从 **Electron + 网页 `<audio>`** 重写为 **Rust（Tauri 2 宿主 + 自研音频引擎 `md-engine`）**，并把「对录台」升级成带采样率锁定、调音 DSP、测试音和电平表的专业对录台。界面仍是同一份 `index.html`，网页版与 Electron 版继续可用（无引擎时自动回退到 `<audio>` 路径）。

## 体积

| | 旧 Electron 版 | Rust 2.0 |
|---|---|---|
| macOS `.app` | 254 MB | **9.8 MB**（单可执行文件 9.2 MB） |
| Windows 安装包 | 115.7 MB | **1.8 MB**（便携 exe 5.6 MB） |

不再打包 Chromium / Node，界面跑在系统 WebKit（macOS）/ WebView2（Windows 10/11）上。

## 对录台新特性（Rust 桌面版自动启用）

- **采样率 / 缓冲**：直接向 CoreAudio / WASAPI 申请输出；下拉列出每块声卡支持的采样率，默认锁定 **44.1 kHz**（MD 光纤必须）；缓冲 128–2048 帧可选并显示对应毫秒延迟；IO 线程提为实时优先级（macOS `thread_policy_set` 时间约束策略 / Windows MMCSS「Pro Audio」）
- **重采样锁定**：48 kHz / 96 kHz 等源文件由 rubato 高质量 sinc 重采样到输出时钟，对录台会标注「已重采样到输出时钟」
- **调音台 DSP**（逐样本、热更新）：输入增益、输出增益、平衡 L↔R、三段参量 EQ（低架 / 峰值带 Q / 高架，±12 dB）、立体声联动限幅器（阈值 + 释放，瞬时启动 + 指数释放）；设置随界面持久化
- **测试音发生器**：1 kHz / 440 Hz / 100 Hz 正弦、粉红噪声、白噪声，电平 -40～0 dBFS 可调，用来把 MD 机 REC LEVEL 校到 -6～0 dB
- **电平表与诊断**：峰值 + 峰值保持 + RMS（dBFS）、限幅衰减量、削波计数、欠载计数、环形缓冲水位
- **样本级对录序列**：引导静音 3 s → 曲目 → 曲间静音整条交给引擎；静音按**样本数**生成，曲目边界由音频线程按已播帧数回报，不依赖 JS 定时器；进度时钟取自引擎实际播出的帧数，暂停 / 继续无缝
- **引擎内部**：symphonia 流式解 mp3 / flac / wav（内存占用恒定）、无锁环形缓冲（rtrb）、独立控制线程，音频回调零分配零加锁
- **原生文件能力**：rfd 目录面板、打包落盘、原始字节读取、拖拽导入并记录真实路径（重开自动恢复挂载）

## 平台

- **Windows 10/11 x64**：`MD-Tracklist-2.0.0-x64-setup.exe`（NSIS 安装包，按用户安装，界面可选简体中文 / 英文，缺 WebView2 自动下载引导器）或 `MD-Tracklist-2.0.0-x64-portable.exe`（便携版，需系统已有 WebView2）
- **macOS 11+（Apple Silicon）**：`cd rust && npm install && npm run build` → `rust/target/release/bundle/macos/MD 刻录排曲.app`
- 未签名构建：Windows SmartScreen 首次会提示「更多信息 → 仍要运行」

## 验证

- `cargo test -p md-engine`：macOS 23 项（DSP 数学、解码/重采样、真实声卡端到端）；Windows CI 22 项通过（runner 无声卡，4 个依赖真实设备的用例自动跳过）
- 应用内自测 `MD_SELFTEST=1`：29 项全过（测试音 -20 dBFS、输入增益 +6 dB、低架 +9 dB、限幅压 -12 dB 且削波 0、48 kHz↔44.1 kHz 切换、引导 + 曲目 + 暂停继续总时长 0:07、欠载 0）
- 无引擎浏览器版回归 13 项通过

## 已知边界

- Windows 的 WASAPI 出声路径只验证了编译与纯计算 / DSP 测试，未在真机听测；首次使用请确认对录台能列出设备、44.1 kHz 能开流、测试音电平表有读数
- 光纤是单向数字流：软件无法遥控 MD 机的 REC / STOP，也无法写入曲目名
- Linux 需系统安装 webkit2gtk，未提供预编译包
