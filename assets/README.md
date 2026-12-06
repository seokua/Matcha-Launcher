# 应用资源

| 目录 | 内容 | 使用方式 |
|---|---|---|
| `brand/` | 唯一的 Matcha PNG、Windows ICO | PNG 由 Vite 编译，网页和桌面界面共用；ICO 由 Tauri 嵌入程序 |
| `web/fonts/` | 默认字体 WOFF2 与 OFL | 完整字库，Vite 静态目录，浏览器地址 `/fonts/` |
| `web/sfx/` | 界面采样与来源记录 | 浏览器地址 `/sfx/`，清单位于 `src/lib/sound/manifest.ts` |
| `web/wallpapers/` | 壁纸和缩略图 | 浏览器地址 `/wallpapers/`，主题预设使用同一组资源 |
| `runtime/music/` | 16 分钟 Opus 主页音乐 | 桌面作为独立资源读取，网页构建按需复制 |
| `runtime/steam/` | Steam API 与来源记录 | Rust 好友接口加载 |
| `runtime/quick-test/` | 快速测试脚本 | Rust 复制到隔离的测试游戏环境 |

Vite 的 `publicDir` 只指向 `assets/web`，不会把原生 DLL 和主页音乐嵌进前端产物。品牌 PNG 通过模块导入，构建时生成带摘要的唯一文件；组件使用 `src/lib/resources.ts`，不另存图标副本。

Tauri 的资源清单在 `src-tauri/tauri.conf.json`，源路径和随包目标都沿用 `assets/runtime/`。开发版与正式版 使用同一布局。主页音乐在普通网页构建中复制到相同地址，桌面构建从包外资源读取。

游戏内独立插件的封面、素材、源码与许可仍保留在 `native/plugins/<id>/`，因为它们属于可独立分发的插件包。文档截图保留在 `docs/showcase/`，不随应用界面发布。

更新资源后运行 `bun run check`、`bun run build`；修改原生资源路径时加跑 `bun run rust:test` 和 `bun run desktop:smoke`。便携资源及手册链接使用 `bun scripts/package-desktop.mjs --check` 检查。
