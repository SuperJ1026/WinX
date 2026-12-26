# WinX

Windows 顶部原生「灵动岛」桌面应用：**纯 Rust + Win32 + Direct2D/DirectWrite**，不依赖 Tauri，也不使用 WebView/HTML 渲染主界面。

> 仅支持 Windows 10 / 11（x64）。主界面零 WebView、零 Tauri；仅可选的「快捷刷抖音」窗口按需使用系统 WebView2 运行时。

![WinX 媒体展开（暗色）](docs/preview/winx-island-media-expanded.png)

| 收起态歌词 | 媒体展开（亮色） |
| --- | --- |
| ![收起态歌词](docs/preview/winx-island-media-collapsed-lyrics.png) | ![媒体展开亮色](docs/preview/winx-island-light-media-expanded.png) |

| 设置面板（暗色） | 设置面板（亮色） |
| --- | --- |
| ![设置暗色](docs/preview/winx-settings.png) | ![设置亮色](docs/preview/winx-settings-light.png) |

![原生 Toast](docs/preview/winx-toast.png)

## 功能特性

### 灵动岛形态与交互

- 紧贴屏幕工作区顶部的胶囊形分层窗口（上半圆角被画布上沿裁掉，不是悬浮卡片），
  `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE`，不占任务栏、不抢焦点。
- 收起态 `144×34`：默认实时时钟；有媒体播放时切换为迷你专辑封面/均衡器块 + 曲名；悬停轻微横向膨胀。
- **鼠标自动避让（收起态）**：光标靠近胶囊外扩区域时自动向上收缩，只保留顶部约 6 DIP 的极小边界
  （带主题色短条提示），不遮挡顶部被其它窗口占用的区域；只有光标抵达极小边界并继续向上移动时才向下
  恢复正常显示，离开触发区也会恢复；点击极小边界直接展开；展开态与全局快捷键显隐保持原有交互。
  可在设置面板开关（`autoAvoid`）并选择触发距离灵敏度「近 / 中 / 远」（`avoidSensitivity`）。
- 展开态 `384×94`（媒体播放时平滑加宽到 `480×94` 以容纳右侧实时频谱）：点击胶囊以双弹簧错频动画展开
  （宽度先拉开、高度稍后跟随、内容缩放淡入），显示大号时间日期或媒体播放控制面板。
- 歌词胶囊同样显示紧凑真实频谱：灵动岛内歌词模式下，收起态歌词胶囊在歌词文本右侧展示 8 根跳动频谱柱
  （与展开媒体面板共用同一份真实音频频谱数据），可在设置面板关闭（默认开启）。
- 按下压扁（squish）与欠阻尼回弹；固定透明画布 + `UpdateLayeredWindow` 逐像素 alpha 合成，
  弹簧动画由 `DwmFlush` 对齐显示器刷新，静止时停止重绘。
- 自适应明暗主题（默认跟随 Windows `AppsUseLightTheme`），可在设置面板切换为跟随系统 / 固定浅色 / 固定深色；
  暖金 / 赤陶品牌主题色 `#C8812D → #BE6A33 → #AC4F35`，不使用蓝紫色调。

### 媒体 Live Activity（SMTC）

- 通过 Windows 系统媒体会话（SMTC）读取当前歌曲（优先播放中，其次暂停），显示专辑封面、
  标题/歌手、可拖动进度条、上一首 / 播放暂停 / 下一首。
- 封面在媒体线程解码并裁剪为 160×160 预乘 BGRA，提取主色/辅色构成封面自适应主题色，
  柔光、进度条、播放按钮、频谱与歌词高亮随封面平滑过渡。
- 无封面时解析来源播放器/浏览器图标作为兜底；无图标时回退真实频谱渐变块与默认暖色主题。
- 封面延迟更新：SMTC 缩略图按原始字节指纹周期性比对，切入新歌时不再因占位图/暂时失败而永久缓存或提前放弃；
  酷狗曲目另优先读取本机 `ImagesCache/AlbumImg`（480px）封面缓存，未命中时回退在线搜索封面接口。
- 媒体源优先级：正在播放的音乐平台会话 > 正在播放的其它媒体 > 暂停中的音乐平台 > 暂停中的其它媒体。
- 播放进度：支持精确时间轴时直接读取并平滑推进；无时间轴的会话（如酷狗）可通过只读 MSAA
  读取窗口时间标签，或回退到歌词总时长与本地时钟估算；不支持 seek 时自动禁用拖动。
