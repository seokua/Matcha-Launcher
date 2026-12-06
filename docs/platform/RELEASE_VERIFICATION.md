# 发布核验

SDK 发布包使用 release.json、release.p7s 分离签名、manifest 与完整文件摘要。Rust 服务调用随包的原生核验器；游戏 DLL 宿主在 LoadLibrary 前使用同一核验实现。签名、文件摘要、版本绑定或依赖检查失败时拒绝导入或加载。

信任策略位于游戏 bin/l4p/release-trust.json，包含 schemaVersion:1、signers、revokedReleases 和 revokedSigners。签名者声明 certificateSha256、development 通道和 identity。策略在包外维护；证书指纹必须由维护者确认。

退出游戏后维护 `bin/l4p/release-trust.json`，先备份原策略，再核对签名者身份与证书指纹。桌面导入和游戏内加载会读取同一策略。

签名通过只表示发布者和内容完整性。静态危险筛查独立执行。公开源码只有在 reviewedReleases 中绑定相同摘要和 commit，且具有独立复现与维护者审核证据时，才显示「已核验」。

Windows Sandbox 构建脚本位于 scripts/release/sandbox-build.ps1，开发签名脚本为 scripts/release/dev-sign.ps1；准备比较过的发布包使用 Bun 执行 scripts/release/prepare.mjs。这些脚本不由桌面自动执行。

[SDK 规范](DLL_SPEC.md) · [开发流程](DEVELOPER_GUIDE.md)
