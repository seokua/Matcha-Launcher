# DLL 开发

使用当前 [SDK 规范](DLL_SPEC.md) 编写 manifest 与 C ABI v1 入口。构建后从桌面「添加」检查 DLL / ZIP / 文件夹；SDK 包和 x86 L4N 子插件均走 Rust 检查、预览和导入。作者文件保留，默认停用，启用后下次完整启动生效。

构建环境和资源布局见 [PACKAGING.md](PACKAGING.md)。原生 SDK、运行时和示例源码位于仓库 native/，桌面服务执行验证和文件事务。

构建完成后从桌面导入并检查 SDK 包。签名与核验流程见 [发布核验](RELEASE_VERIFICATION.md)。