- **音乐应用音量调节**：展开媒体面板底部新增静音按钮 + 可拖动音量条（0–100%）与百分比/「静音」显示；
  在展开媒体面板上滚动鼠标滚轮每格 ±2% 调节并短暂高亮音量行；按 SMTC 来源应用 AUMID 匹配正在播放
  音乐应用的进程，通过 Core Audio 会话 `ISimpleAudioVolume` 只调节该应用在 Windows 音量合成器中的
  独立音量与静音（**不改系统总音量、不影响其它应用**），外部音量混合器的变化每 500ms 同步到界面；
  当前媒体应用没有可调节会话时隐藏音量行。点击媒体会话切歌后会自动切换到新应用的会话。
- **抖音网页端媒体**：浏览器（Edge / Chrome / Firefox 等）播放抖音时，SMTC 只给出通用标题
  「抖音-记录美好生活」且时间轴为空；WinX 通过 Windows UI Automation **被动**读取当前可见页面地址/标题、
  推荐流当前视频的 `aweme_id` 与播放条时间标签，后台抓取分享页 / 直播页 SSR 元数据，在灵动岛展示视频标题、
  作者与封面（多 CDN 候选回退），直播则展示直播间标题、主播、在线人数与开播状态（15s 刷新），展开面板以
  红色「直播中 · N人观看」徽标替代进度条并禁用进度拖动；没有视频 ID 的推荐流直播卡片/无话题视频用可见标题、
  作者、时间与作者公开头像兜底展示（排除侧栏/页脚等无关文本，避免把版权行误当标题）。
  无 SMTC 时间轴的抖音进度由外推时钟 + 页面采样/注入脚本精确进度驱动。
  快捷抖音 WebView2 窗口内注入状态桥接脚本，实时回报当前可见 `<video>` 的播放状态/进度/时长、`aweme_id`、
  作者/简介/封面与直播提示，并支持从灵动岛播放/暂停/拖动进度；快捷窗口音量按 WebView2 音频会话独立调节。

### 真实音频频谱（WASAPI 回环 + FFT）

- 独立音频线程通过 WASAPI loopback 捕获默认输出设备当前正在播放的系统混音（不占用麦克风、
  不弹录音提示）；单声道化后对 2048 点采样加 Blackman-Harris 窗做实时 FFT，
  映射为 16 段对数频段（45 Hz–16 kHz）电平，约 30 Hz 刷新，经无锁原子数组共享给 UI 线程。
- 展开媒体态最右侧绘制 16 根圆角频谱柱 + 峰值点，柱高完全跟随真实解析出的频段电平跳动，
  快起慢落并随封面主题色渐变；暂停/静音时电平归零自然回落到静止基线，不使用假动画。
- 收起态歌词胶囊右侧绘制 8 根紧凑频谱柱（启用灵动岛内歌词时）；独立歌词胶囊（overlay 模式）同样显示真实频谱；
  设置面板「音频频谱」开关可随时关闭，默认开启，关闭后展开媒体态与歌词胶囊均不显示频谱并恢复原宽度布局
  （`settings.json` 键 `audioSpectrum`）。
- 频谱采集按需运行：灵动岛隐藏、全屏自动避让、媒体暂停或关闭频谱时暂停 WASAPI 回环会话并释放设备，
  重新可见且播放时自动恢复，降低后台占用。
- 无封面占位块里的 4 根均衡器同样改用这份真实频谱数据（合并为 4 组频段）；
  预览 PNG 使用的静态示例数据仅存在于离屏预览构造中。
- 默认输出设备切换（扬声器/耳机/蓝牙）或设备失效时自动重建回环捕获会话；
  采集失败会静默重试并保持静止基线，不影响媒体控制与歌词功能。

### 同步歌词

- 本地歌词缓存解析：酷狗 `.krc`（固定密钥异或 + zlib + 逐字时间标签）/ `.lrc`（多时间标签、`[offset]`），
  按歌手 + 标题匹配，离线只读。
- QQ 音乐适配：优先读取客户端本地 QRC 歌词缓存（QMC1 异或 + 自定义 Triple-DES 变体 + zlib + 逐字时间戳 XML），
  按标题/歌手/专辑版本精确匹配；未命中时回退在线搜索与 LRC 接口，并校验版本避免串到 Live/录音室版本；
  支持 VIP 试听片段起点偏移对齐歌词。
