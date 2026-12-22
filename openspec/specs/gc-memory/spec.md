# gc-memory — 引用计数、对象存活与环引用泄漏边界

## Purpose

> 范围：运行时值的共享模型、回收机制、循环引用处理、热更时的对象存活与可测量性能约束。
> 不含：值类型枚举本身（见 [`../interpreter/spec.md`](../interpreter/spec.md) R2）、协程隔离（见 [`../coroutines/spec.md`](../coroutines/spec.md) R3）、热更全局保留规则（见 [`../hot-reload-modules/spec.md`](../hot-reload-modules/spec.md)）、所有权/arena 长期模型（见 [`../ownership-memory/spec.md`](../ownership-memory/spec.md)）。
> 实现：`crates/wang-core/src/value.rs`、`crates/wang-core/src/builtins.rs`、`crates/wang-core/src/interp.rs`。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-value-sharing | 值共享与拷贝语义 | [implemented] |
| R2-refcount | 引用计数即时回收 | [implemented] |
| R3-cycle-collect | 循环引用回收（trial-deletion 收集器） | [removed] 收集器已拆；环引用为设计内泄漏，待 S1/S2 |
| R4-hot-lifetime | 热更与全局持有下的对象存活 | [implemented] |
| R5-collector-api | `gc.collect` 与分配阈值自动触发 | [removed] API 与自动清扫均已移除 |
| R6-benchmark | 性能可测量指标与基准工具 | [partial]（仅有功能回归，无 CI 基准） |
| R7-ownership-roadmap | 所有权/arena 长期收敛 | [planned] |

---

## Requirements

### Requirement: R1-value-sharing — 值共享与拷贝语义 [implemented]

MUST 按 `value.rs` 的枚举表示实现赋值与传参：`Str` 为 `Rc<str>`（不可变字符串共享）；`Json/Array/List/Map/Set/Queue/Obj` 为 `Rc<RefCell<内部容器>>`（可变容器共享内部对象）；整数、浮点、布尔、`Void`、`int32x4` 和紧凑 `struct` 按值复制。

- 依据：`value.rs::Value` 各变体、`Value::str` 构造器
- 约束 1：容器赋值与传参 MUST 共享同一 `RefCell`：对别名一侧 `push/set/put`，另一侧通过同一引用可见；当前不存在深拷贝内置操作。
- 约束 2：字符串不可变，别名共享不产生写冲突；可变容器的别名共享在并发协程中不提供互斥保护（协程 VM 隔离，见 coroutines R3）。
- 约束 3：`Obj`（class 实例）字段存于 `Rc<RefCell<Obj>>` 的 `fields: Vec<(String, Value)>`，实例别名共享同一字段表。

#### Scenario: R1-value-sharing 场景
- **Given** `let a = List.New(); a.push(1); let b = a; b.push(2);`，**When** 读取 `a.len()`，**Then** 为 2（`a` 与 `b` 共享同一列表）。
- **Given** 两个字符串 `let x = "abc"; let y = x;`，**When** 修改场景出现，**Then** 字符串不可变，不存在写穿别名的路径。

### Requirement: R2-refcount — 引用计数即时回收 [implemented]

无环垃圾 MUST 依赖 Rust `Rc` 引用计数即时回收：内部容器在最后一个 `Rc` 强引用释放时析构；`RefCell` 仅作运行期借用检查，不参与回收。

- 依据：`value.rs` 全部容器变体为 `Rc<RefCell<..>>`；`Value::list/map/set/queue/obj/array` 在构造时向线程本地 `HEAP` 登记 `Weak` 槽位，该注册表仅供 `wang analysis` 读存活诊断，不参与回收判定
- 约束 1：栈上作用域退出、全局表替换、容器元素移除时，对应 `Rc` 强计数递减；计数归零即立即回收，不等待 GC。
- 约束 2：`RefCell` 借用冲突在运行期 panic，与回收无关；`Rc` 不跨线程共享，VM 内单线程；`go` 协程各自独立 VM（见 coroutines R3）。
- 约束 3：`Json` 变体当前不登记 GC 槽位；json 内部由 serde 树持有，不参与 Wang 容器环。

#### Scenario: R2-refcount 场景
- **Given** 函数内构造一个未逃逸到全局/容器的列表，**When** 函数返回，**Then** 该列表 `Rc` 计数归零并随作用域退出回收。
- **Given** 值存入全局表，**When** 进程运行期间，**Then** 该值受全局表引用保持存活。

### Requirement: R3-cycle-collect — 循环引用回收 [removed]

解释器和 Cranelift 原生运行时 MUST 遵守无循环收集器的内存管理约束，不能把值结构当作受引用计数管理的类实例。

