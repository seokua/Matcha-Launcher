# Matcha 0.1.10

独立的 Windows x64 桌面应用，使用 Tauri 2 与 Rust。安装程序内的页面、业务与必要资源已内置，不需要 Node、Bun 或其他脚本运行时；安装时自动检查并安装 Microsoft Edge WebView2 Runtime。

## 开始

运行 `Matcha_<版本>_x64-setup.exe` 完成安装后启动 Matcha，在设置中选择 L4D2 安装目录。游戏退出后导入 VPK 或素材文件夹，选入方案，再从主页选择启动方式。

首次打开先显示欢迎页，点「开始设置」后依次检测游戏和运行环境、选择配色及壁纸，最后核对设置摘要。引导可跳过；在「设置 → 关于 → 欢迎引导」点「再看一遍」可重新打开。

「L4N 平台」应用 Mod 方案与 CFG，使用已启用的 L4N；「Steam 平台」通过 `-hide_neko` 跳过 L4N 和依赖它的 DLL，应用所选 Mod 方案，保留现有 CFG 与渲染文件。启动、强制停止和 DLL 文件变更均由操作确认触发。

## 管理

- [Mod 库、收藏和下载](MODS.md)
- [服务器与 Steam 好友](SERVERS.md)
- [游戏设置与 CFG](GAME_SETTINGS.md)
- [L4N 与 DLL](NATIVE_LIBRARIES.md)
- [SDK 开发规范](DLL_SPEC.md)

内置浏览器使用隔离的 WebView2 profile。网页 ZIP 导入会登记所选 VPK；完整导入后按存储偏好清理归档。存储搬家会暂时关闭网页，保留 Cookie，完成后按新位置打开。

完整状态在操作后、手动刷新和重新激活窗口时更新；后台轻量检测游戏启动与退出，不重复扫描全部 Mod。页面按需加载，完整字体与 16 分钟音乐均随包提供。

## 社区加速

在设置的「下载与发现 → 社区加速」中开启工坊加速，选择主线路或备用线路。CDN IP 可自动测速优选，也可从候选列表选择或填写自建 IP；DNS 提供腾讯、阿里、系统及自定义选项。修改后保存，后续工坊请求立即生效。

列表与详情使用所选 API 线路，图片、Mod 和工坊来源附件使用优选 IP；「最近更新」保留 Steam 官方排序。线路失败时可手动切换，IP 列表不可用时使用内置候选；不修改系统 DNS、hosts 或证书。内置浏览器的 Steam 页面使用浏览器自身网络。

正式数据目录：`%LOCALAPPDATA%\com.seokua.matcha`。开发版为 `com.seokua.matcha.dev`。新应用不读取旧版数据。模型和助手已移除。

源码启动和构建见 [PACKAGING.md](PACKAGING.md)。