- 网易云音乐适配：SMTC 会话 + 本地 `cloudmusic.elog` 实时状态机双路径（兼容不注册 SMTC 的客户端版本）；
  本地 `playingList` 优先、在线歌词/封面兜底；歌词优先请求新版 `/api/song/lyric/v1` 的 **YRC 逐字歌词**
  （兼容绝对/相对时间戳两种写法）并解析为真实词级时间，旧版 LRC 接口作为兜底；解析客户端全局热键并用 `SendInput` 控制播放。
- 逐字解密动画（约 0.65s）：扫描前端前显示随机符号并交叉淡入真实文字。
- 逐字/逐词卡拉 OK 高亮：KRC `<offset,duration>`、QRC `(start,duration)` 与网易云 YRC `(start,duration,0)`
  解析为真实词级时间片段，**与解密动画同时进行**：解密过程中已解锁文字立即用封面主题高亮色从左向右染色已唱部分，
  解锁完成后继续平滑扫过；LRC 等行级歌词按行时间均匀扫描。
  灵动岛内歌词（收起/展开）与独立歌词胶囊统一使用同一套渲染逻辑。
- 歌词显示位置可切换：
  - **灵动岛内**（默认）：收起态胶囊按当前歌词行宽度平滑加宽（最多 384），展开态显示在歌手行；
  - **独立歌词胶囊**：位于灵动岛下方的置顶透明分层窗口，整窗鼠标穿透、随胶囊高度实时移动、悬停半透明淡出。
- 长标题与长歌词在裁剪视口内平滑来回跑马灯，悬停或拖动进度时暂停；末尾预留间距保证完整露出。
- 全屏自动避让（全屏应用/游戏/演示时隐藏，退出后恢复）与多显示器停靠选择。

### 显隐与托盘

- **平滑隐藏 / 显示**：隐藏时向上滑出淡出，显示时从屏幕顶边滑入并轻微回弹；中途反向操作平滑衔接。
- **全局快捷键 `Ctrl+Alt+Q`**：在任意应用前台时切换显示/隐藏（隐藏时仍可接收热键）。
- 隐藏后不会因鼠标移到屏幕顶部而自动显示；恢复显示需使用 `Ctrl+Alt+Q`、独立模式托盘图标、
  设置面板按钮或控制台/宿主命令，避免隐藏状态被鼠标移动意外打断。
- **系统托盘**：运行时生成暖金/赤陶品牌图标；左键切换显隐，右键菜单提供「隐藏/显示灵动岛」
  「刷抖音（开启快捷刷抖音后）」「打开设置面板」「退出 WinX」；悬浮提示同步显示当前状态。
- 右键点击灵动岛直接打开原生设置面板。
- **单实例保护**：使用当前用户会话命名互斥体，重复启动时直接退出，避免多个灵动岛 / 托盘图标 / 音频采集线程。

### 原生独立设置面板

- 纯 `winx-ui` 分层窗口 + Direct2D 绘制，不依赖 Tauri/WebView，标题栏显示当前版本号。
- 设置项：
  - 歌词显示位置（灵动岛内 / 独立歌词胶囊）
  - 全屏时自动隐藏
  - 音频频谱（默认开启；关闭后隐藏媒体面板与歌词胶囊的跳动频谱）
  - 主题模式（跟随系统 / 浅色 / 深色）
  - 开机自动启动（默认关闭；写入当前用户 `HKCU\...\Run` 启动项）
  - 鼠标自动避让（默认开启；可选「近 / 中 / 远」触发灵敏度）
  - 停靠显示器（跟随鼠标 / 主显示器 / 显示器 2-4）
  - 歌词偏移校准（-5000..5000 ms，50ms 步进）
  - 快捷刷抖音（默认关闭）
- 动态「隐藏灵动岛 / 显示灵动岛」按钮；独立模式提供「退出 WinX」。
- 设置持久化到 `%APPDATA%\WinX\settings.json`。

### 快捷刷抖音（可选，默认关闭）

- 在设置面板中开启后，出现「刷抖音」按钮：在独立线程创建标准 Win32 顶层窗口，
  内嵌 Microsoft Edge **WebView2** 加载 `https://www.douyin.com/`，**不调用系统默认浏览器**。
- 窗口句柄固定，重复点击只恢复/聚焦已有窗口；关闭开关或退出进程时自动关闭。
- WebView2 用户数据目录：`%LOCALAPPDATA%\WinX\EBWebView`（持久保存登录态）。
- 窗口通过 `AddScriptToExecuteOnDocumentCreated` 注入页面状态桥接脚本（`platform/douyin_script.rs`），
  每 800ms 及播放/暂停/加载元数据事件时向宿主回报当前视频/直播间信息；灵动岛的播放/暂停/进度命令通过
  `ExecuteScript` 作用于当前可见视频，不自动切换页面或滚动。
