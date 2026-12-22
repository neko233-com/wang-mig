# ownership-memory — 所有权、借用与分层内存模型

## Purpose

> 范围：值类型与栈分配、显式 arena/heap 区域、跨模块所有权移交、模块卸载释放、引用计数的过渡定位与体积度量。
> 不含：当前引用计数实现细节（见 [`../gc-memory/spec.md`](../gc-memory/spec.md)）、协程隔离（见 [`../coroutines/spec.md`](../coroutines/spec.md)）、热更全局保留（见 [`../hot-reload-modules/spec.md`](../hot-reload-modules/spec.md)）。
> 实现：S1 已落地显式所有权原语 `rc<T>` / `arc<T>` / `weak<T>` / 帧 `arena`（见 R7）；借用检查、所有权转移、生命周期标注仍为 `[planned]`（R3）。运行时现状为引用计数（无收集器），环引用为设计内泄漏。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-current-state | 现状：引用计数（无收集器，环为设计内泄漏） | [implemented]（核对自 `value.rs`） |
| R2-layered-model | 分层内存：栈值 / 显式 arena / heap | [planned]（截至 2026-12-06 未实现） |
| R3-ownership-borrow | 所有权、借用与跨模块移交 | [planned] |
| R4-arena-unload | 模块卸载时 arena 整体释放 | [planned] |
| R5-refcount-transitional | 引用计数（无收集器）为当前过渡实现，长期由本模型取代 | [implemented 现状 / planned 长期] |
| R6-size-metric | 二进制体积可测量指标 | [planned] |
| R7-explicit-handles | `rc<T>` / `arc<T>` / `weak<T>` / 帧 `arena` 显式所有权原语 | [implemented]（S1） |

> 目标方向：尽可能无 GC。值类型 + 所有权/借用 + 显式堆/arena 分配；引用计数仅作为过渡实现。本规格禁止宣称已具备 tracing GC 或自动回收全部对象。

---

## Requirements

### Requirement: Inferred handle payload
The checker MUST preserve the payload type for Rc.New and Arc.New even without a binding annotation.

#### Scenario: Inferred integer handles
- **WHEN** a local binding is initialized with `Rc.New(2)` or `Arc.New(2)`
- **THEN** Get returns the default integer type, including inside shadowing scopes.

### Requirement: R1-current-state — 现状：引用计数（无收集器）[implemented]（核对自 `value.rs`）

当前运行时 MUST 如实描述为：容器/对象经 `Rc<RefCell<..>>` 引用计数即时回收无环垃圾；S0 已拆除 trial-deletion 循环收集器与 4096 次分配自动清扫，`gc.collect` 内置函数与 native `wang_gc_collect` 桩已删除。互持/自引用环为设计内泄漏，存活至进程结束。

- 依据：`crates/wang-core/src/value.rs`（`Value` 各容器变体、被动 `HEAP` 弱槽注册表，无 `collect_cycles`）；与 [`../gc-memory/spec.md`](../gc-memory/spec.md) R2/R3/R5 一致
- 约束 1：文档 MUST 写成“引用计数即时回收，环引用设计内泄漏”，不得写成 tracing GC、压缩 GC、循环回收或“零成本”。
- 约束 2：互持对象、自引用容器在当前运行时不被自动回收；环策略（弱引用/arena/所有权检查）属本规格 R2 及后续切片。

#### Scenario: R1-current-state 场景
- **Given** 两个 class 实例互相持有的环，**When** 局部作用域退出，**Then** 环不被打断，按 R3 口径泄漏至 VM 销毁；无环对象随强引用释放即时析构。

### Requirement: R2-layered-model — 分层内存：栈值 / 显式 arena / heap [planned]（截至 2026-12-06 未实现）

目标契约：内存 MUST 分三层表达——栈上值类型（整数、浮点、布尔、小结构体按值拷贝）；显式 `arena` 区域（一批对象随区域整体释放）；显式 `heap` 分配（单个对象，按所有权释放）。

- 依据：MainAgent 产品需求（2026-12-06）；当前无源码
- 约束 1：值类型 MUST 在赋值/传参时拷贝，不产生堆句柄；堆分配对象 MUST 携带明确归属区域。
- 约束 2：arena 内对象之间允许互相引用，不需要逐个析构；heap 对象 MUST 有唯一所有权或显式借用关系。
- 约束 3：分层规则与类型系统对齐（见 [`../type-system-generics/spec.md`](../type-system-generics/spec.md)），引用/值类型标注在检查期可判定。

