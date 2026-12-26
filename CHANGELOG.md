# Changelog

## 未发布

- 音乐应用音量调节：展开媒体面板新增静音按钮、可拖动音量条（0–100%）与百分比/「静音」显示；鼠标滚轮在展开媒体面板上每格 ±2% 调节并高亮；按 SMTC 来源应用匹配进程，通过 Core Audio 会话 `ISimpleAudioVolume` 只调节当前音乐播放应用的音量合成器独立音量/静音（不改系统总音量），外部变化自动同步
- 酷狗封面修复：SMTC 缩略图改为按内容指纹持续检测延迟更新、缺失不再 4 次后永久放弃；新增酷狗本地 `ImagesCache/AlbumImg`（480px）封面缓存与在线搜索封面回退，避免默认占位图长期不更新
- `winx-ui` 新增 `LayeredApp::on_mouse_wheel` 与 `WM_MOUSEWHEEL` 分发（屏幕坐标转画布 DIP）
- 调试控制台新增 `volume [0-100|+N|-N|up|down|mute]` 命令，`status` 显示当前音乐应用音量
- **WinX 插件**：新增 `get_volume` / `set_volume` / `toggle_mute` 命令与 `WinxPage` 音乐应用音量滑块/静音控制
- 抖音网页端媒体支持：外部浏览器（Edge/Chrome/Firefox 等）播放抖音时通过 UI Automation 被动读取可见页面 URL/标题、推荐流当前视频 `aweme_id` 与播放条时间标签，后台抓取抖音分享页/直播页 SSR 元数据：视频标题/作者/封面（多 CDN 候选回退、失败退避重试）与直播信息（直播间标题、主播、在线人数、开播状态，15s 刷新）；无视频 ID 的推荐流直播卡片/无话题视频用可见标题、作者、时间与作者公开头像兜底（排除页脚版权等无关文本）；无时间轴时用采样锚点 + 外推时钟推进进度
- 快捷刷抖音 WebView2 窗口注入状态桥接脚本：实时回报当前可见 `<video>` 的播放状态/进度/时长、`aweme_id`、作者/简介/封面与直播提示，支持灵动岛播放/暂停/拖动进度；关闭窗口清空状态
- 媒体快照新增 `is_live` / `live_label`：直播内容展开面板绘制红色「直播中 · N人观看」徽标替代进度条且禁用进度拖动；快捷抖音窗口音量按 `msedgewebview2.exe` 独立音频会话调节；离屏预览新增 `media-expanded-live` / `light-media-expanded-live`（共 34 项）
- 内部结构重构：`native` 按领域组织为 `app` / `ui` / `media`(含 `adapters` 酷狗/网易云/QQ 音乐/抖音网页端) / `lyrics` / `toast` / `settings_panel` / `platform` / `support` 目录，根目录仅保留 `mod.rs` 与 `snapshot.rs`；`media` / `ui` / `settings_panel` / `app` / `toast` / `console` 拆分职责子模块并独立测试文件；进程枚举、AUMID 匹配、文本归一化与 HTTP 下载收敛为共享 `support` 工具；预览清单集中到 `snapshot.rs`，示例程序复用同一入口

## 0.2.0

- 歌词逐字/逐词卡拉 OK 高亮：KRC `<offset,duration>` 与 QRC `(start,duration)` 解析为真实词级时间片段，LRC 按行时间均匀扫描；灵动岛内歌词与独立歌词胶囊统一双色扫过效果，且解密动画期间同步渲染已唱高亮
- 独立歌词胶囊（overlay 模式）新增真实音频频谱，与灵动岛共用 WASAPI 回环分析结果
- 频谱采集后台优化：灵动岛隐藏、媒体暂停或关闭频谱时自动暂停 WASAPI 回环会话并释放设备
- 设置面板新增「主题模式」（跟随系统 / 浅色 / 深色）、「开机自动启动」开关，并显示当前版本号；新增设置项 `themeMode`、`autoStart`
- 调试控制台：`theme` 命令持久化主题设置，新增 `startup [on|off|toggle]` 命令
- 单实例保护：同一会话只允许运行一个 WinX 实例，避免重复灵动岛 / 托盘图标 / 音频采集
- 鼠标自动避让（收起态）：光标靠近灵动岛时自动向上收缩，只保留顶部极小贴顶边界；移到边界并继续向上移动才向下恢复正常显示，离开触发区同样恢复；点击极小边界直接展开；快捷键显隐行为保持不变
- 自动避让可配置：设置面板新增「鼠标自动避让」开关与「近 / 中 / 远」触发灵敏度（设置项 `autoAvoid`、`avoidSensitivity`），控制台新增 `avoid [on|off|toggle|near|standard|far]` 命令
- 网易云歌词优先请求新版 `/api/song/lyric/v1` 的 YRC 逐字歌词并解析真实词级时间，旧版 LRC 接口作为兼容兜底
- 修复：隐藏灵动岛后鼠标移到屏幕顶部仍会重新唤出灵动岛；移除隐藏态顶部热区轮询，隐藏后仅通过 `Ctrl+Alt+Q`、托盘图标、设置面板或控制台/宿主命令恢复显示

## 0.1.1

- 新增 WASAPI 回环采集 + FFT 真实音频频谱：展开媒体态右侧 16 段跳动频谱柱与峰值点、歌词胶囊右侧 8 段紧凑频谱，无封面占位块同步真实频谱
- 设置面板新增「音频频谱」开关（默认开启，设置项 `audioSpectrum`），支持关闭频谱显示；调试控制台新增 `spectrum [on|off|toggle]` 命令

## 0.1.0

- 首个独立版本：Windows 顶部原生灵动岛（纯 Rust / Win32 / Direct2D）
- SMTC 媒体 Live Activity、封面自适应主题、进度/seek、媒体源优先级
- 本地歌词解析（KRC/LRC）、QQ 音乐本地 QRC、网易云 SMTC/elog 双路径适配
- 灵动岛内歌词与独立置顶歌词胶囊、逐字解密动画、长文本跑马灯
- 全屏自动避让、多显示器停靠、亮暗暖金/赤陶主题
- 原生独立设置面板、系统托盘、平滑显隐动画、全局快捷键 `Ctrl+Alt+Q`、顶部热区唤出
- 可选快捷刷抖音窗口（WebView2，默认关闭）
- 原生 Toast 渲染层（`WinxToastController`）
- 独立 `winx-ui` UI 框架 crate 与完整文档
