# WangLib Hybrid AOT 设计（最终版热更方案）

> **定位**：AOT 原生 + 内嵌 WangVM 解释执行 `wanglib/2` 就是最终版热更，Hybrid AOT/WangLib 是唯一正式热更路径，原生优先、按最高性能设计。对外统一表述为「Hybrid AOT/WangLib（最终版热更，容器格式 v2）」；`/2` 只是二进制容器线格式版本号（magic `WANGLIB\x02`，用于和旧 `WANGLIB\x01` pack 区分），不是“第二代方案”，不要使用「第二代/二代热更」表述。
> 状态口径：`[已落地]` 有源码与通过的测试；`[设计]` 是目标契约，尚未接入现有 CLI / AOT 管线。
> 已落地代码：`crates/wang-core/src/hybrid/`（`abi.rs` / `image.rs` / `stackmap.rs` / `bytecode.rs` / `container.rs` / `wire.rs` / `lower.rs` / `build.rs` / `vm.rs`）、`crates/wang-cli`（`wang build-lib --format 2`）、`crates/wang-aot`（`aot_entry.rs` / `aot_stackmap.rs` / `aot_hybrid.rs` 及发射流程接入）。

## 1. 目标与非目标

**目标**：打包产物 = Cranelift AOT native 引擎/运行时 + 内嵌 WangVM 执行 `wanglib/2`（完整类型镜像 + 寄存器字节码 + 栈图 + 可选源码）。热更以 `wanglib/2` 为单位按发布序号递增装载。性能来源：寄存器字节码、类型特化指令、超指令融合、内联缓存、AOT↔VM 零封送直调、可选 tier-JIT。

**非目标**：不承诺任意引擎 native 方法可热更；热更边界 = 镜像 `exports` 列出的 WangLib 公共 API。不兼容 `wanglib/1`：v1 继续走现有源码归档路径，v2 用独立魔数 `WANGLIB\x02`，装载前按魔数分流。

## 2. 架构总览

```
源码 --parse/check--> CheckedProject / checked typed HIR（唯一真源）
                       │                          │
                       ├─ lowering → WBC v1 字节码 → 验证器 → 解释器（tier: 解释 → 可选 JIT）
                       └─ lowering → Cranelift CLIF → native
共享：wangmeta 镜像、WyABI v1、布局算法、safepoint 栈图、GC 接口、MethodTable
```

两后端都不得从源码短名或符号表反推布局；所有布局、签名、栈图都从同一份描述生成。

## 3. 已定死的不变量 [已落地]

### 3.1 `wangmeta` 镜像（`image.rs`）
- 完整保留类型/字段/方法/接口/枚举/导出/导入，不随链接器裁剪；与 native 同包。
- 类型标识 `TypeHandle(u32)`，方法标识 `MethodHandle(u32)`，镜像序号 `ImageId(u32)`；方法身份 `MethodKey = (image, owner TypeHandle, FNV1a64(name), signature hash)`，不依赖源码短名。
- `TypeLayout { size_bytes, align_bytes, ref_offsets }` 由 `compute_struct_layout` 统一计算（自然对齐、声明顺序、引用偏移升序供 GC 扫对象）。**注意：它不是 `layout.rs` 的逻辑数据布局，也不是平台 C ABI。**
- `layout_hash`（SHA-256，覆盖类型名、种类、布局、每个字段名/偏移/大小/类型）驱动热更兼容判定；`WangImage::validate` 复算并拒绝不一致镜像（`LayoutHashMismatch`）。
- 泛型：定义留在镜像；`InstantiationTable` 以 `(def, TypeHandle args…)` 去重分配 `TypeHandle`，AOT 打包期预实例化与运行期按需实例化共用此表 → 不存在 HybridCLR 式补充元数据。
- 编码确定性（同输入字节一致），解码做边界上限与版本/ABI 校验。

### 3.2 WyABI v1（`abi.rs`）
- 常量：4 通用实参槽 + 4 浮点实参槽、栈槽 8 字节、聚合 >16 字节间接传递、返回 >16 字节走隐藏 sret（占首个通用槽）。`classify(params, ret) -> CallPlan` 是唯一布局函数，两后端共用。
- `AbiSignature::hash()` = SHA-256 前 8 字节；任何 ABI/布局改动必须递增 `WY_ABI_VERSION` 并更新 `wanglib/2` 头与镜像 `abi_version`。
- `MethodTable`：槽按 `MethodKey` 稳定分配；`MethodImpl::{Unresolved, Native{entry}, Interpreted{unit, method}}`；首次 `bind` generation=1，热更 `rebind` 要求 generation 严格递增，旧帧按旧代际继续解析。
- `HandleTable`：代际句柄 `Handle(index:32 | generation:32)`，槽复用时代际递增防 ABA；`begin_gc/mark/sweep` 构成 GC 根集合，跨 AOT/VM 长期存活的引用只放这里。

### 3.3 Safepoint 栈图（`stackmap.rs`）
- 每 safepoint 描述当前帧逐字种类：`Dead` / `Scalar` / `Ref(TypeHandle)`（`ANY_TYPE` 表示动态类型）。
- 校验：版本、pc 有序且不重复、帧字数上限；编码每 safepoint 带局部小类型表，解码拒绝越界引用。
- `scan_roots(pc, frame_words)` 只按栈图取引用槽，不扫描标量；`FrameDescriptor::may_store_ref` 要求解释器写引用前槽位已标为 `Ref`。