#### Scenario: R2-layered-model 场景（目标，当前不成立）
- **Given** 一个局部小结构体按值声明，**When** 赋值给另一变量，**Then** 拷贝且不分配堆；一批临时对象放入请求 arena，**When** 请求结束，**Then** arena 整体释放，无需逐个引用计数。

### Requirement: R3-ownership-borrow — 所有权、借用与跨模块移交 [planned]

目标契约：MUST 定义所有权转移与借用规则；跨模块（含 WBC `.wanglib` 容器装载与宿主句柄）移交对象时，归属 MUST 明确，不允许悬挂借用跨越模块版本边界。

- 依据：MainAgent 产品需求（2026-12-06）；当前无借用检查或所有权语法
- 约束 1：借用有效期 MUST 可在检查期判定；越界借用 MUST 报诊断而非运行期 panic。
- 约束 2：跨模块移交规则对齐 [`../wanglib-packaging/spec.md`](../wanglib-packaging/spec.md) R4/R5 的代际接管、WBC 句柄表与容器校验。
- 约束 3：与协程交互时，跨执行流传递的值必须满足可移交约束（参照 [`../coroutines/spec.md`](../coroutines/spec.md) R2 的可拷贝限制演进）。

#### Scenario: R3-ownership-borrow 场景（目标，当前不成立）
- **Given** 一个 heap 对象从旧模块移交到新模块，**When** 模块接管完成，**Then** 所有权归属新模块；旧模块不再持有可解引用的借用。

### Requirement: R4-arena-unload — 模块卸载时 arena 整体释放 [planned]

目标契约：模块（含热更卸载、WBC `.wanglib` 整代替换）持有的 arena MUST 在模块卸载时整体释放；heap 对象按所有权判定是否随模块释放或移交。

- 依据：MainAgent 产品需求（2026-12-06）；当前源码 loader 为全量重解析 + VM 重装，WBC 路径为 `HybridRegistry` 整代方法表改绑/旧代库归档，均无模块级 arena（见 [`../hot-reload-modules/spec.md`](../hot-reload-modules/spec.md) R6）；已实现的整代替换靠丢弃/归档旧代方法、全局存储与非热对象 + 引用计数即时释放旧对象（无环部分），不是 arena 整体释放；环对象为设计内泄漏
- 约束 1：arena 整体释放 MUST 可判定边界，不依赖遍历环引用。
- 约束 2：`hot var` 保留的值不随模块卸载释放（规则见 hot-reload R2/R5），其归属在新模块重载后重定。
- 约束 3：卸载后残留的旧模块对象 MUST 被诊断或处置，不允许悬挂指针进入新模块。

#### Scenario: R4-arena-unload 场景（目标，当前不成立）
- **Given** 模块卸载时其 arena 内有一批互相引用的对象，**When** 卸载完成，**Then** arena 整体回收；不需要逐一断开引用环。

### Requirement: R5-refcount-transitional — 引用计数是当前实现，长期由本模型取代 [implemented 现状 / planned 长期]

`Rc<RefCell<..>>`（无收集器）MUST 定位为当前过渡实现；长期目标由所有权/借用 + arena/heap 模型取代，降低引用计数覆盖面，不演进为 tracing GC。

- 依据：MainAgent 产品需求（2026-12-06）；现状见 [`../gc-memory/spec.md`](../gc-memory/spec.md) R2/R3/R5/R7
- 约束 1：过渡期间新增运行时值 MUST 评估是否可直接进入所有权模型，避免继续扩大 `Rc` 面。
- 约束 2：规格与文档 MUST NOT 对外宣称“已有 tracing GC”或“自动回收全部对象”；可写“引用计数即时回收无环值，环引用为设计内泄漏”。
- 约束 3：循环引用当前无收集器处理，按 gc-memory R3 为设计内泄漏，存活至进程结束；所有权/arena 落地前不得写成“环会被回收”。

#### Scenario: R5-refcount-transitional 场景（目标，当前不成立）
- **Given** 新语言特性需要容器存储，**When** 落地，**Then** 优先采用 arena/值类型路径；引用计数仅用于过渡期兼容桥接。

### Requirement: R6-size-metric — 二进制体积可测量指标 [planned]

