# 正式包

GitHub Actions 的 [Build](https://github.com/seokua/Matcha-Launcher/actions/workflows/build.yml) 在 `v<版本>` 标签和手动触发时构建 Windows x64 NSIS 安装包。版本标签将 EXE 安装包发布到 [Releases](https://github.com/seokua/Matcha-Launcher/releases)，手动构建仅上传 Actions 产物。标签必须与 package.json 版本一致；普通 main 提交不重复构建。

正式流程只准备工具、编译打包并上传 `Matcha_<版本>_x64-setup.exe`，版本标签额外执行发布。发布先上传到草稿，文件齐全后公开；已公开的版本不会覆盖。lint、测试和桌面验证在开发时按需执行，不占用正式构建时间；Rust 缓存会在构建失败时保留。

工具链和 L4N SDK 下载后核对固定 SHA-256；Bun 使用锁文件安装，Rust 依赖使用 Cargo.lock。包只包含桌面程序、必要资源与手册，没有应用 CLI 或脚本运行时。

本机构建需要 Windows x64、WebView2、Bun 1.3+、Rust stable、Visual Studio C++、CMake、Ninja 和 x86 LLVM-MinGW。工具链放在 `.tools/llvm-mingw-*/`，L4N SDK 在 `vendor/l4n/2.58.0/bin/neko/plugins/l4n_plugin.h`。

```powershell
bun install --frozen-lockfile
bun run desktop:package
```

正式产物仅为 `release/Matcha_<版本>_x64-setup.exe`。使用中文 NSIS 向导安装到当前用户目录，程序、原生组件、手册与许可均封装在单个 EXE 中。内置 WebView2 引导程序在运行时缺失时自动处理安装。资源预检使用 `bun scripts/prepare-desktop.mjs --check`。