### 3.4 WBC v1 字节码、验证器、解释器（`bytecode.rs`）
- 固定 8 字节指令：`op:u8 | a:u8 | b:u8 | c:u8 | imm:u32`；寄存器 0..=255（`MAX_REGS=256`），64 位常量池，参数占 `0..params.len()`。
- 指令集（P0 切片）：常量/Mov、I32·I64·F64 四则运算（溢出/除零显式错误）、I64/I32 比较、Jmp/Jz/Jnz、CallLocal、CallNative(MethodHandle)、Ret、NewObj(TypeHandle)、GetField/SetField(FieldHandle)、IsNull、Throw、Halt。
- **加载期验证两遍**：① 类型格 worklist 不动点（操作数类型、写入类型、汇合冲突即拒绝）；② 确定赋值（正向 AND 汇合，单路径赋值后汇合读取即拒绝）。另检查跳转越界、寄存器越界、调用参数窗口、未知局部/外部方法/字段、返回类型、终止符。验证通过后解释器不做类型检查。
- 参考解释器：调用深度上限 64、整数溢出/除零/空引用/类型错误显式返回 `VmError`；宿主经 `VmHost::{call_native,new_object,get_field,set_field}` 提供对象与外部方法，VM 只持 `u64` 引用键。

### 3.5 `wanglib/2` 容器（`container.rs`）
- 头：`WANGLIB\x02` + `u32 abi_version` + 目标标签（复用 `wanglib::ArchiveTarget`）。段：`META`、`CODE`、`STACKMAP`、可选 `SOURCE`；每段 `id:u8 | len:u32 | sha256[32] | payload`，尾部 32 字节为整体 SHA-256。
- `decode` 顺序：魔数 → 整体摘要 → ABI 版本 → 目标标签 → 段摘要/重复/未知段 → 镜像校验 → 栈图数量与字节码方法一一对应；任何篡改/截断被拒。
- `peek_version` 区分 v1/v2/未知；v1 源码归档路径保持不变。

## 4. 后续阶段 [设计]

### P1 完整语言字节码
把 checked typed HIR 的全部特性下沉到 WBC（对象/集合/字符串/闭包/接口虚调用/match/枚举/异常/Task/async/泛型），淘汰「回退结构化执行器」；增加指令：字段/索引/虚调 CallVirtual(vtable 槽 + 内联缓存表)、异常表与 unwind、类型转换、`ConstRef`。现有 `interp/register.rs` 的受检标量路径作为输入来源之一，不是终点。

### P2 AOT 接入与互调
- Cranelift 后端为每个方法发射 WyABI 入口（`classify` 结果映射到真实寄存器/栈）；可热更符号的调用点经 `MethodTable` 槽或 trampoline。
- AOT↔VM 直调：VM 帧按 `CallPlan` 放参；标量寄存器直传、值类型≤16 字节寄存器展开、>16 字节调用方缓冲；不装箱。
- `InstantiationTable` 接入装载流程，泛型闭合首次出现时以同一布局算法创建 runtime 类型对象。
- 精确 GC：在调用点与循环回边发射 safepoint 栈图，`HandleTable` + 栈帧扫描统一根集合；写屏障双后端共用 runtime 函数。
- 平台页权限：iOS 不申请可执行页 → 热点依赖随包预 AOT 的 WangLib 核心；tier-JIT 仅限允许环境。

### P3 性能
超指令融合（HIR 已知类型组合的超级操作）、类型特化 op、单态/多态内联缓存（热更换代时清空 IC）、可选 JIT 阈值（调用计数 + 回边计数）。

### P4 热更与 BlackEngine
- 单位 = `wanglib/2`；`decode` 通过后按 `imports[].key` 解析外部方法，缺一拒绝；`exports` 之外的方法不可被覆盖。
- 布局哈希一致才允许迁移 `hot var`，不兼容时保持旧代（沿用 `docs/hot-reload.md` 的拒绝/回滚规则，扩展 `wanglib/2` 代际字段）。
- 提交在安全点完成；旧代函数表与代码保留到无帧引用；旧代帧按 `generation` 查旧实现。
- BlackEngine player 打包产物内嵌 VM，玩法 `wanglib/2` 随包或签名更新；本地 Play 的候选 DLL 路径收口到同一安全点切换协议。

## 5. 验收与度量
- 单测：`cargo test -p wang-core --lib hybrid`（当前 23 项全过）。
- 后续基准进 `benchmarks/`：标量循环、字段读写、对象分配、虚调用、跨 AOT 调用、集合遍历、字符串、冷启动装载；每项同时跑 AOT / VM / 结构化执行器三口径并进 CI 门禁。
- 端到端验收：打包产物脱离 `wang` CLI 运行；热更替换后旧帧跑完、新帧走新代；篡改镜像/字节码/栈图被拒。

## 6. 已知缺口（不隐瞒）
- P0 是库级能力：尚未接入 `wang build-lib`（仍产出 `wanglib/1`）、`wang-aot` 尚未发射 WyABI 入口与 safepoint 栈图、`Vm` 主解释器尚未消费 WBC；这些属于 P1–P2。
- `handle` 目前是宿主键（`u64`），还没有与真实堆分配器/写屏障对接。
- 字节码切片未覆盖异常表、虚调用、泛型与并发，不要把它当作完整语言能力。