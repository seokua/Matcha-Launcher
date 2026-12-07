# Matcha 0.1.8

- 启动方式统一为「L4N 平台 / Steam 平台」，使用「Mod 方案」文案；启动按钮下显示当前方案名，默认显示「默认方案」。
- Steam 平台跳过 L4N 和依赖它的 DLL，保留所选 Mod 方案、现有 CFG 与渲染设置；加载开关显示关闭并禁用，切回 L4N 平台后恢复原偏好。修复开关状态和下次加载数量不同步。
- 恢复欢迎页与「开始设置」、游戏环境检测、配色及壁纸选择、设置摘要，支持跳过和重新打开。
- 检查更新失败时显示简洁的 GitHub 与 HTTP 状态提示，不再展示请求 URL 和原始异常。

下载 `Matcha_0.1.8_x64-setup.exe`，运行安装程序后启动 Matcha；安装时自动检查并安装 WebView2 Runtime。

[使用手册](https://github.com/seokua/Matcha-Launcher/blob/v0.1.8/docs/platform/MATCHA_DESKTOP.md)
