# Changelog

## 0.2.0

- 歌词逐字/逐词卡拉 OK 高亮：KRC `<offset,duration>` 与 QRC `(start,duration)` 解析为真实词级时间片段，LRC 按行时间均匀扫描；灵动岛内歌词与独立歌词胶囊统一双色扫过效果，且解密动画期间同步渲染已唱高亮
- 独立歌词胶囊（overlay 模式）新增真实音频频谱，与灵动岛共用 WASAPI 回环分析结果
- 频谱采集后台优化：灵动岛隐藏、媒体暂停或关闭频谱时自动暂停 WASAPI 回环会话并释放设备
- 设置面板新增「主题模式」（跟随系统 / 浅色 / 深色）、「开机自动启动」开关，并显示当前版本号；新增设置项 `themeMode`、`autoStart`
- 调试控制台：`theme` 命令持久化主题设置，新增 `startup [on|off|toggle]` 命令
- 单实例保护：同一会话只允许运行一个 WinX 实例，避免重复灵动岛 / 托盘图标 / 音频采集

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