目标契约：MUST 给出可复现的体积度量：`cargo build --release` 后统计 `wang` 二进制体积与 AOT 产物体积，并与同功能 Go 程序对比；体积目标方向为接近 Go。

- 依据：MainAgent 产品需求（2026-12-06）；当前无体积基准脚本
- 约束 1：指标 MUST 写明测量命令、产物路径与统计口径（ stripped / unstripped 分开），禁止写"体积很小"等不可判定描述。
- 约束 2：在基准脚本落地前，具体字节数目标为 [planned]，不得写入 README 作为已达指标。

#### Scenario: R6-size-metric 场景（目标，当前不成立）
- **Given** release 构建完成，**When** 目标基准统计 `target/release/wang` 与某 AOT 可执行文件字节数，**Then** 输出两者体积并附同功能 Go 程序的对照值。

### Requirement: R7-explicit-handles — 显式所有权原语：`rc` / `arc` / `weak` / `arena` [implemented]（S1）

显式句柄 MUST 遵守以下引用计数和生命周期约束；后端未实现时不得静默降级。

#### Scenario: R7-explicit-handles 场景

- **Given** 8 线程各 clone/drop 1000 次同一 `arc`，**When** 全部 join，**Then** 主句柄外计数归零，负载释放恰好一次（不多不少）。
- **Given** 一帧内 10 万次 `alloc`，**When** `end()`，**Then** 整帧一次清空；单次槽位不产生额外 Wang 堆句柄。
- **Given** 强引用全部释放后调用 `weak.upgrade()`，**When** 内层已析构，**Then** 返回 `Option.None()` 而不是裸 `rc` 或悬垂指针（已检查的 `Weak<int64>.Upgrade()`）。
- **Given** 把 `rc<T>` 实参传给 `arc<T>` 形参，**When** 检查期，**Then** 报类型不匹配错误。

**R7-explicit-handles 约束与验证依据**

S1 在单一引用计数模型上纯增量落地四种显式句柄。解释器语义为准。后端现状（2026-12-10）：

- **解释器**：`rc` / `arc` / `weak` / `arena` 全量实现，生命周期由 Rust `Rc` / `Arc` 与 arena 作用域锁定。
- Windows x64 Cranelift [partial]：局部整数 `rc` / `arc` / `weak`、帧 `arena`、退出作用域及循环跳转的释放、任务传入 `Arc<int>`、失效弱引用升级为空均有回归。非整数负载、通用句柄重赋值、跨帧逃逸与任意容器内嵌句柄不在保证范围，不能视为完整借用检查或所有路径无泄漏。
- Cranelift 与 VM 的句柄覆盖范围按类型及目标单独记录，不得由整数句柄支持推断一般对象或值结构可装箱。

native 不支持的构造显式报 `unsupported` 并计入 unsupported，禁止静默回退解释器；后端补齐后必须与解释器逐字节一致。

- **`rc<T>`**：单线程强引用。`Rc.New(v)` 构造；`clone()` 计数 +1；最后一个句柄离开作用域释放内层值恰好一次。内部为 `Rc<RefCell<Value>>`。
- **`arc<T>`**：跨线程原子强引用。`Arc.New(v)` 构造；`clone()` 原子计数 +1；可经 `Task.Launch` 的参数通道跨线程传递；计数为原子操作。内层负载只允许可拷贝标量、字符串、数组（`Shared`，`Send + Sync`）；可变容器与对象句柄在构造期报错。内部为 `Arc<Mutex<Shared>>`。
- **`weak<T>`**：弱引用。`rc` / `arc` 的 `downgrade()` 派生；已检查的 `Weak<int64>.Upgrade()` 存活时返回 `Option.Some(rc)`，已释放时返回 `Option.None()`，不复活悬垂指针。父 ↔ 子互持环用弱引用断开，是 `rc` 模型唯一内置断环手段。
- **帧 `arena`**：`Arena.Begin()` 开帧；`alloc(v)` 入槽返回 `arenaref<T>`；`end()` 置帧死亡并一次性清空全部槽位；嵌套帧 LIFO 释放；`end()` 后旧句柄 `get()` 必须报运行期错误，不读已释放内存。

#### 语义约束

