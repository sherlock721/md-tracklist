# MD 刻录排曲 · MD Tracklist Studio

[English](README.md) · **简体中文**

**在线直接用：https://sherlock721.github.io/md-tracklist/**

给 **MiniDisc（MD）SP 模式刻录** 用的本地音乐播放器 + 专辑时长核算工具。

MD 碟片的容量不是按文件体积算的，而是**按时间**：SP 模式下 74 分钟碟就是 74:00，80 分钟碟就是 80:00。刻一张碟之前，你需要知道这一批曲子加起来够不够放——这个工具就是干这件事的。

**2.0 起桌面版已用 Rust 重写**（Tauri 2 + 自研音频引擎 `md-engine`）：macOS `.app` 从 254 MB 降到 **9.8 MB**，Windows 安装包从 115.7 MB 降到 **1.8 MB**；对录台升级为带采样率锁定、调音 DSP、测试音与电平表的专业对录台。网页版仍是单文件零依赖的 `index.html`，双击就能用。

## 2.0 新特性：Rust 重写 + 专业对录台

**体积**

| | 旧 Electron 版 | Rust 2.0 |
|---|---|---|
| macOS `.app` | 254 MB（Electron Framework 占 250 MB，应用代码只有 1.5 MB） | **9.8 MB**（单可执行文件 9.2 MB） |
| Windows 安装包 | 115.7 MB | **1.8 MB**（便携 exe 5.6 MB） |

不再打包 Chromium / Node：界面跑在系统自带的 WebKit（macOS）/ WebView2（Windows 10/11）上；音频引擎是纯 Rust，LTO + strip，symphonia 只编 mp3 / flac / wav / pcm。

**对录台（Rust 桌面版自动启用，网页版 / Electron 版回退到 `<audio>` 路径）**

- **采样率 / 缓冲**：直接向 CoreAudio / WASAPI 申请输出；列出每块声卡支持的采样率，默认锁定 **44.1 kHz**（MD 光纤必须）；缓冲 128～2048 帧可选并显示毫秒延迟；IO 线程提为实时优先级（macOS 时间约束策略 / Windows MMCSS「Pro Audio」）
- **重采样锁定**：48 kHz / 96 kHz 等源文件由 rubato 高质量 sinc 重采样到输出时钟，对录台标注「已重采样到输出时钟」
- **调音台 DSP**（逐样本、热更新）：输入增益、输出增益、平衡 L↔R、三段参量 EQ（低架 / 峰值带 Q / 高架，±12 dB）、立体声联动限幅器（阈值 + 释放）
- **测试音发生器**：1 kHz / 440 Hz / 100 Hz 正弦、粉红噪声、白噪声，电平 -40～0 dBFS 可调，用来把 MD 机 REC LEVEL 校到 -6～0 dB
- **电平表与诊断**：峰值 + 峰值保持 + RMS（dBFS）、限幅衰减量、削波计数、欠载计数、环形缓冲水位
- **样本级对录序列**：引导静音 3 s → 曲目 → 曲间静音整条交给引擎；静音按样本数生成，曲目边界由音频线程按已播帧数回报，不依赖 JS 定时器；进度取自引擎实际播出的帧数，暂停 / 继续无缝
- **引擎内部**：symphonia 流式解码、无锁环形缓冲（rtrb）、独立控制线程，音频回调零分配零加锁

