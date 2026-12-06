# Matcha 代码入口

桌面使用 Tauri 2；界面为 Svelte 5 / TypeScript。业务、任务协调和持久状态位于同一个 Rust crate，没有 JavaScript 服务、Node 子进程或旧版本回退。

```mermaid
flowchart LR
    UI[Svelte 界面] --> IPC[Tauri IPC]
    IPC --> Service[Rust Service]
    Service --> Core[VPK / Steam / CFG / A2S]
    Service --> Tasks[持久任务与共享限速]
    Service --> Tx[文件事务与恢复]
    Service --> Web[WebView2]
```

## 按功能找代码

| 功能 | Rust 入口 |
| --- | --- |
| 桌面 IPC、退出与窗口 | `src-tauri/src/main.rs`、`launcher.rs` |
| 设置、快照与命令协调 | `core/service/mod.rs` |
| VPK、独立库与方案 | `core/vpk.rs`、`mods.rs`、`profiles.rs`、`service/mods.rs` |
| 收藏与回收事务 | `core/favorites.rs`、`trash.rs`、`service/recycle.rs` |
| 工坊、B站与 GameMaps | `core/workshop.rs`、`bilibili/`、`service/gamemaps.rs` |
| 服务器与 Steam 好友 | `core/servers.rs`、`steam.rs`、`service/friends.rs` |
| 启动、配置与实测 | `core/game_settings.rs`、`game_import.rs`、`service/launch.rs`、`quick_test.rs` |
| DLL 与 L4N | `core/service/plugins.rs`、`libraries.rs`、`sources.rs`、`updates.rs` |
| 下载、搬家与缓存 | `core/tasks.rs`、`service/storage_management.rs` |
| 浏览器与原生下载 | `src-tauri/src/browser/`、`gamemaps/` |
| 文件事务 | `core/service/transactions.rs` |

前端入口为 `src/lib/api/bridge.ts`；桌面直接调用 Rust。浏览器开发入口只预览界面，不提供 HTTP 业务桥接。前端的启动参数预览和 CFG 编辑仅处理草稿，实际执行始终由 Rust 校验。

## 数据与并发

应用标识为 `com.seokua.matcha`；开发版使用独立标识。设置、任务和操作账本写在应用数据目录；缓存、网页下载与 WebView2 profile 可搬到独立存储位置。Bun.lock 和 Cargo.lock 纳入版本控制，运行数据、凭据与构建目录不提交。

同一数据目录只有一个 Service 持有文件锁。写入操作预检目录、文件身份和内容摘要，保存事务日志后再发布；取消和中断通过回滚或恢复日志处理。游戏进程按路径、PID 与创建时间识别。搬家期间阻止新传输并关闭外部 WebView，记录重定位后校验再清理原位置。

任务统一限制并发和带宽，取消等待清理结束；校验或提交阶段不再接受暂停。退出先取消并等待在途工作，再释放数据锁和 Tauri 应用。

## 验证

```powershell
bun run check
bun run build
bun run rust:check
bun run rust:test
bun run desktop:smoke
```

测试使用临时游戏和不可执行 PE 夹具。测试通过不代表已完成真实游戏效果验收；部署或启动真实游戏由用户操作。