- 强引用互持环仍是设计内泄漏，存活至进程 / arena 销毁；本轮不引入隐藏收集器、栈扫描或堆压缩。
- 类型检查期：`rc<T>` 传给 `arc<T>` 参数必须报错，禁止隐式转换；`arc<T>` 同理不可退化为 `rc<T>`。泛型参数报错风格与现有 `class` / `interface` 一致。
- `strong_count()` 反映运行时强引用数（含方法调用期的短生命周期接收者副本）；Wang 层断言应比较克隆前后的增量，生命周期归零与“释放恰好一次”由 Rust 单测锁定。
- 与 S3 边界：**本轮不做借用检查器**，不引入生命周期标注、move 检查扩展或借用逃逸分析；这些属 R3 后续切片。
- native 边界：仅承诺 R8 所列路径，其他后端不得静默冒充支持。

### Requirement: R8-native-handles — Windows x64 整数所有权句柄
原生后端 SHALL 为局部整数 rc、arc、weak 与帧句柄生成正常离开作用域、循环跳转和返回的释放操作。任务传参 MUST 在派发前保留 arc，任务结束后释放。失效 weak 不得复活，帧结束后不得读悬空数据。

#### Scenario: 循环与任务
- **WHEN** 循环克隆 arc 并结束子作用域，或任务持有跨线程强引用
- **THEN** 各自的局部副本及时释放，原始句柄仍能读到正确值。

### Requirement: R9-hosted-handles — Linux 整数所有权
Linux x86_64 native MUST 在整数句柄子集遵循 R8，强引用计数与弱升级按同一临界区串行，帧结束后引用访问必须显式失败。不得因编译器运行在另一系统而改变可表示类型。

#### Scenario: 多线程和帧扩容
- **WHEN** 启动多个持有同一 arc 的任务并在循环中克隆，或保留跨帧扩容的早期引用
- **THEN** 任务中读取稳定，早期引用在结束前有效，失效 weak 升级为 void。

### Requirement: Passive VM heap diagnostics prune their own dead weak entries

The VM MUST discard stale weak heap-diagnostic references in adaptive batches even when analysis snapshots are never requested. A snapshot MUST count only live tracked slots. Registry maintenance MUST NOT free a live value, collect reference cycles, report allocation bytes, or change Wang semantics.

#### Scenario: Many short-lived values without an observer

- **WHEN** a program creates and drops many tracked values while a small set stays live and no snapshot runs
- **THEN** dead registry entries are pruned in batches rather than accumulating with allocation history, and a subsequent snapshot reports only the live set

### Requirement: VM frame storage at explicit End

The VM MUST mark a frame dead before detaching all its slots, drop them outside the frame and slot borrows, and leave capacity zero when `End()` returns, even if other handles retain the frame descriptor. Ending an empty or ended frame MUST be harmless. This is a frame-local release, not a bound on destructor latency, process memory, or allocations per slot.

#### Scenario: Live frame alias and mixed ownership
- **WHEN** an alias ends a grown frame holding one otherwise unowned acyclic value and one externally owned value
- **THEN** the first value loses its last owner, the second loses only the frame's share, and both frame handles observe length zero and no retained slot capacity

#### Scenario: Growth and independent lifetimes
- **WHEN** an integer frame grows through multiple capacity increases and is ended twice inside another live frame
- **THEN** the earliest slot remains readable until the first End, the second End does not reactivate the frame, and the outer frame and its slots stay intact

#### Scenario: Ended local frame
- **WHEN** an ordinary checked program directly reads an ended slot or allocates in the ended frame
- **THEN** the existing E_ARENA_ENDED diagnostic still rejects the operation before execution

### Requirement: R7 Win64 frame backing lifetime

On the self-linked Win64 backend a live integer Arena SHALL own at most one
current slot backing outside an in-progress growth. Growth MUST validate the
new capacity and byte size, preserve existing slot values, and return the old
array to its actual allocator. End or final owner drop MUST return any current
array once; a surviving reference MUST NOT keep that array live or access it.

#### Scenario: Growth with an earlier live reference
- **WHEN** the 33rd and 65th values are allocated with the first reference live
- **THEN** the first value is unchanged and both obsolete arrays have been returned.

#### Scenario: Rejected growth
- **WHEN** capacity arithmetic or allocation rejects growth
- **THEN** no new value is committed and existing references remain readable.

#### Scenario: End and implicit release
- **WHEN** End runs twice or the last owner leaves without End
- **THEN** no slot backing remains, stale Get is refused, and another frame is unaffected.