**Windows 安装包**：[Releases · v2.0.0-win](https://github.com/sherlock721/md-tracklist/releases/tag/v2.0.0-win)（`setup.exe` 安装包 / `portable.exe` 便携版；未签名，SmartScreen 首次提示「更多信息 → 仍要运行」）。

![MD 刻录排曲 · 中文界面 · 暗色皮肤](docs/screenshots/zh-dark.png)

| 白色皮肤 | 护眼皮肤（米黄纸感） |
|---|---|
| ![白色皮肤](docs/screenshots/zh-light.png) | ![护眼皮肤](docs/screenshots/zh-eye.png) |

超出碟片容量时进度条转红，并直接告诉你该删多少：

![超容量警示](docs/screenshots/zh-over.png)

## 中英文切换

界面提供**中文 / 英文**两套文案。点右上角的 **中 / EN** 切换器（就在皮肤色点左边），立即生效，选择会和其他设置一起记住。

界面语言和你的数据无关：曲名、艺术家、标签永远不会被翻译。

## 为什么不用普通播放器

普通播放器只告诉你"这批歌有 320MB"。MD 要的是"这批歌 68 分 12 秒，80 分钟碟还剩 11 分 48 秒，第 17 首开始就超了"。

而且**不能掐着秒数刻满**：机器在每首之间要写曲目标记和间隙，碟尾太满容易刻坏。所以核算里默认扣掉：

- **安全余量 30 秒**（整张碟）
- **每曲开销 1 秒**（模拟 TOC 条目与曲间空隙）

两个值都能在界面上调。

## 功能

**播放**
- 支持 mp3 / flac / wav
- 播放、暂停、上一首、下一首、进度拖动、音量
- 顺序 / 列表循环 / 单曲循环 / 随机
- 快捷键：空格播放暂停、`←` `→` 前后 5 秒、`Shift + ←` `→` 切换曲目

**曲库**
- 拖文件或整个文件夹进来，也可以从系统里直接拖拽目录
- 自动读 ID3v2 / FLAC Vorbis Comment / WAV LIST-INFO 标签
- 没标签则从文件名推断（`歌手 - 歌名`、`01 歌名` 等）
- 读不到或读错，可以手动改标题 / 艺术家 / 时长

**排序**
- 按标题、艺术家、专辑、时长、导入顺序排序
- 一键切换升序 / 降序，中文按拼音排
- 搜索框同时匹配标题、艺术家、专辑和标签

**标签**
- 给任意曲目打标签，比如 经典 / 怀旧 / 日韩 / citypop，标签自己输
- 标签栏按使用次数排列，支持多选叠加筛选（经典 + 怀旧 = 两个都有的）
- 点曲目下方的小标签，可以直接按它筛选
- 多选后批量打标签：`⌘/Ctrl + 点击` 逐个选，`Shift + 点击` 连选
- 批量打标签时，勾选的会加到每一首上，取消勾选共同标签则从每首移除

**外观**
- 四套皮肤：暗色（台机）、灰色、白色、护眼（米黄纸感）
- 中英文双语界面，右上角一键切换
- 皮肤和语言都会记住，下次打开还是这套

**专辑（自定义碟）**
- 新建、改名、复制、删除多张专辑
- 拖拽或点 `＋` 加入曲目，拖拽行调整顺序
- 实时统计曲目数与总时长
- **逐曲累计时长**：直接看出第几首会撞到碟尾，超出的行会变暗
- 智能补满：按剩余空间自动挑歌塞满
- 导出曲目清单（TXT）或 CSV，用来写碟片标签

**对录台（光纤 → MD 实时对录）**
- 专辑面板点「对录台」，打开专门的对录控制台
- Rust 桌面版另带采样率 / 缓冲选择、调音台 DSP、测试音、RMS / 削波 / 欠载诊断等专业功能，见上文「2.0 新特性」；以下为基础功能（网页版 / Electron 版同样具备）
- **选择输出设备**：桌面版和 Chrome / Edge 可列出音频输出设备，直接选接光纤的那块声卡；浏览器不支持时用系统声音设置把默认输出改成光纤声卡
- **电平峰值表**：L / R 双声道实时峰值（dBFS），接近 0 dB 会变红提醒削波
- **输出电平**：数字增益滑块，与主播放器音量联动；数字光纤建议保持 0 dB，录音电平交给 MD 机上的 REC LEVEL
- **曲间静音**：可调 0～10 秒（默认取「每曲开销」），MD 靠静音自动打曲目记号；太短会并曲，太长浪费碟面
- **对录会话**：3 秒引导（留给你按 MD 机的 REC → PLAY）→ 按专辑顺序播放 → 曲目间插静音 → 到安全余量自动停；支持暂停 / 继续 / 停止
- 附对录前检查清单：光纤接法、44.1 kHz / 16-bit 采样率、数字输入选择、REC LEVEL、SCMS 代次限制、碟片容量

> 硬件边界：光纤是**单向数字音频流**，软件只能控制 PC 端的播放，**无法遥控 MD 机的 REC / STOP，也无法写入曲目名**。初代安桥 MD-105（1998）有 2 个 TOSLINK 输入但没有采样率转换器，PC 光纤输出必须锁在 **44.1 kHz / 16-bit PCM**，48 kHz 会显示 `D. In Unlock`。 REC LEVEL 在 X / TX 机型上可通过 `Rec Level?` 菜单调，初代机型请按机身实测。

**打包到文件夹**
- 点「打包到文件夹」，在系统对话框里选一个目标目录，程序会在里面**新建一个以专辑名命名的文件夹**，把曲目按专辑顺序复制进去
- 文件按 `01 标题 - 艺术家.flac` 命名，序号就是刻录顺序，扩展名保持原样
- 文件名里 Windows / macOS 不允许的字符会自动替换，过长的名字会截断
- 同一个文件夹里顺带写 `曲目清单.txt` 和 `playlist.m3u8`，丢给刻录软件或播放器就能直接按顺序读
- 没挂载音频文件的曲目会跳过并在结果里报数，其余照常打包
- 目标文件夹已存在时，同名文件覆盖，其他文件不动

![打包到文件夹](docs/screenshots/zh-pack.png)

**容量核算**
- 60 / 74 / 80 分钟碟一键切换
- 剩余时间、纯音频时长、预留开销、占用百分比
- 超容量时变红并提示"需要删掉约 X 分 X 秒"，如果换 80 分钟碟能放下会直接建议换碟

## Rust 桌面版：构建与实现

`rust/` 是 2.0 的 Rust 工程（cargo workspace）：

- `engine/`（`md-engine`）：cpal 直连 CoreAudio / WASAPI、symphonia 流式解码、rubato 重采样、rtrb 无锁环、DSP 调音链、电平表；音频回调零分配零加锁，独立控制线程负责解码与补数据
- `src-tauri/`：Tauri 2 宿主，命令桥（设备枚举、引擎控制、rfd 目录面板、打包落盘、原始字节读文件、拖拽路径导入并记录 `srcPath`）+ `ui/bridge.js`（把 `mdNative` 与 `window.mdNative.engine` 暴露给界面）
- 界面仍是根目录同一份 `index.html`，`src-tauri/scripts/sync.js` 在构建前同步并注入 `bridge.js`；无引擎的网页版 / Electron 版自动回退到 `<audio>` 路径
- Windows 适配：所有 cpal 调用集中在专用线程（规避 WASAPI 枚举器的跨线程 COM 问题）、MMCSS「Pro Audio」、`explorer /select`

```bash
cd rust
npm install               # 只装 @tauri-apps/cli
npm run build             # macOS → rust/target/release/bundle/macos/MD 刻录排曲.app
                          # Windows → rust/target/release/bundle/nsis/*.exe（见 src-tauri/tauri.windows.conf.json）
cargo test -p md-engine   # macOS 23 项：DSP 数学、解码/重采样、真实声卡端到端
```

应用内自测（启动真实应用，走界面路径检查 29 项）：

```bash
MD_SELFTEST=1 "rust/target/release/bundle/macos/MD 刻录排曲.app/Contents/MacOS/md-tracklist"
```

Windows 安装包由 GitHub Actions（`.github/workflows/windows.yml`）在 `windows-latest` 上原生编译并发布到 Release `v2.0.0-win`。旧的 Electron 版保留在 `desktop/`，与新界面共用同一份 `index.html`。

## 用法

直接双击 `index.html`，或者：

```bash
python3 -m http.server 8000
# 打开 http://localhost:8000
```

推荐用本地服务器打开：Safari 在 `file://` 下会拒绝写入 localStorage，用 `file://` 打开时数据不会自动保存（页面会提示）。Chrome 一般没这个限制。

### 桌面版（macOS）——不用折腾的版本

网页只有在 Chromium 里、从 `https` 或 `localhost` 打开时，才被允许往你选的文件夹里写文件。这是浏览器的安全模型，应用这边绕不过去。桌面版是原生的 macOS 应用：用系统面板选目录，由应用自己复制文件，没有 ZIP、没有换地址、没有「请用 Chrome 打开」。

```bash
cd desktop
npm install
npm run build          # 产物：desktop/dist/MD 刻录排曲-darwin-arm64/MD 刻录排曲.app
```

把 `.app` 拖进「应用程序」即可。也可以直接从源码运行：

```bash
cd desktop && npm start
```

桌面版多出来的东西：

- **打包到文件夹** 直接弹出 macOS 原生目录选择面板，选完就把歌曲复制过去，完成后可一键「在 Finder 中显示」
- **曲库自动恢复挂载** —— 每首歌都记住了绝对路径，重开应用直接能播，不用再手动「重新挂载」
- 没有浏览器权限弹窗，不受 `file://` 限制，断网可用

界面是同一份源码：每次构建前 `desktop/scripts/sync.js` 会把根目录的 `index.html` 同步进应用，浏览器版和桌面版不会走偏。

预置的包是 **Apple Silicon（arm64）**。Intel 机器把 `desktop/package.json` 里的 `--arch=arm64` 改成 `x64` 再构建。

### 浏览器版想直接用「打包到文件夹」

这个功能必须有真实的 HTTP 地址，`file://` 不行。macOS 上直接**双击仓库里的 `start.command`**：它会起一个 8123 端口的本地服务，并用 Chrome 打开 `http://127.0.0.1:8123`。

或者手动来：

```bash
python3 -m http.server 8123
# 然后用 Chrome / Edge 打开 http://127.0.0.1:8123
```

注意 `http://127.0.0.1:8123` 和 `file://` 是**两个不同的源**，曲库在那边是空的。先在原页面「备份」导出 JSON，再到新地址「恢复」一下。

### 发布到 GitHub Pages

整个仓库就一个 `index.html`，推到 GitHub 后在仓库 Settings → Pages 里选 `main` 分支根目录即可。

## 关于数据保存

- 曲目信息、时长、专辑结构存在 localStorage，关掉浏览器不丢。
- **音频文件本身不会被存进去**（一张无损碟几百 MB，浏览器存不下）。刷新后曲目还在、时长统计照常可用，但点播放会提示未挂载——点右上角「重新挂载」重新选一次文件/文件夹，靠文件名和大小自动对上。**桌面版不需要这一步**：它记住每个文件的绝对路径，启动时自动把整个曲库挂回去。
- 换电脑或清了缓存，用「备份」导出 JSON，再用「恢复」读回来。

## 支持与不支持

| 格式 | 播放 | 标签 |
|---|---|---|
| mp3 | ✓ | ID3v2.2 / 2.3 / 2.4（含 GBK 兼容） |
| flac | ✓ | Vorbis Comment + STREAMINFO 算时长 |
| wav | ✓ | LIST-INFO / 内嵌 ID3 |
| ape / wma / dsf / m4a | ✗ | — |

老中文 MP3 里 ID3 标称 `ISO-8859-1` 但实际塞的是 GBK 字节很常见，代码里做了探测：能按 GBK 解出汉字就用 GBK，否则退回 latin1。

## 浏览器

Chrome / Edge / Safari 新版都可以。用的是原生 `<audio>`、File API、Drag & Drop，没有构建步骤，没有第三方库。

**打包到文件夹**只能在 Chrome / Edge 通过 `https://` 或 `http://localhost` 打开时生效。两种情况下会失败，都不是代码的问题：

- **Safari 和 Firefox** 没有提供让网页写入指定文件夹的接口 —— 程序会先问你要不要 ZIP，不会偷偷换掉。
- **`file://`**（直接双击 `index.html`）会被 Chrome 自己拦下来：所有浏览器都禁止本地文件页面写目录。

选不了目录时，程序会明确告诉你是哪一种情况，并给出「重试选择文件夹 / 下载 ZIP」两个选项，不会再静默降级。

## License

MIT
