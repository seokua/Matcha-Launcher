# Matcha DLL 接入与 L4N 整包

## 已有 L4N 的游戏可以直接启动

初始化时，Matcha 读取游戏目录中的 L4N 平台 DLL 版本和 EXE 的入口。已有 L4N 可以直接从主页启动。识别到支持 `-hide_neko` 的入口时，「L4N 平台启动时加载」开关只更改 L4N 平台模式的启动参数，保留子插件选择、渲染文件和游戏 EXE。「Steam 平台」始终使用 `-hide_neko` 跳过 L4N 和依赖它的 DLL，不受已保存的 L4N 加载偏好影响；保留 Mod 方案、现有 CFG 与渲染文件。插件页把本机安装版本与可下载版本分别标注。

L4N 启动偏好保存后，开关状态、本地 DLL 的下次加载数量和子插件加载状态同步更新；子插件原有启停选择保留。

在「Steam 平台」模式下，加载开关显示关闭并禁用；切回「L4N 平台」后恢复已保存的偏好。「整包入口」开关表示磁盘文件的启用状态，不表示当前模式会加载 L4N。

DXVK 只读检测两个游戏实际使用的文件：根目录 `d3d9.dll`（默认）与 `bin/dxvk_d3d9.dll`（`-vulkan`）。检测验证 DLL 的 x86 架构和版本标识；历史备份不参与检测。Valve 随游戏提供的旧版（版本形如 `native-1.9.1a`）单独标注，不计为玩家安装，也不自动启用。主页显示本次启动选择的入口，实际运行情况以游戏日志为准。

