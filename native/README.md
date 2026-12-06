# Matcha 原生资源

桌面业务由 `src-tauri/src/core/` 中的 Rust Service 执行。本目录提供游戏内 x86 DLL、音频辅助程序和发布核验工具。当前游戏入口是 L4N 的 `MatchaRuntime.dll`，由它启动 `l4p_runtime.dll`；DXVK 由游戏自身管理。

## 构建

开发工具使用 Bun、Rust、CMake、Ninja 和 x86 C++ 工具链。在仓库根目录执行：

```powershell
bun scripts/native/build.mjs --desktop
```

构建目标为 `flare_audio`、`matcha_l4n_bridge`、`l4p_runtime`、`beacon_verify`、`flare_game_ui` 和 `ragdoll_supply_radar`。L4N SDK 位于 `vendor/l4n/2.58.0/bin/neko/plugins`。可以使用 `MATCHA_CXX` 和 `MATCHA_NINJA` 指定工具路径。音频单独构建使用 `bun run audio:build`。

资源输出到 `native/build-x86/dist/`，Tauri 配置明确列出随包文件。工具链、构建目录和第三方分发缓存不纳入版本控制。构建仅写工作区；游戏部署使用 Rust 的安装预览与文件事务。

## 游戏内加载

Rust 部署 `bin/neko/plugins/MatchaRuntime.dll` 和 `bin/l4p/`。L4N 初始化桥接插件后，Runtime 按 `enabled.txt` 的精确 ID 和依赖次序加载 SDK 模组。首次导入默认停用，dependency-only 组件随所需功能加载。

Runtime 在映射 DLL 前验证清单、发布材料、签名、文件摘要和信任策略；随后检查插件 ABI、ID、版本和初始化结果。没有签名的本地开发包显示未核验。`beacon_verify.exe` 和 Runtime 共用发布核验实现。开发通道策略见 [发布核验](../docs/platform/RELEASE_VERIFICATION.md)。

`flare.game-ui` 提供游戏内设置菜单，`ragdoll.supply-radar` 使用该菜单。其他 `plugins/` 中的独立源码与夹具供 SDK 开发使用，实际随包范围由 Tauri 资源清单决定。

## ABI 与控制接口

接口声明位于 `include/`；清单、参数、线程约定和 Source 服务接口见 [DLL 模组开发规范](../docs/platform/DLL_SPEC.md)。

控制管道为 `\\.\pipe\l4p.<pid>`，只授予当前用户并拒绝远程连接。协议为 UTF-8 JSONL，请求上限 64 KiB，回复上限 256 KiB。状态请求读取实际初始化结果；动作必须在清单中声明，Rust 校验参数和所选游戏的进程身份。写动作需要桌面确认。

```json
{"id":"status-1","type":"status"}
{"id":"hello-1","type":"invoke","pluginId":"demo.hello","actionId":"hello","params":{"name":"survivor"}}
```

回复为 `{id,ok:true,result}` 或 `{id,ok:false,error:{code,message}}`。游戏日志写入 `bin/l4p/logs/runtime-<pid>.jsonl`。

## 离线夹具

`native/tests/` 使用自行编译的 fake DXVK、Source、Steam 等模块验证 ABI 和游戏接口。图形 shim 与假引擎仅作为离线宿主，不由桌面安装或分发。测试不启动真实游戏。

```powershell
cmake --build native/build-x86 --target dxvk_d3d9 l4p_runtime demo_hello fake_dxvk bad_abi l4p_smoke
ctest --test-dir native/build-x86 -R '^l4p_offline_chain$' --output-on-failure
```

Source 和独立插件有各自的构建目标与夹具。真实 GPU、游戏窗口输入、HUD 和对局效果需要玩家在对应游戏版本手动验证。

## 依赖来源

- nlohmann/json 3.12.0：MIT，源码和许可证在 `vendor/nlohmann`。
- dr_wav：音频解码工具，来源说明在 `vendor/dr_wav/SOURCE.txt`。
- 移植模组保留其对应源码、许可证和 `SOURCE.md`，打包时随 DLL 交付。
- Steam 好友 API 的分发资源与来源说明在仓库 `assets/runtime/steam/`。

桌面打包和资源核对见 [打包流程](../docs/platform/PACKAGING.md)。