#### Scenario: R3-cycle-collect 场景（新口径）
- **Given** 两个列表 `a`、`b` 互 push 对方并丢弃，**When** 作用域退出，**Then** 无收集器回收该环；其 `Rc` 计数保持 ≥ 1，槽位存活至进程结束（leak by design）。
- **Given** `let keep = List.New(); keep.push(7);` 仍被局部变量持有，**When** 作用域内读取，**Then** 列表内容不变；离开作用域后由引用计数即时释放。
- **Given** `class Node { children: List<Node> }`，`a.children.push(a)` 形成自环，**When** 作用域退出，**Then** 该自环不被清空；新示例 `examples/MemoryModel.wang` 只打印可达对象字段数与无环容器长度，不再打印收集槽位数。

**R3-cycle-collect 约束与验证依据**

解释器与 Cranelift 原生运行时都不使用 trial-deletion 循环收集器。不扫描引用、不做 mark-sweep，不通过清空容器打断环；引用环仍可能泄漏。紧凑 `struct` 是值，不是堆上引用对象。

- 现状：无环垃圾仍由 `Rc` 引用计数即时回收；**互相引用形成的环引用是设计内泄漏（leak by design）**，进程存活期间不会被回收，直到 VM 销毁。
- 依据：`value.rs` 仅保留供 `wang analysis` 读取存活槽位的被动弱槽注册表，不遍历边、不清容器；`examples/MemoryModel.wang` MUST 分别在解释器与严格原生模式下运行，比较输出与退出码。
- 约束 1：本切片 MUST NOT 引入新的 tracing GC、栈扫描或堆压缩；所有权/借用/arena 模型属 S1/S2/S3，不在本轮范围。
- 约束 2：环引用的回收策略（显式 `rc/arc` 弱引用、帧 arena、所有权检查）在 S1/S2 落地前，文档 MUST 标 `planned`，不得宣称已自动回收。
- 约束 3：解释器和 Cranelift 原生运行时 MUST 均不含 trial-deletion 收集器；任何后端若重新出现引用跟踪或标记清扫代码，视为回退。

### Requirement: R4-hot-lifetime — 热更与全局持有下的对象存活 [implemented]

`hot var` 全局在进程内重载时 MUST 保留其值引用；非热全局在 `load` 替换全局表后按引用计数释放。被热全局持有的对象 MUST 存活到下一次重载或进程退出。

#### Scenario: R4-hot-lifetime 场景
- **Given** `hot var cache: Map<string, i32> = Map.New();` 内写入条目，**When** `run -w` 触发一次重载，**Then** `cache` 及其条目存活。
- **Given** 热全局持有的对象形成环，**When** 热全局仍存在，**Then** 环随热全局存活；**When** 热全局被移除，**Then** 环成为 R3 定义的设计内泄漏，不被自动回收。

**R4-hot-lifetime 约束与验证依据**

- 依据：`interp.rs::load`（`preserve_hot` 分支拷贝 `global.hot` 的旧值；新全局表替换旧表）；热全局表持有强引用，引用计数使其存活
- 约束 1：热全局保留的值若构成环，该环随热全局存活；不存在收集器主动回收它。只有成功换成新版本、或显式卸载后旧环才失去强引用——但其内部环仍按 R3 为设计内泄漏，不被自动打断。
- 约束 2：重载时类型不匹配的热全局 MUST 拒绝整包装载并保持旧模块继续服务（不半切换、不回退默认值），旧值仍由热全局表强引用；迁移与回滚规则见 [`../hot-reload-modules/spec.md`](../hot-reload-modules/spec.md) R2/R5。（2026-12-07 起不再使用 `value_type_matches` 回退默认值的口径。）
- 约束 3：源码 `Vm::load(new, true)` 整工程替换时旧模块函数表、类型表、非热全局被丢弃；WBC `.wanglib` 整代替换时方法槽改绑到新代、旧代库归档至在途帧退出后由 `drain_archived` 回收，旧全局存储随代际清理；旧模块对象若只被旧全局/旧栈帧持有，替换后失去强引用，无环部分由引用计数即时释放；环部分按 R3 泄漏至进程结束。旧代独有导出不再作为新调用目标（见 hot-reload 规格）。

### Requirement: R5-collector-api — `gc.collect` 与分配阈值触发 [removed]

运行时 MUST NOT 提供 gc.collect 或按分配阈值触发收集。

#### Scenario: R5-collector-api 场景（新口径）
- **Given** 任意数量的无环容器丢弃，**When** 最后一个强引用释放，**Then** 容器随作用域退出即时析构，无需任何收集调用。
- **Given** 源码调用 `gc.collect()`，**When** check 阶段，**Then** 报未知内置函数错误（编译期保证符号不存在），不产生运行期空操作。

**R5-collector-api 约束与验证依据**

S0 移除了收集器 API 与自动触发路径：

