# Matcha 0.1.4

- 工坊链接读取不再等待封面和 CDN 测速，可下载条目先显示，封面随后加载。
- 取消立即更新状态，重试立即回到队尾；减少任务控制时的重复存盘和完整扫描。
- 工坊连续 15 秒无数据后自动重连，校验字节范围后继续传输，最多重连两次；连接和校验阶段不计入传输停滞。
- 修复「好友在玩」选中不存在的 Steam 路径，并对齐内置 Steamworks SDK 的接口版本。

下载 `Matcha_0.1.4_x64-setup.exe`，运行安装程序后启动 Matcha；安装时自动检查并安装 WebView2 Runtime。

[使用手册](https://github.com/seokua/Matcha-Launcher/blob/v0.1.4/docs/platform/MATCHA_DESKTOP.md)
