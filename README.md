<p align="center"><img src="docs/showcase/matcha.svg" width="100%" alt="Matcha · 求生之路 2 启动器"></p>

Matcha 使用 Tauri 2、Svelte 5、TypeScript 和 Rust 管理 Left 4 Dead 2。当前独立版本为 **0.1.15**，沿用 Matcha 界面风格。桌面业务已迁移到 Rust；开发和构建使用 Bun，应用不需要 Node。模型和助手已移除。

## 使用

- 本地 VPK 和素材文件夹、独立 Mod 库、方案、收藏合集、冲突检查、打包与解包、音频预览和回收站；资源管理器定位支持中文、空格和逗号路径。
- 工坊与 GameMaps 检索、共享限速和持久下载队列；工坊支持主／备用线路、CDN IP 优选与独立 DNS。WebView2 浏览器下载的 ZIP 可选取 VPK 导入。
- B站搜索、详情、置顶评论及作者来源；Steam 本机账号与好友、服务器收藏和 A2S 查询。
- 游戏启动、停止、启动参数与 CFG、快速实测；L4N 整包、子插件和 Matcha SDK 包的检查、导入、更新、回滚与卸载。
- DLL 危险筛查、来源与补充资料；缓存清理和存储搬家。

工坊链接先显示可下载条目，封面随后加载。取消立即更新状态，重试回到队尾；工坊传输断流后自动重连并尝试按字节位置继续，最多重连两次。手动暂停、取消后的重试仍从头下载。

发现页“粘贴链接”读取剪贴板并自动展开已声明依赖，选中所需文件下载。下载的 VPK 直接进入 addons，与手动拷贝的文件统一管理。Mod 页右键支持重命名实际文件、使用 Mod 标题命名，多选支持一键命名；分卷、封面、分类、收藏、方案和下载记录同步更新。同名文件自动编号，手动命名拒绝覆盖。收藏只引用原文件，不复制或自动打包；原文件缺失时保留收藏记录并提示。

游戏运行时，首页收藏、服务器列表与好友加入通过 Steam 提交连接请求，沿用当前游戏配置；各入口保留复制命令。游戏未运行时按所选方案启动并连接。

「Steam 平台」通过 `-hide_neko` 跳过 L4N 和依赖它的 DLL，使用现有方案下拉框选择 Mod 方案；保留渲染文件、现有 CFG 及已选 `-vulkan` 路径，无需卸载支持此开关的 L4N。

「Steam 平台」模式中，L4N 加载开关显示关闭并禁用，切回「L4N 平台」恢复原偏好；整包入口的磁盘启用状态保持。

两种启动方式的启动按钮均显示当前 Mod 方案名：默认显示「默认方案」，选择自定义方案后显示其名称；缺失 Mod 时显示方案名和缺失数量。

首次引导包含欢迎与「开始设置」、游戏和运行环境检测、配色与壁纸选择、设置摘要；可跳过或在「设置 → 关于 → 欢迎引导」重新打开。检查更新失败时显示 GitHub 与 HTTP 状态码（如 `HTTP403`），不展示原始异常和请求 URL。

VPK 资源路径优先按 UTF-8 读取，兼容旧 GBK/GB18030 和俄文 Windows-1251 路径，详情显示实际使用的旧编码，可正常选入方案。原始路径字节保留，非法路径和损坏数据仍按原校验规则处理。

[使用手册](docs/platform/MATCHA_DESKTOP.md) · [Mod](docs/platform/MODS.md) · [服务器](docs/platform/SERVERS.md)

![Mod 页面](docs/showcase/mod-library.png)

## 开发

源码目录分工：`src/` 为界面，`src-tauri/` 为 Rust 原生层，`native/` 为游戏内 SDK 与 C++ 辅助程序。应用资源集中在 [assets](assets/README.md)，构建入口在 `scripts/`；复用工具、原生构建与 SDK 发布脚本分别放在 `scripts/lib/`、`scripts/native/`、`scripts/release/`。桌面与原生夹具在 `tests/desktop/`、`tests/native/`，手册和展示图片放在 `docs/`。

需要 Windows x64、WebView2、Bun 1.3+、Rust stable 和 Visual Studio C++ 构建工具。所有 Rust 代码位于现有 `src-tauri` crate，构建产物和 Cargo.lock 也在该目录内；不创建仓库外的 crates。

```powershell
bun install --frozen-lockfile
bun run desktop
```

`bun run dev` 仅预览界面；真实文件、下载、服务器和浏览器操作通过桌面版的 Rust IPC 执行。正式版与开发版使用独立应用标识和数据目录，没有旧应用数据兼容或迁移层。

```powershell
bun run check
bun run build
bun run rust:check
bun run rust:test
bun run desktop:smoke
```

Rust 检查包含格式、全目标 Clippy 和测试。桌面冒烟测试使用隔离的游戏夹具与数据目录，不启动真实游戏。性能与资源验证使用 `bun run desktop:smoke -- --performance`。

内存回归使用 `bun run desktop:smoke -- --memory`，需要本机 Steam 已打开并登录。在隔离目录中检查重复及并发好友读取的内存与句柄增长，报告写入 `.tools/memory.json`。

引导回归使用 `bun run desktop:smoke -- --welcome`，验证翻页、回退、配色保留、摘要、跳过和重新打开，以及更新失败提示、L4N 开关与下次加载数量。测试服务器关闭自动依赖发现，避免热重载打断检查。

资源管理器定位验证使用 `bun run desktop:smoke -- --reveal`，打开临时目录并检查选中文件，结束后关闭测试窗口。

运行中服务器连接验证使用 `bun run desktop:smoke -- --server-connect`，记录三个入口的连接请求和复制备用，检查游戏状态保持；使用测试接口，实际游戏连接由用户实测。

窗口恢复验证使用 `bun run desktop:smoke -- --game-window`，检查游戏退出后的恢复、焦点与最大化状态，以及收起到托盘和重复关闭；使用模拟游戏状态，不启动真实游戏。

`bun run desktop:smoke -- --workshop-download` 验证真实 Steam 好友读取、粘贴链接及取消和重试响应。使用隔离目录和每秒 1 MiB 限速，每轮接收约 1 MiB 后取消。

联网工坊验证使用 `bun run desktop:smoke -- --workshop-network`，检查两条数据线路、图片、CDN 优选及设置界面；不会下载或安装真实 Mod。加速方案参考 [LytVPK](https://github.com/LaoYutang/lytvpk)，在现有 Rust crate 内实现。

正式包为 `Matcha_<版本>_x64-setup.exe`，只提供桌面程序。应用标识为 `com.seokua.matcha`。

GitHub Actions 在推送版本标签或手动触发后构建 EXE 安装包；`v<版本>` 标签同时发布到 [Releases](https://github.com/seokua/Matcha-Launcher/releases)，见 [Build](.github/workflows/build.yml)。普通提交不重复构建。

原生分发构建需要 CMake、Ninja、x86 LLVM-MinGW 和 L4N SDK 头文件；它们放在本仓库的 `.tools` / `vendor` 中，构建产物不提交。见 [打包](docs/platform/PACKAGING.md)、[代码入口](docs/frontend-architecture.md) 和 [DLL 开发](docs/platform/DEVELOPER_GUIDE.md)。

[反馈](https://github.com/seokua/Matcha-Launcher/issues) · [第三方许可](docs/licenses/) · [Steamworks 来源](assets/runtime/steam/SOURCE.md) · [提示音来源](assets/web/sfx/SOURCES.md) · [DSH Browser 来源](src/lib/browser/dsh/SOURCE.md)
