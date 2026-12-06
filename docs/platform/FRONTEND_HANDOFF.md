# Matcha 前端接入

界面使用 Svelte 5 与 TypeScript，桌面使用 Tauri 2。API 入口位于 `src/lib/api/`，共享状态位于 `src/lib/stores/`。保留 Matcha 现有视觉风格。

## 当前迁移状态

全部非模型业务使用 Rust 原生服务，包括任务、共享限速、GameMaps、DLL 维护、启动与存储。前端通过 Tauri IPC 调用 Service。

快照返回磁盘与进程观测。方案成员是保存的草稿；应用或启动时写入游戏的 addonlist。DLL 启用列表决定下次加载，运行状态由当前游戏进程报告。写操作成功后刷新快照。

## DLL 页面

`presentation.catalog` 定义大合集，`presentation.collections` 定义小合集；封面请求通过 `plugin-cover` 指定 `kind` 与小合集 ID。作者正文按声明展示，简单补充资料可手动编辑。

本地包和远端附件通过检查、预览与导入三个步骤接入，详见 [DLL 规范](DLL_SPEC.md)。界面不包含助手、模型配置或旧版服务降级逻辑。

## 开发检查

前端改动运行 `bun run check` 和 `bun run build`。原生接口运行 `bun run rust:check`、`bun run rust:test` 和 `bun run desktop:smoke`。真实桌面 IPC 可通过 `bun run desktop:smoke` 验证。

代码入口见 [frontend-architecture.md](../frontend-architecture.md)，使用方式见 [MATCHA_DESKTOP.md](MATCHA_DESKTOP.md)。