- 需要系统已安装 WebView2 Runtime（Windows 11 通常自带；Windows 10 可从 Microsoft 官网安装）；
  缺失时会弹出明确的错误提示。

### 原生 Toast 渲染层

- `WinxToastController` 提供不依赖 Tauri/WebView 的原生 Toast 窗口：同屏最多 3 张卡片 + 「还有 N 条通知」排队胶囊，
  支持四种屏幕角落、入场/退场/重排弹簧动画、悬停暂停、每条独立倒计时、loading 流光与动作/关闭/整卡点击事件。
  倒计时进度条与 loading 流光在 vsync 连续帧循环中按真实帧间隔推进，显式进度更新做帧率无关的指数平滑，
  不再依赖 50ms 定时器触发 20fps 跳步；悬停暂停或全部动画收敛后自动回到静止零重绘。
- **自定义 Toast 图标**：`WinxToastItem.icon` 接受通用图片源（`data:image/...;base64,...` 或 `http(s)://`）。
  WinX 在独立 MTA 工作线程异步解析（base64 解码 / HTTP 拉取 → WinRT 解码 → 等比缩放、居中裁剪并预裁圆角为
  64×64 预乘 BGRA），UI 线程按源字符串缓存（LRU 48）并在结果到达后唤醒重绘；加载中、格式非法或失败时
  自动回退 `kind` 默认图标，不阻塞通知入场和动画。`winx-ui` 同步提供通用 `ImageData::round_corners`
  圆角 alpha 遮罩与多条目 LRU 位图缓存，支持多张自定义图标/封面同帧绘制。

## 运行要求

- Windows 10 / 11 x64
- Rust stable（见 `rust-toolchain.toml`）
- Microsoft Edge WebView2 Runtime（仅「快捷刷抖音」可选功能需要）

## 快速开始

```bash
# debug 构建：打开灵动岛 + 终端调试控制台
cargo run --bin winx

# 只开控制台不自动显示灵动岛
cargo run --bin winx -- --no-open

# debug 控制台同时打开原生设置面板
cargo run --bin winx -- --settings

# release 构建（windows_subsystem = "windows"，不弹出黑色命令框）
cargo build --release --bin winx
.\target\release\winx.exe
.\target\release\winx.exe --settings
```

首次运行（设置文件不存在）或传入 `--settings` 时会自动打开设置面板；之后可随时右键灵动岛打开。

## 调试控制台（debug 构建）

终端交互式输入命令，常用命令：

| 分类 | 命令 | 说明 |
| --- | --- | --- |
| 灵动岛 | `open [expanded]` / `close` | 打开（可指定直接展开）/ 隐藏 |
| 灵动岛 | `expand` / `collapse` / `toggle` | 展开 / 收起 / 切换 |
| 状态 | `status` | 显示灵动岛、主题、媒体源、快捷抖音与 Toast 状态 |
| 主题 | `theme [light\|dark\|system\|toggle]` | 切换明暗主题并持久化 |
| 歌词 | `lyrics [island\|overlay\|toggle]` | 切换歌词显示位置 |
| 歌词 | `offset [毫秒]` | 查看/设置歌词偏移校准（`offset reset` 归零） |
| 频谱 | `spectrum [on\|off\|toggle]` | 开关展开媒体面板与歌词胶囊的真实音频频谱（默认开启） |
| 启动 | `startup [on\|off\|toggle]` | 开关开机自动启动（当前用户启动项） |
| 避让 | `avoid [on\|off\|toggle\|near\|standard\|far]` | 开关鼠标自动避让 / 选择触发灵敏度 |
| 快捷抖音 | `douyin [on\|off\|toggle\|open]` | 开关快捷刷抖音 / 打开应用内抖音窗口 |
| 显示 | `fullscreen [on\|off\|toggle]` | 全屏时自动隐藏避让 |
| 显示 | `monitor [cursor\|primary\|display2..4]` | 切换停靠显示器 |
| 设置 | `settings` / `panel` | 打开原生设置面板 |
| 媒体 | `media [mock\|real\|toggle]` | 切换内置模拟媒体源 / 真实 SMTC |
| 媒体 | `play` / `pause` / `playpause` / `next` / `prev` / `seek <mm:ss\|ms>` | 控制当前媒体源 |
| 媒体 | `volume [0-100\|+N\|-N\|up\|down\|mute]` | 查看/调节当前音乐应用（音量合成器）的独立音量与静音 |
| Toast | `toast demo` / `toast info\|success\|warning\|error\|loading [标题 \| 描述]` | 原生 Toast 演示与添加通知 |
| Toast | `toast action` / `toast progress [0..1]` / `toast burst [n]` / `toast list` / `toast clear` / `toast anchor ...` | 动作通知 / 进度通知 / 排队测试 / 列表 / 清空 / 锚点 |
| 预览 | `preview [目录]` | 离屏渲染全部预览 PNG（默认 `target/winx-previews`） |
| 其他 | `help` / `quit` | 帮助 / 退出 |