#### Scenario: Repeated steady workload
- **WHEN** equal-size frames are grown and retired repeatedly
- **THEN** outstanding backing bytes return to zero after each frame and the
  allocator-level peak does not increase with the number of repetitions.

### Requirement: Win64 immutable local Arena owner copies

The ordinary self-linked Windows x64 MSVC backend SHALL allow an immutable
checked local Arena binding to copy another live immutable local Arena
owner, rooted in a resolved Arena.Begin binding. Each successful copy MUST
hold one frame-owner count and release it exactly once on lexical exit,
including break, continue and return. The copy only admits another such
binding and resolved Arena Alloc, Len and End receiver uses. Unsupported
uses MUST remain explicit refusals.

#### Scenario: Nonfinal local owner leaves

- **WHEN** an inner copy or copy chain leaves its scope without End
- **THEN** an outer owner and its existing slots stay live, without copying any slot data
- **AND** final owner release returns current backing once; weak slot references do not keep the backing alive

#### Scenario: Explicit End is shared without invalidating the owners

- **WHEN** one owner calls End while another alias exists
- **THEN** all owners observe an ended frame and backing is returned once
- **AND** the checked ended-frame refusal remains, and all existing references and owner descriptors can still retire

### Requirement: Local scalar and strong-member record

A private non-generic local record (uint32 or Arc<int64>, then Arc<int64>) MUST own one strong reference per strong field per live copy. Acquire in declaration order and publish the complete value before releasing old fields, including self-copy. On recoverable failure release only the acquired prefix of the new value. Lexical exit MUST release each current strong field once in reverse order. Unproved uses MUST fail before execution.

#### Scenario: Copy and overwrite take separate paths

- **WHEN** one of two copies is overwritten on only one branch
- **THEN** the other copy retains its original fields, and both fallthrough and early return release exactly their current references

#### Scenario: Borrowed member is not raw storage

- **WHEN** an exact local member is used by Get or Downgrade
- **THEN** the read does not transfer ownership and a weak observer expires when the last strong copy leaves scope

#### Scenario: Unsupported placement

- **WHEN** a program extracts the member, supplies an unproved owner, passes the record across a function boundary, nests it or puts it in packed rows
- **THEN** checking rejects the source before it can be run

#### Scenario: Two fields retain the same source

- **WHEN** a stable local Arc initializes both fields and the record is copied
- **THEN** the original Arc and two records account for five strong references. Discarding each record removes two counts even though the handles are identical.

#### Scenario: Second initializer fails

- **WHEN** acquiring the second field during replacement fails on a recoverable path
- **THEN** the first acquired field is released once, the second is not owned, and the old record remains the destination for cleanup. No partial value is published.

### Requirement: Scalar Option observers release proved temporary arguments

A direct, synchronous Wang observer proved not to retain its integer Rc/Arc arguments and returning only checked non-owning scalar Option constructors MUST keep each fresh argument alive through later argument evaluation and the call. On normal return the caller MUST release each such argument once, without releasing borrowed locals or changing the returned tag or payload.

#### Scenario: A later operand sees the clone
- **WHEN** a local clone precedes a weak observer count in the argument list and the callee returns Some(0)
- **THEN** the count includes the clone at evaluation, returns to baseline after the call, and the result differs from None.

#### Scenario: Multiple owners and a wide result
- **WHEN** a proved observer of integer Rc and Arc arguments returns a signed 64-bit payload or takes its empty return
- **THEN** both paths restore the original ownership counts while preserving the complete scalar result.

#### Scenario: An Option type is not sufficient
- **WHEN** a return can carry an owner, constructor shape is not proved, or the call can alias, transfer, store or forward a reference
- **THEN** this proof grants no cleanup, and the existing Result.Try rules are unchanged.

### Requirement: Synchronous direct downgrade returns

For a proved non-retaining direct Wang function whose returns are built-in downgrades of Rc<int64> or Arc<int64> parameters, the caller MUST keep each fresh strong argument alive through evaluation and the call, then release it once on normal return. Borrowed locals MUST NOT be released. The returned Weak<int64> observes the original owner without extending its strong lifetime.

#### Scenario: A temporary was the only owner
- **WHEN** a fresh Rc or Arc constructor supplies the only strong reference and the function returns its downgrade
- **THEN** the returned observer sees zero strong references and Upgrade returns None.

