# Matcha 0.1.2

- Tauri 2 与 Rust 桌面版，保留游戏启动、Mod、服务器、工坊、GameMaps、B站、浏览器和 DLL 平台；移除 Node 后端、模型与助手。
- 社区加速使用主／备用工坊 API、CDN IP 优选和独立 DNS，替换旧 Steam++ 组件。
- 页面按需加载；后台只查询游戏进程，操作后、手动刷新和重新激活窗口时更新完整状态。工坊封面不再扫描 Mod 或共享 VPK。
- 正式分发切换为中文 NSIS 单 EXE 安装包，包含全部应用资源，并自动检查 WebView2。
- 默认字体使用完整字库 WOFF2，背景音乐使用 16 分钟双声道 Opus；正式程序启用 ThinLTO，减少包体。

下载 `Matcha_0.1.2_x64-setup.exe`，运行安装程序后启动 Matcha；安装时自动检查并安装 WebView2 Runtime。

[使用手册](https://github.com/seokua/Matcha-Launcher/blob/v0.1.2/docs/platform/MATCHA_DESKTOP.md)