控制台只响应用户输入，不会自动操纵鼠标或键盘。

## 项目结构

```text
WinX/
├─ Cargo.toml                  # workspace + 根包 winx（lib + bin winx）
├─ crates/winx-ui/             # 独立可复用的原生 UI 框架 crate
│  ├─ Cargo.toml
│  └─ src/
│     ├─ lib.rs                # 框架文档与导出
│     ├─ gfx.rs                # Direct2D + DirectWrite 绘制、WIC 离屏导出
│     └─ window.rs             # 分层窗口运行时（UI 线程 / vsync / DPI / 多屏 / 输入 / 定时器）
├─ src/
│  ├─ main.rs                  # 可执行入口（debug 控制台 / release GUI）
│  ├─ lib.rs                   # 独立启动入口与设置应用
│  ├─ settings.rs              # 设置 JSON 读写与持久化（%APPDATA%\WinX\settings.json）
│  ├─ theme.rs                 # 明暗主题调色板与系统主题读取
│  ├─ console/                 # debug 终端调试控制台
│  │  ├─ mod.rs                # 运行循环、状态机与各设置/媒体/Toast 命令执行
│  │  ├─ commands.rs           # 命令定义、帮助文本与参数解析
│  │  └─ tests.rs
│  ├─ toast_api.rs             # 原生 Toast 窄数据契约与事件
│  └─ native/                  # 按领域组织：根目录仅 mod.rs 与 snapshot.rs
│     ├─ mod.rs                # 模块导出、VolumeState、独立预览入口路由
│     ├─ snapshot.rs           # 离屏预览场景与统一预览清单
│     ├─ app/                  # 灵动岛控制器与窗口
│     │  ├─ mod.rs             # NativeWindow / IslandApp / LayeredApp 接线
│     │  ├─ avoid.rs           # 鼠标自动避让状态机与几何判定
│     │  └─ tests.rs
│     ├─ ui/                   # 灵动岛界面状态与绘制
│     │  ├─ mod.rs             # 状态、交互、布局与弹簧动画
│     │  ├─ draw.rs            # Direct2D 绘制实现（收起/展开/媒体/音量/歌词/频谱）
│     │  ├─ icons.rs           # 极简矢量图标
│     │  └─ tests.rs
│     ├─ media/                # 媒体子系统
│     │  ├─ mod.rs             # MediaController、命令通道与工作线程
│     │  ├─ session.rs         # SMTC 会话筛选、快照构建与播放命令
│     │  ├─ artwork.rs         # 封面解码、内容指纹刷新与图标缓存
│     │  ├─ extras.rs          # 歌词、网易云/QQ/酷狗封面与抖音网页信息补充、回退时钟
│     │  ├─ mock.rs            # 模拟媒体源与内存音量
│     │  ├─ volume.rs          # Core Audio 应用会话独立音量/静音（音量合成器）
│     │  ├─ audio.rs           # WASAPI 回环采集 + FFT 实时音频频谱分析
│     │  ├─ accent.rs          # 封面主色提取
│     │  ├─ app_icon.rs        # 来源应用图标解析兜底
│     │  ├─ image_decode.rs    # 通用图片字节解码与缩放裁剪
│     │  ├─ tests.rs
│     │  └─ adapters/          # 媒体平台适配器
│     │     ├─ douyin/         # mod.rs 类型/缓存; parse.rs 分享/直播 SSR; browser.rs UIA; service.rs 抓取
│     │     ├─ kugou/          # cover.rs 本地/在线封面；position.rs MSAA 进度与样本融合
│     │     ├─ netease/        # mod.rs 歌词/封面/热键；elog.rs cloudmusic.elog 状态机
│     │     └─ qqmusic/        # mod.rs QRC/在线歌词与版本校验；qrc.rs 本地 QRC 解密
│     ├─ lyrics/               # 歌词解析、解密动画与顶层歌词胶囊
│     │  ├─ mod.rs             # KRC/LRC/QRC 解析（含逐字词时间）与示例歌词
│     │  ├─ anim.rs            # 歌词逐字解密 + 卡拉 OK 高亮共享工具
│     │  └─ overlay.rs         # 独立顶层歌词胶囊窗口（LayeredApp 实现）
│     ├─ toast/                # 原生 Toast 渲染层
│     │  ├─ mod.rs             # WinxToastController（LayeredApp 实现）
│     │  ├─ icon.rs            # 自定义图标 data URL/URL 异步解析
│     │  └─ ui/                # 卡片布局、弹簧、排队计时、命中与绘制
│     ├─ settings_panel/       # 原生独立设置面板
│     │  ├─ mod.rs             # 窗口/交互/设置同步
│     │  ├─ draw.rs            # Direct2D 面板绘制
│     │  └─ tests.rs
│     ├─ platform/             # Windows 平台/桌面集成
│     │  ├─ tray.rs            # 系统托盘图标与原生菜单
│     │  ├─ display.rs         # 全屏检测与多显示器解析
│     │  ├─ autostart.rs       # 开机自启动注册表读写
│     │  ├─ instance.rs        # 单实例命名互斥体保护
│     │  ├─ douyin_script.rs   # 快捷抖音 WebView2 注入脚本（状态采集 + 播放/进度控制）
│     │  └─ douyin_window.rs   # 快捷刷抖音：Win32 + WebView2 窗口与消息桥接
│     └─ support/              # 跨模块共享工具
│        ├─ process.rs         # 进程枚举与 AUMID→进程/路径匹配
│        ├─ text.rs            # 曲目标题/歌手文本归一化与匹配
│        └─ http.rs            # 阻塞 HTTP 客户端与受限下载
├─ examples/snapshot.rs        # 批量生成预览 PNG
├─ docs/preview/               # README 使用的预览图
├─ .github/workflows/ci.yml    # Windows CI：fmt / clippy / test / release build
├─ LICENSE                     # MIT
└─ README.md
```