兼容 [L4D2Fix DXVK + L4N 一键部署包](https://github.com/STC214/L4D2Fix_DXVK_L4N_)：该工具部署根目录 `dxgi.dll`、`dxvk_d3d9.dll` 和 `bin/dxvk_d3d9.dll`，并给 Steam 配置 `-vulkan`。默认入口没有 `d3d9.dll`、`bin/dxvk_d3d9.dll` 是新版 32 位 DXVK 时，Matcha 自动为本次启动添加 `-vulkan`，无需改文件或手动填写。已有默认渲染文件时沿用默认入口；用户显式填写的 `-vulkan` 保留。检测、主页、设置预览、启动确认及连接服务器使用同一规则，不修改 Steam 的启动项或一键部署清单。

需要 Matcha 自己的 DLL 时，在启用 L4N 后选择「部署 Matcha 加载器」：新增 `bin/neko/plugins/MatchaRuntime.dll`，通过 L4N SDK 回调启动 `bin/l4p` 中的运行时和已选模组。两个渲染 DLL 都保持原位。

需要安装 L4N 时，先确认来源和下载大小，再确认对游戏目录的文件变更。已有独立安装的 L4N 沿用原入口。

- **本地 DLL 接入**：标准 Matcha SDK ZIP 可直接校验导入。普通 DLL、非标准包或文件缺失时，显示暂存检查结果，请取得作者的完整发行包后重试；原始文件保留。导入后先保持停用，由玩家选择启用。普通 DLL 整体加载；SDK 模组可注册自己的游戏内控件与动作。
- **RagDoll 自制模组**：物资雷达继续使用 Matcha API。游戏里按 **Ctrl + F7 → 物资雷达** 调整，布局与 INI 数据沿用。
- **L4N**：在「L4N · 特殊整包」启用。Matcha 备份并切换官方 `left4dead2.exe`、`bin/left4neko.dll` 及 Neko 着色器入口；停用时还原这些入口，保留个人设置和素材。进入地图后用 `l4n_menu` 打开 L4N 菜单。

「L4N 平台启动」以 `-steam -novid` 为基础，并自动选择上述一键部署的 DXVK 入口。Steam 平台使用 `-steam -novid -hide_neko`，沿用同一渲染选择，启动前核对 Steam 登记目录和 L4N 入口是否支持跳过。自定义 `-vulkan` 可显式选择 Vulkan 入口。

### 原版 L4N 的加载方式

已静态核对上游 L4N 2.58.0：`left4dead2 no-insecure.bat` 执行 `start left4dead2.exe -steam -novid`。其 EXE 加载 `bin/left4neko.dll` 并调用 `LauncherMain`；加 `-hide_neko` 时转到原游戏 `launcher.dll`。SDK 示例把第三方插件放在 `bin/neko/plugins/`，导出 `GetL4NPluginInstance`，接收游戏及渲染初始化回调。原说明把 `-insecure` 留作玩家可选启动项，并提醒内存补丁及联机使用风险。

Matcha 保留这条 L4N 整包加载链；自己的 DLL 由 L4N 子插件接到 `bin/l4p` 的运行时。服务器连接使用游戏原有的连接流程。

### 外来 DLL 按宿主接入

- **Matcha SDK 模组**：由自有 Runtime 调用 `L4P_GetPluginApi`，按包声明管理依赖和游戏内设置。
- **L4N SDK 模组**：由 L4N 调用 `GetL4NPluginInstance` 并提供游戏、渲染和菜单回调，启用时保留在 `bin/neko/plugins/`。迁入 Matcha SDK 需作者适配。Matcha 后端已提供子插件扫描、默认停用导入、独立 DLL 开关及中断恢复；停用文件保存在游戏根目录 `.matcha-l4n-plugins/disabled/`，个人配置保持原位。
- **普通独立 DLL**：按 `loadKind: "library"` 整体加载。需满足 x86 位数、依赖和作者要求的初始化方式；专用宿主或代理 DLL 按具体加载契约适配。

闭源 DLL 在加载入口受管理时，同样可控制下次启动加载或跳过。内部功能拆分需要 DLL 提供接口。桌面开关在完整退出游戏后操作，下次启动生效；游戏会话内保留已加载模块。

后端的 `loadStatus` 区分下次启用、本次已装载、SDK 初始化完成与具体失败原因。新 Runtime 仅在状态查询时观察 L4N 模块；前端直接展示下次启用、本次装载和 SDK 初始化状态。

## 组件版本与来源

本次核对并下载：

- L4N **2.58.0**：[版本备份仓库的原始发行附件](https://github.com/STC214/l4n-releases/releases/tag/L4N_v2.58.0)。附件内 `readme_l4n.txt` 标为 `[2.58.0] 2026-11-09`，平台 DLL 的产品版本为 `2.58.0.0`；原说明与 SDK 头文件随 L4N 下载保留。下载源为第三方版本备份仓库，校验值与该附件公布的 SHA-256 一致。
- [作者工坊 3558049615](https://steamcommunity.com/sharedfiles/filedetails/?id=3558049615) 当前返回 **2.51.0**。更新脚本同时检查工坊与版本备份仓库，读取压缩包内部版本，再按版本号选择较新的候选；来源记录随包保存。早前仅查询工坊而漏掉新发行版的问题已修正。

更新工作区组件可运行：

```powershell
bun scripts/native/fetch.mjs
```

此命令只更新 `vendor` 中的 L4N 分发与来源目录，保留版本及校验记录。它不修改 Tauri 配置或游戏文件。来源暂时失败时会记录原因；在线候选低于当前已选版本时停止更新。

## 文件切换有预览与恢复

操作先展示文件清单；确认后写入独立事务记录，保存安装前字节，逐项切换。游戏运行中锁定这些操作。组件文件有外部修改时提示具体路径，原现场保留；中断后可用对应的「恢复操作」。配置文件 `left4dead2/neko/config.vdf` 和雷达数据目录各自保留。

随包资源为 Matcha 加载器、雷达、设置服务、音频与发布核验工具、Steam API 和 L4N 来源目录。L4N 原始分发按来源目录下载并校验，DXVK 由玩家自行安装，Matcha 只读检测。
