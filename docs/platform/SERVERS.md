# 添加与探测 L4D2 服务器

第一次添加时，直接在“服务器”页上方粘贴 `connect dxnya.nekoidc.top:20080` 或 `域名:端口`。已有服务器时，先点右上角“添加服务器”展开表单，再点“添加”。省略端口时使用 27015。点击星标保存收藏，首页展示收藏服务器。

页面支持名称/地图/地址搜索、模式筛选、隐藏满员、单项或全部刷新。进入页面时查询一次，可勾选每 30 秒刷新；离开页面后停止该轮询。首页每 30 秒查询收藏项。卡片顶部的地图横幅显示地图和已知战役的章节，下方显示玩家座位格、延迟和连接操作。超时与失败显示原因，人数和延迟显示 `—`。人数与上限使用服务器 A2S 报告值，Bot 单独标注，延迟为 UDP 查询往返时间。

点卡片里的玩家预览，可展开 A2S_PLAYER 返回的完整名单和连接时长，含协议返回的 Bot。空名称显示“正在连接…”。服务器关闭名单或名单超时时，卡片照常显示人数、地图和延迟。

左栏支持自建合集、拖动排序和未分组顺序，数据由 Rust 保存在 `servers.json`。首次接入会自动提交本机待保存布局，收到保存回执后清理本机副本。换电脑时将入口数据目录中的 `servers.json` 一并复制过去。

## 好友在玩

Steam 登录后，点窗口右上角的好友图标。名单里每位好友占一行，昵称下方显示服务器或游戏状态。点有箭头的好友可展开地图、人数和延迟。游戏运行时点「加入」通过 Steam 提交连接请求，复制按钮可用于控制台备用；游戏未运行时沿用当前启动方式并先确认。点星标才保存服务器。在大厅或主菜单的好友仍可显示，取决于 Steam 对当前账号可见的状态。

主窗口就绪时读取好友人数，窗口可见时每 30 秒刷新；点开「好友在玩」才查询服务器详情。好友昵称、游戏状态和大厅资料仅在内存中使用。

好友读取会跳过不存在或不完整的 Steam 候选目录，使用实际客户端及与随包 Steamworks SDK 对齐的接口。未找到客户端时提示打开并登录 Steam 后刷新。

## 服务器整理

在页面创建合集、编辑备注和连接端口、移动服务器或删除条目。布局草稿有冲突时可重试或采用已保存布局。

## 查询与连接端口

地址栏填写 A2S 查询地址。通常与游戏连接端口相同；不同的服务器可在“更多选项”填写连接端口。默认优先采用 A2S_INFO 的 EDF 游戏端口，再使用查询端口。服务器名称可用本地备注替代。

“启动连接”会先确认用户意图，再查询服务器，并按页面选择的启动方式运行游戏。**L4N 平台启动**沿用当前配置和 Mod 方案，默认参数为 `-steam -novid +connect 域名:端口`；自定义启动项加在 `+connect` 前。**Steam 平台**使用 `-steam -novid -hide_neko +connect 域名:端口`，应用所选 Mod 方案，保留现有 CFG 和已选 `-vulkan` 路径。实际参数显示在确认框中。密码由游戏内提示处理。收到启动回执后显示“等待游戏响应”；实际进入服务器的结果由游戏窗口呈现。

游戏运行时，首页收藏、服务器卡片及好友「加入」使用卡片的连接端口，通过 `steam://connect/地址:端口` 提交请求。当前游戏的 Mod、CFG、启动方式和计时保持，连接不触发完整扫描。提示「已发送连接请求」表示已交给 Steam，实际切服由 Steam 和游戏处理；提交失败时可复制命令到游戏控制台。

VAC 标记沿用服务器报告。游戏未运行时，自定义启动项带 `-insecure` 的 VAC 服务器提供“复制命令”；启动并连接前需移除此参数或选择「Steam 平台」。运行中由游戏当前参数处理 VAC 校验，各入口均保留复制备用。

## 数据与接口

- 前端的列表、收藏和布局草稿在 `src/lib/stores/servers.svelte.ts`。页面调用 Tauri IPC；服务器持久化与 A2S 查询位于 `src-tauri/src/core/servers.rs`。好友由 Rust 加载随包 Steam API，通过本机 Steam 客户端读取。
- 协议：Rust 实现的 Valve A2S；AppID 校验为 550，IPv4/DNS，challenge、Source 分包与 BZip2 由原生服务处理。模式取 `mp_gamemode` 或已知服务器标签，未知项保留“未知/自定义”。
- 查询超时：UDP 1.5 秒，总尝试 5 秒，单次尝试；最多 6 路并发，同一保存条目合并在途查询。常规列表仅查询已保存地址；好友名单查询 Steam 当前报告的公网服务器。
- `servers.json` 与 `settings.json` 分离，位于该入口的数据目录。桌面默认 `%LOCALAPPDATA%\com.seokua.matcha`。持久化地址、备注、连接端口、收藏和合集布局；探测缓存与玩家名单重启后重新获取。
- `list-servers` → `Server[]`
- `server-state` → `{ servers, serverLayout }`，轻量读取同一份服务器和布局。
- `add-server { address, label?, gamePort? }` → 完整列表
- `update-server { id, label, gamePort }` → 完整列表；保留 ID、收藏、合集位置与探测缓存，连接端口支持 `null` 恢复自动选择
- `save-server-layout { layout: { groups: { id, name, serverIds[] }[], loose: string[] }, expected? }` → `{ status: 'saved' }`；每个服务器 ID 最多出现一次。新页面用 `expected` 在实际写入时复核布局和成员，冲突返回 `server_layout_stale`。
- `remove-server { id }` / `favorite-server { id, favorite }` → 完整列表
- `query-servers { ids? }` → 查询完成后的完整列表；省略 ids 查询全部
- `connect-server { id, profileId, mode }` + 用户确认 → `requested`；当前页面使用 `modded` / `clean`。
- `connect-running-server { address }` + 用户确认标记 → `requested`；验证当前游戏进程及地址，仅提交 Steam 连接链接。
- `set-launch-mode { mode }` → 启动配置；`snapshot.launch` 返回当前模式及实际参数。确认框捕获并提交 mode，避免等待确认时选项变化导致启动路线改变。
- `snapshot.servers` 读取缓存，`snapshot.serverLayout` 返回持久化布局；`capabilities.servers = true`。列表或布局变更后发出 `servers_changed` 事件。移除服务器时同步清理布局引用。


接口与本地 UDP 夹具检查运行 `bun run rust:test` 和 `bun run desktop:smoke`。协议参考：[Valve Server Queries](https://developer.valvesoftware.com/wiki/Server_queries)。