## winx-ui crate

`crates/winx-ui` 是可单独复用的 Windows 原生 UI 框架：

- `gfx`：Direct2D + DirectWrite 封装（`Gfx`、`Color`、`Rect`、`Font`、`ImageData`、`SurfaceTone`、
  `GlowKind`、柔和 SDF 阴影、渐变/柔光缓存、WIC 离屏 `render_to_png`）。
- `window`：`LayeredApp` trait + `WindowEnv` + `LayeredWindow` 运行时，负责独立 UI 线程、分层窗口、
  vsync 帧循环、Per-Monitor DPI、多显示器、鼠标捕获/离开/滚轮事件、定时器、显示/隐藏与销毁生命周期。

```bash
cargo doc -p winx-ui --no-deps --open
```

## 开发与测试

```bash
cargo fmt --all -- --check
cargo clippy --all-targets
cargo test -p winx           # 153 项单元测试
cargo test -p winx-ui        # 4 项单测 + 4 项文档测试
cargo doc -p winx-ui --no-deps
cargo run --example snapshot # 离屏渲染全部预览图到 target/winx-previews
```

## 数据与隐私

- 所有设置、缓存与 WebView2 数据均保存在本机用户目录：`%APPDATA%\WinX`、`%LOCALAPPDATA%\WinX`。
- 无遥测、无账号上传；不修改其它应用状态。媒体会话仅通过 Windows SMTC 只读获取，
  歌词/封面仅在需要时访问对应公开接口或读取本机播放器缓存。
- 抖音网页端信息：外部浏览器场景通过 UI Automation 被动读取当前可见页面（不发送输入、不切换标签页），
  仅访问抖音公开分享页/直播页获取标题、作者、封面与直播状态；快捷抖音窗口内注入的桥接脚本只读取当前页面
  可见视频/直播信息，并仅在用户点击灵动岛播放控制时调用当前视频的播放/暂停/进度接口。
- 音频频谱仅在内存中实时分析本机默认输出设备的回环混音用于界面绘制，不录音保存、不上传。
- 网易云无 SMTC 时的播放控制通过日志中记录的客户端全局热键配置发送按键；不会接管其它媒体会话。
- 「快捷刷抖音」仅打开抖音公开网页，不修改页面内容；第三方应用名称与商标归其各自权利人所有。

## License

[MIT](LICENSE)
