# Wang 本机自检与剩余缺口

当前阶段先完成 Windows x64 的语言与实际消费路径。开发查看[受影响验证](developer-gates.md)，稳定批次查看[同一 SHA 的本机门禁](local-ci.md)。以下是已存在的收据索引，不是本页重跑的结果，也不代替 [PLAN](../PLAN.md) 的验收证据。

## 2026-12-14：有独立收据的 Windows 范围

| 检查 | 已记录的实测 | 尚不能签收 |
|---|---|---|
| Wang 语言与原生输出 | [ff1e5d4](validation/local-ci-ff1e5d4.md) 的 Windows VM 和 Cranelift 各通过 56,311 项，4 个预期 VM 跳过、0 失败、0 原生不支持。独立 PE 与显式 hosted、结构化任务、零拷贝窗口均有专项证据。 | 不是之后 SHA 或未覆盖语言特性的结果。通用泛型、完整类型化 IR/异常清理和整体内存模型仍按 [基础契约](foundation.md) 验收。 |
| 热换与嵌入 | 同一收据记录真实 .NET DLL 热重载和跨进程 C 记录；[热更新](hot-reload.md)与[嵌入 ABI](embedding.md)单列成功、失败回滚及状态边界。 | 不是任意原生函数替换、全部类型跨 ABI 或每个真实消费者的换代结果。 |
| Windows 子进程与 GUI | [子进程收据](../openspec/changes/verify-win64-child-console/verification.md)测到 VM 与新 PE 启动的控制台子程序均无可见窗口，并保留输出、参数和退出码；[原生 GUI 构建](aot.md#windows-x64-桌面可执行文件)可直接生成相应子系统的 PE。 | 不是桌面闪窗或实际 GUI 启动的观测；有隐藏的控制台关联不等于有可见窗。 |
| BlackEngine 真实输入 | [Windows Embed 证据](blackengine-windows-embed.md)覆盖锁定的 Demo3D 真实资源和原 WGL/D3D12 回读，以及锁定 Demo2D 的动态精灵批次。这是原生宿主中的 Wang VM。 | 正式消费者仍需分别验收窗口、设备、BES1 兼容、热换、安装及更新；不能当作游戏 AOT 结果。 |
| Hub 与 Editor | 以 Wang `4b341e1` 和各自锁定输入验证 [Hub 原生无窗口项目视图](validation/windows-x64-hub-views-4b341e1.md)、[Editor 42 条双后端无窗口用例及 GUI PE 头](validation/windows-x64-editor-headless-4b341e1.md)。 | 未启动正式 GUI，不代表完整 Editor、真实工程交接或安装。 |
| Wang CLI MSI | [4b341e1 x64 收据](validation/windows-x64-compiler-msi-4b341e1.md)用隔离 WiX 5.0.2 实际建包并只读解包，在受限 PATH 下实跑 VM 和默认 Cranelift hello。 | 不是安装、升级、卸载、签名、发布或 ARM64 实机。旧 WiX 7 参数错误只是当时另一次尝试，不能覆盖此范围内的后续实测。 |

完整差距见 [Windows-first 集成验收](windows-readiness.md)。阶段完成前不启动新的 Kiri、macOS、移动端或 Wasm 门禁。[既有 Kiri 静态 musl 实测](validation/local-ci-ff1e5d4.md)只对原提交和 Linux x86_64 成立。发布目标、签名、安装生命周期及业务消费者的发布另行验收；按长期授权，门禁通过后可自动 commit/push、打标签与发布；本地结果仅证明门禁证据。

## 2026-12-07：历史深度自检摘要

当时记录了 Windows 诊断路径与 UNC 展示、混合数值数组推断、位置注解读取、分析堆采样、UUID 的独立 Wasm 运行时、Docker 多架构模板和打包模式明确拒绝等修复。历史记录另有 59 项 Rust workspace 测试、20 个示例检查、hello/tour/async 的 Node 冒烟、一次性归档与 watch 热换、库/工具探针及站点状态。它们只描述当时的工具和样本；不表示当前所有后端、任何在线服务或已安装包的状态。

早期有些打包、网络和库结果来自已退役的源码导出流程，旧命令、错误和完整探针保留在本文件的 Git 历史。不要把旧结果标为当前 Cranelift 能力。现在 [原生构建](aot.md)默认严格 Cranelift，只有显式选择才使用 VM 自包含包（内嵌完整 `WANGWBC1`）；`.wanglib` 是 WBC 容器，由 WBC 运行时/宿主/Embed 装载，旧 `WANGLIB\x01/\x02` 源码归档与 `--format` 已移除。

## 复查入口

- [编译链](compilation-chain.md)和[语义对照](parity.md)：核验当前 CLI 路径、输出、诊断及产物身份。
- [库](libraries.md)、[可观测性](observability.md)、[编辑器插件](editor-plugins.md)、[移动宿主](mobile-hot-update.md)：各自核对所支持的宿主、证据与未验证项，不继承历史快照的状态。