#### Scenario: A named owner survives
- **WHEN** an earlier clone remains live during a later argument and the function downgrades either of two parameters
- **THEN** each temporary is released on return, surviving locals remain usable, and Upgrade observes the selected value until its last owner leaves.

#### Scenario: The returned weak type alone is insufficient
- **WHEN** a return forwards a call, uses an alias, or lacks a matching built-in downgrade of a checked formal
- **THEN** this proof grants no temporary cleanup, even when a different return has the required shape.

### Requirement: Proved local strong replacement on Win64

For a checked nonescaping mutable local Rc<int64> or Arc<int64>, the default self-linked Windows x64 backend without plugins MUST evaluate a proved same-type New or local Clone once before replacing the slot and releasing its old strong reference. Each normal lexical exit MUST release the current owner once. This rule grants no permission to general assignment of handles.

#### Scenario: A new value reads the old payload
- **WHEN** the right-hand constructor reads the previous owner's value
- **THEN** that read precedes release and the previous weak observer expires after the store if that slot was its last owner.

#### Scenario: A clone shares ownership
- **WHEN** the right-hand side clones a proved local of the same family, even the destination itself
- **THEN** the retain precedes the old release and every surviving slot keeps exactly its own reference.

#### Scenario: Branch, range and early exit
- **WHEN** a replacement reaches a branch join, range backedge, break, continue, normal block exit or early return
- **THEN** cleanup reads the live value for that path and releases only the slots whose lexical scopes end.

#### Scenario: A value has no eligible source
- **WHEN** ownership is borrowed from a parameter or the store uses a plain alias, a forwarded result or an unproved payload
- **THEN** this local replacement rule grants no native store.

### Requirement: Checked Result propagation with live native owners

After proved local Rc<int64> or Arc<int64> replacement, default self-linked Windows x64 without plugins MUST clean one immutable Result.Try binding outside loops or in a nonnested exclusive signed int32 or int64 range. Its operand MUST directly call a private same-module synchronous leaf with copied scalar arguments and matching scalar Result layouts. Err MUST return the original error and release current departing owners once; Ok MUST bind its payload and keep live owners until lexical exit.

#### Scenario: A replaced owner is still live on Err
- **WHEN** the source binding and operand agree with the checked propagation plan, a valid replacement precedes the leaf call, and the leaf returns Err inside a nested scope
- **THEN** the old owner has already been released, the helper evaluates once, and the return edge releases the current local and nested owners without running the Ok continuation.

#### Scenario: Ok still owns the current values
- **WHEN** the helper returns Ok through that same binding
- **THEN** the copied value is bound and each live owner remains until normal exit, where reverse lexical cleanup releases the current slots.

#### Scenario: An operand lacks a local proof
- **WHEN** the binding is mutable or there is more than one static propagation site, the source binding or operand differs from the checked plan, the callee can call out or read globals, an argument carries a strong handle, or the layouts differ
- **THEN** this proof grants no native owner replacement; it does not change the existing ordinary Result.Try rules.

#### Scenario: Return Err without advancing the range
- **WHEN** the checked binding is reached on any iteration of a nonnested exclusive signed int32 or int64 range
- **THEN** an Err cleans the current iteration and departing outer owners and returns without the latch; an Ok binds its copied payload and cleans only iteration owners at normal iteration exit
- **AND** the empty range does not evaluate the operand, and nested or other range shapes do not gain a replacement proof

### Requirement: Local strong Result cleanup honors the checked range width
The default Win64 compiler SHALL apply the existing single-site local strong Result proof to a nonnested exclusive int32 or int64 range only when both source bounds are paired to exact checked operands. The existing comparison sign, body-entry poll, result carrier, replacement ownership, and lexical cleanup SHALL remain unchanged. Unsigned widths or otherwise unsupported shapes SHALL NOT gain eligibility through this rule.

#### Scenario: Range width does not change cleanup exits
- **WHEN** a proved range contains a single checked Result propagation after replacing a live local strong owner
- **THEN** successful iterations release only iteration owners before advancing, recoverable Err returns after releasing the current owners without advancing, and an empty range has no iteration cleanup

#### Scenario: Mixed or unsupported range is not a proof source
- **WHEN** the range does not have the same checked integer type at both endpoints or the result site is inside an unsupported loop
- **THEN** it does not gain the local strong Result proof

