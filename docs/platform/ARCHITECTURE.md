# 架构

Svelte 5 / TypeScript → Tauri 2 IPC → Rust Service → 原生文件、网络和 WebView2。桌面直接调用同一 crate 内的业务模块，没有 Node 服务或 HTTP 本机桥接。

Service 管理设置、命令和退出；Tasks 管理持久任务、并发与带宽；文件事务保存原件、摘要和恢复日志。L4N C++ 接口与 Matcha DLL C ABI 保留实际游戏宿主所需的二进制边界。

[桌面手册](MATCHA_DESKTOP.md) · [DLL 规范](DLL_SPEC.md) · [打包](PACKAGING.md)
