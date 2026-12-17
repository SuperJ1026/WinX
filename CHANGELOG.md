# Changelog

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