### Requirement: Local strong Result proof admits one certified unsigned range

Default Win64 self-linking without plugins SHALL apply the single-site local strong Result proof to a top-level exclusive uint32 or uint64 range only with paired immutable same-width formal bounds and one checked cursor/formal Bool Eq/Ne operand of the original private leaf. The existing unsigned comparison, body-entry poll, Result carrier, and live-owner cleanup SHALL remain unchanged. Other unsigned reads, shadowed roles and unsupported scopes SHALL NOT gain eligibility.

#### Scenario: Unsigned cursor and copied comparison use the original edge

- **WHEN** a proved uint32 or uint64 range evaluates the one checked Result site after replacing its local strong owner
- **THEN** unsigned comparison and the body-entry poll lead to the unchanged Result call, Err releases current departing owners and returns without the latch, and Ok releases the iteration owner before advancing
- **AND** an empty range does not evaluate the Result operand

#### Scenario: An unsigned value lacks this exact proof

- **WHEN** bounds are not direct immutable matching formals, a protected role is shadowed or reassigned, an unsigned formal/read is not accounted for, or the Bool edge is not the certified comparison of that cursor and formal
- **THEN** this rule grants no native owner replacement and does not change ordinary Result propagation

### Requirement: Two checked Result stages clean their live local owners
Default self-linked Windows x64 without plugins MUST admit two immutable Result.Try binds on one reachable straight-line lexical chain with proved local Rc<int64>/Arc<int64> replacement. Both sites MUST satisfy the existing copied-operand and Result layout checks. The first Err MUST skip the second stage. Each Err MUST retain its exact error and release its current departing owners once in reverse order. Ok MUST keep live owners until their lexical exit.

#### Scenario: The first recoverable stage fails
- **WHEN** preparation returns Err before an owner is replaced and an inner owner is acquired
- **THEN** the application stage is not called, the initial owner is released once, and the preparation error is returned

#### Scenario: The second stage exits after replacement
- **WHEN** preparation succeeds, the local owner is replaced, and application returns Err or Ok with a live inner owner
- **THEN** the former owner is already released, and exit releases the inner owner before the replacement and preserves the correct scalar Result

#### Scenario: Another site has no straight-line proof
- **WHEN** a frame needs a third site, or two sites cross branches, loops, sibling scopes, or an unreachable suffix
- **THEN** that frame does not receive the two-site local ownership plan

### Requirement: Result fork retains only the live owner at its normal join
Default self-linked Windows x64 without plugins MUST accept one checked exhaustive fork with one immutable scalar Result.Try per arm, fresh replacement of the same proved outer Rc<int64> or Arc<int64>, and separate owned scratch. Err MUST keep its exact error and release only current owners in reverse order. Normal arm exit MUST release arm scratch, join with only the selected outer owner, and release it once at the function exit.

#### Scenario: The selected reservation fails
- **WHEN** one arm replaces the outer owner and its checked reservation returns Err
- **THEN** the running arm alone releases its scratch and replacement before returning its error, without reaching the join

#### Scenario: Either selected reservation succeeds
- **WHEN** the selected checked reservation returns Ok and its arm ends normally
- **THEN** arm scratch is released before the join, which reads and later releases only the chosen outer replacement

#### Scenario: An arm lies outside the fork proof
- **WHEN** an arm has a different owner, no owned scratch, a nonfresh replacement, another Try, nested control, or an extra return
- **THEN** the two-site fork ownership proof is not available

### Requirement: A proved Result temporary borrow may use one scalar reader
A checked ordinary Result.Try operand MAY borrow a proved temporary Rc or Arc through one resolved private same-module scalar reader. The reader MUST accept only exact forwarded strong formals and copied scalars, return only a checked scalar, and have no further call hop or retention. The outer temporary MUST be released once after the observer and before either propagation edge. Other ownership and dispatch boundaries remain unchanged.

#### Scenario: Stat validation delegates to a scalar reader
- **WHEN** an observer of an inline cloned owner calls its proved reader to evaluate a copied stat
- **THEN** the temporary remains valid until the observer returns and is released before either the original Err or copied Ok proceeds

#### Scenario: The reader boundary is not proved
- **WHEN** the call crosses a module, does not name a private ordinary leaf, uses two reader sites, or permits retention or another reader hop
- **THEN** the source does not gain the temporary-borrow permission