- `gc.collect` 不再是内置函数：解释器 `builtins.rs` 分派臂与 `checker.rs` 签名/命名空间登记均已删除；源码调用 `gc.collect()` 在 check 阶段按未知内置/命名空间报错，不静默回退成空操作。
- 分配阈值（旧 `ALLOCATED` 计数 + `GC_THRESHOLD = 4096` 自动清扫）整套删除；`track()` 只登记弱槽供分析诊断，不再计数、不触发任何收集。
- Cranelift 原生运行时不提供 `wang_gc_collect` 桩。调用已移除的 `gc.collect` 必须显式失败，不得当成空操作。

- 依据：`value.rs`（无 `ALLOCATED` / `GC_THRESHOLD` / `collect_cycles`）、`builtins.rs`（无 `gc.collect` 臂）、`checker.rs`（无 `"gc"` 命名空间）、`wang-aot/src/lib.rs` 与 `runtime_types.c`（无 `wang_gc_collect`）
- 约束 1：MUST NOT 重新引入隐藏的自动清扫阈值；无环回收只来自 `Rc` 强计数归零。
- 约束 2：后续若加回手动回收 API，必须先在本 spec 登记并落到 S1/S2 的弱引用/arena 方案，不得恢复 trial-deletion 标记清扫。

### Requirement: R6-benchmark — 性能可测量指标与基准工具 [partial]

已具备功能级回归：`examples/MemoryModel.wang` 提供可复现的 CLI 输出（可达对象字段数 + 无环容器长度）；旧三条环回收/可达保留/自动阈值测试随 R3/R5 收集器拆除而删除，替代回归为 `wang test . -j 8` 全量套件无崩溃、无 OOM（见 R6 基准口径）。

尚未具备：CI 基准、峰值堆内存统计 API、10 万次分配耗时基线。以下为待落地契约：

- 基准 SHALL 给出测量命令、样本次数与统计口径（中位数或均值），禁止写“性能优秀”等不可判定描述。
- 基准 SHALL 至少覆盖：无环分配/释放、双对象环、长链表、宽 Map、热更后旧对象释放。
- 在基准落地前，README 不得把 GC 写成“零成本”或“硬实时无停顿”。

#### Scenario: R6-benchmark 场景（目标，当前不成立）
- **Given** 基准程序循环 100000 次创建并丢弃双对象环，**When** 基准工具运行，**Then** 输出峰值堆内存（字节）、总耗时（ms）、收集次数与回收槽位数。

### Requirement: R7-ownership-roadmap — 所有权/arena 长期收敛 [planned]

`Rc<RefCell<..>>`（无收集器）MUST 定位为当前过渡实现，不是终点。长期由 [`../ownership-memory/spec.md`](../ownership-memory/spec.md) 的值类型、所有权/借用 + arena/heap 模型降低引用计数覆盖面；环引用在该模型落地前为设计内泄漏。

- 依据：MainAgent 产品需求（2026-12-06）；当前实现见 R2，环口径见 R3
- 约束 1：新增值类型 MUST 评估直接进入所有权/arena 路径，避免继续扩大引用计数覆盖面。
- 约束 2：本路线 MUST NOT 演进为全堆 tracing GC；目标是让大多数游戏热路径对象无需 GC。
- 约束 3：对外文档 MUST 区分“已实现：引用计数即时回收（环为设计内泄漏）”与“规划：所有权/arena、弱引用/环策略”，不得把后者写成已可用。

#### Scenario: R7-ownership-roadmap 场景（目标，当前不成立）
- **Given** 后续迭代引入新容器类型，**When** 落地评审，**Then** 优先归属 ownership-memory 的 arena/值类型方案；引用计数桥接仅限过渡期兼容。

### Requirement: Native temporary text after scalar reads

After a successful checked string comparison (`==`, `!=`, `<`, `<=`, `>`, `>=`) or a scalar string method (`Len`, `Contains`, `StartsWith`, `EndsWith`, `IndexOf`), the native backend MUST release each direct, freshly materialized string operand exactly once. Eligibility requires a checked string type, a direct text or non-destructive string addition producer, and a matching current-statement ownership entry. Release MUST follow the final read and MUST NOT depend on the truth of its result.

#### Scenario: A scalar does not retain its operands
- **WHEN** a comparison or search reads temporary operands and yields a boolean or integer, including a false result or a miss
- **THEN** it MUST preserve the scalar result and consume each eligible ownership entry once
- **AND** doubling a bounded workload that only adds such temporaries MUST increase allocation activity without increasing the final logical allocation-minus-free count

#### Scenario: A borrowed or indirect input is not a disposable temporary
- **WHEN** a local, parameter, field, view, function result or repeated reference participates in such a read
- **THEN** the backend MUST NOT infer ownership from string type, pointer equality or a previous use alone
- **AND** aliases and stored values MUST remain readable with their original contents after subsequent allocations
