# Matcha 0.1.10

- 兼容 L4D2Fix DXVK + L4N 一键部署包：默认入口没有 `d3d9.dll`、`bin/dxvk_d3d9.dll` 是新版 32 位 DXVK 时，自动使用 `-vulkan`，无需手动修改文件或填写启动项。
- 修正已安装新版 DXVK 仍显示“未安装”的问题；运行环境、主页、启动参数预览与实际启动使用同一入口选择规则，连接服务器时也生效。
- 保留现有默认渲染入口和自定义启动项，游戏自带旧版 DXVK 不自动启用；不改写一键部署文件或 Steam 保存的启动项。

运行 `Matcha_0.1.10_x64-setup.exe` 安装后启动 Matcha；安装时自动检查并安装 WebView2 Runtime。

[使用手册](https://github.com/seokua/Matcha-Launcher/blob/v0.1.10/docs/platform/MATCHA_DESKTOP.md)
