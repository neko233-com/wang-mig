# WangLib Hybrid AOT：打包产物 = 原生 AOT + 完整字节码 WangLib

> **最终版热更方案**：AOT 原生 + 内嵌 WangVM 解释执行 `wanglib/2` 就是最终版热更，Hybrid AOT/WangLib 是唯一正式热更路径（原生优先、高性能设计）；`/2` 仅是二进制容器线格式版本号（magic `WANGLIB\x02`，与旧 `WANGLIB\x01` 源码归档区分），不是“第二代方案”。对外统一表述为「Hybrid AOT/WangLib（最终版热更，容器格式 v2）」，不存在「第二代/二代热更」。
>
> 目标形态对齐 HybridCLR 的「AOT + 解释执行热更程序集」，但去掉了它的补丁式设计：Wang 只有一个 checked typed IR 真源，字节码与 native 是同一份 IR 的两个后端，元数据、ABI、栈图、泛型实例化从第一天就双后端共享。

## 目标

- 打包后的 player：引擎与核心运行时为 Cranelift AOT native；玩法以 `wanglib` 随包分发或经签名热更，由内嵌 WangVM 执行。
- 性能对标 HybridCLR：寄存器字节码、类型特化指令、超指令融合、内联缓存、跨 AOT 调用零封送、可选 tier-JIT；热点可回到 native 速度。
- 避开 HybridCLR 的结构性问题：AOT 泛型元数据缺失、反射元数据被裁、解释帧与 AOT 帧 GC/异常不互通、跨边界封送与装箱。
- 不承诺任意引擎 native 方法可热更；热更边界 = WangLib 公共 API。

## 现状差距（证据）

- `wang build-bin --backend native` 走 Cranelift，产物 `target=bin-aot`；`wang build-lib` 产物是**源码 + 元数据**归档（`wanglib/1`），加载时编译，不是字节码。
- 解释器主体是结构化执行器；`scalar-register-vm.md` 的受检标量寄存器 VM 只覆盖同步标量自由函数，对象、集合、循环外多数语言特性仍回退结构化执行。
- 热重载/热更规则、`hot var` 迁移、发布序号与回滚约束见 `docs/hot-reload.md`；移动侧目标标签见 `docs/mobile-hot-update.md`。

## 设计要点

见 `design.md`。核心决策：

1. **单一真源 = Checked Typed HIR**：`HIR → WBC 字节码 → VM` 与 `HIR → Cranelift CLIF → native` 两个 lowering，共享同一份类型布局、异常表、栈图生成。
2. **镜像不裁剪**：`wangmeta` 完整保留类型/泛型定义/接口表，与 native 同包；泛型按 `TypeInstKey` 按需实例化，AOT 与 VM 共用同一布局算法与全局类型表。
3. **WyABI v1**：一套调用约定；AOT↔VM 直接互调，标量寄存器直传、值类型按 canonical layout 展开，不装箱不封送。
4. **栈图与 GC 从第一天统一**：每个 AOT 方法与字节码方法都带 safepoint StackMap；写屏障、根扫描、安全点是 VM 与 AOT 共用的 runtime 接口。
5. **完整语言的寄存器字节码**：覆盖对象、接口、泛型、闭包、match、异常、Task；加载时一次验证，执行期不做类型检查。
6. **热更在安全点提交**：方法表按代际解析，旧帧带 generation 跑完，IC/vtable 随代际刷新。
7. **iOS 无 JIT 权限**：热点靠随包预 AOT 的 WangLib 核心 + 解释其余，tier-JIT 仅限允许执行页申请的平台。

## 分期

| 阶段 | 内容 | 不可逆决策 |
|---|---|---|
| P0 | WyABI v1、TypeHandle/MethodTable、wangmeta、StackMap/GC 接口、wanglib/2 格式 | 全部在此定死 |
| P1 | 完整语言字节码 + 验证器 + 解释器，消灭对结构化执行器的回退 | — |
| P2 | AOT 侧 trampoline/方法槽、AOT↔VM 互调、泛型按需实例化 | — |
| P3 | 内联缓存、超指令、tier-JIT | — |
| P4 | BlackEngine 打包产物内嵌 VM、签名热更、本地 Play 候选 DLL 路径收口到统一安全点切换 | — |
| P5 | 基准与 CI 门禁（AOT / VM / 结构化执行器三口径） | — |

## Impact

`crates/wang-core`（HIR、字节码、验证器、VM、StackMap）、`crates/wang-aot`（WyABI、方法槽、元数据发射）、`crates/wang-cli`（`build-lib` 产物升级、打包清单）、`crates/wang-embed`/`wang-host`（宿主装载与热更）、BlackEngine player 打包脚本。

## 需要接受的成本（不合理处先说）

- wanglib 不能再停留于「源码 + 元数据」：加载时重新检查编译启动慢、且与 AOT 语义漂移风险大；必须以二进制字节码为发行形态，源码仅作诊断保留。
- 精确 GC 栈图是最大工程量：Cranelift 后端必须发射 safepoint 栈图，否则只能退化为全句柄或保守扫描，高性能与精确 GC 二选一。
- 热更只覆盖 WangLib 公共 API 边界内的符号；要热更的引擎逻辑必须放进 WangLib 或显式导出。