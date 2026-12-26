# stdlib-sync — 语言原生并发原语（Mutex/RwLock/Semaphore/CondVar/Once/WaitGroup/Barrier/Atomic）

## Purpose

> 范围：内置包 `std.sync` 的签名、后端分层、内存序口径、超时与死锁边界、按目标区分的可用面。
> 实现：`crates/wang-core/src/builtins.rs`（解释器 Rust `std::sync`/原子量后端与全局表）、
> `crates/wang-core/src/builtin_packages.rs`（注册）、`crates/wang-core/stdlib/Sync.wang`（门面）；
> native：`crates/wang-aot/src/sync_runtime.c`、`crates/wang-aot/src/lib.rs`（opcode 100–133）、
> `crates/wang-aot/src/runtime_types.c`（信封桥接）。测试：`stdlib/tests/Sync.test.wang`。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-lock | Mutex / RwLock 互斥与超时获取 | [implemented]（解释器 + Cranelift native） |
| R2-sync | Semaphore / CondVar / Once / WaitGroup / Barrier | [implemented]（解释器 + Cranelift native） |
| R3-atomic | AtomicI64 / AtomicBool：load/store/add/sub/cas | [implemented]（解释器 + Cranelift native） |
| R4-order | 内存序档位接收与实际语义 | [implemented]，VM 与 Windows x64 按请求执行；不含 POSIX native 证明 |
| R5-timeout | 阻塞原语超时退出，不挂死进程 | [implemented] |
| R6-backend | 后端与平台分层 | [implemented]：解释器、Windows x64/Linux x86_64/macOS arm64 native 与平台矩阵 |
| R7-parallel | 并行迭代器 API 范围 | 不属于 `sync` 包契约（使用 `Task.Launch` + Channel/WaitGroup 手动分块） |

## Requirements

### Requirement: R1-lock — 互斥锁 / 读写锁 [implemented]

- `Mutex.lock(timeout_ms)` MUST 返回 `bool`：拿到为 `true`，超时为 `false`；
  `unlock()` MUST 释放。`Mutex` 不可重入：同线程重入 MUST 超时返回 `false`，不得挂死。
- `RwLock.read_lock/write_lock(timeout_ms)` 与 `read_unlock/write_unlock` MUST 提供
  读者并发、写者独占。已登记等待的写者 MUST 阻止新读者进入；超时 MUST 撤销登记。不承诺写者之间严格按先后排队。
- `timeout_ms <= 0` 为非阻塞尝试一次。

#### Scenario: R1-lock 场景

- **Given** 一把 `Mutex`，**When** 同线程再次 `lock(200)`，**Then** 返回 `false` 且在
  上界内返回，进程不挂死；随后 `unlock()` 释放。
- **Given** 8 个读者循环读、1 个写者申请写锁，**When** 压测，**Then** 写者在预算内
  拿到锁；报告写者最长等待毫秒数。

### Requirement: R2-sync — 会合与一次性原语 [implemented]

- `Semaphore.acquire(timeout_ms)` / `release(n)`：计数许可；超时尚未拿到返回 `false`。
- `CondVar.wait(mutex, timeout_ms)` MUST 原子释放互斥锁并在唤醒/超时后重取；被信号
  唤醒返回 `true`，超时返回 `false`；`signal` / `broadcast` 唤醒等待者。
- `Once.enter()` 仅首个调用方返回 `true`（调用方执行初始化体）；`done()` 报告是否完成。
- `WaitGroup.add(delta)` / `done()` / `wait(timeout_ms)`：计数归零放行；超时返回 `false`。
- `Barrier.wait(timeout_ms)`：第 `parties` 个到达者放行，返回 `0`；超时返回 `-1`。

#### Scenario: R2-sync 场景

- **Given** 3 个任务加入同一 `WaitGroup`，**When** 全部 `done()`，**Then** `wait` 返回 `true`。
- **Given** `Barrier(3)`，**When** 三个任务依次到达，**Then** 三方均以 `0` 放行；
  超时分支返回 `-1` 而非挂死。

### Requirement: R3-atomic — 原子量 [implemented]

- `AtomicI64`：`load(order) -> int64`、`store(v, order)`、`add(delta, order) -> 旧值`、
  `sub(delta, order) -> 旧值`、`cas(expected, desired, order) -> bool`。
- `AtomicBool`：`load` / `store` / `cas(expected, desired, order) -> bool`。
- `add` / `sub` MUST 为 fetch-add / fetch-sub，返回修改前旧值。

#### Scenario: R3-atomic 场景

- **Given** 初值 `0` 的 `AtomicI64`，**When** 执行 `store(5, "seq_cst")`、`add(3, "seq_cst")`、`sub(2, "seq_cst")`，**Then**
  依次可见值 `5 → 8 → 6`；`cas(6, 9, "seq_cst")` 成功，再按同样参数调用失败。
- **并发压测**：8 线程 × 100 万次 CAS 自增，最终值精确等于 8 000 000，连续 20 轮
  不漂移。分两档记录，不合成一句：
  - debug 缩减规模（已通过）：8 × 20 000 × 5 轮 = 800 000 次，两端零漂移。
  - release 缩减规模（已通过，release 基线）：release 解释器 8 × 100 000 × 5 轮 =
    4 000 000 次，0 mismatch，23119 ms，173017 ops/s。
  - release 完整规模（待补测）：8 × 100 万 × 20 轮 = 1.6 亿次，会话内未跑完；
    解释器完整规模超时未出结果，native 侧持续 CAS 挂起（待排查，不判为结果错误）。

### Requirement: R4-order — Atomic memory order

For int64 and bool atomics the VM and standalone Windows x64 runtime MUST apply the requested memory order, without silently replacing it. Invalid orders MUST return an `InvalidArgument` envelope before atomic access. The public wrapper MUST report that failure. Stronger machine instructions are allowed when required by the target.

#### Scenario: Exact input and operation types
- **WHEN** int64 or bool atomic hooks are checked
- **THEN** they require exact arity, a concrete string order, and signed or bool operands as appropriate. `"seq_cst"` is the default choice; the order argument is still explicit.
- **WHEN** valid strings are evaluated
- **THEN** names are exact and case-sensitive. Loads allow relaxed/acquire/seq_cst; stores allow relaxed/release/seq_cst; read-modify-write add/sub and CAS also allow acq_rel and accept all five.

#### Scenario: Release publication and matching acquire
- **WHEN** a concurrent worker stores a value then publishes through a release operation and a consumer observes the published value through an acquire read
- **THEN** the consumer observes the prior value on the source VM and Windows x64 standalone PE.

#### Scenario: Invalid and unknown orders
- **WHEN** a load uses release, a store uses acquire, or any atomic receives an unknown order including an empty string or a known name with extra bytes
- **THEN** it returns an InvalidArgument error; a subsequent valid read shows that the invalid call did not change the value.

#### Scenario: Strong CAS with every order
- **WHEN** a strong CAS is performed with any of the five supported orders
- **THEN** matching exchange stores the desired value and returns true; mismatch returns false without a write. CAS success uses the requested ordering. Failure uses relaxed for release, acquire for acq_rel, and the requested order otherwise.

### Requirement: R5-timeout — 超时退出 [implemented]

- 所有阻塞获取 / 等待 MUST 以 `timeout_ms` 为上界；超时返回失败（锁/信号量/条件变量/
  等待组 `false`，屏障 `-1`），**不得挂死进程**。
- 句柄非法 / 已释放返回 `InvalidState` 信封；门面 `expect_ok` 在 `ok == false` 时 panic。

#### Scenario: 等待超过指定上界

- **WHEN** 等待超过指定上界
- **THEN** 返回失败。

### Requirement: R6-backend — 后端与平台分层 [implemented]

- 解释器：原语落在进程内 Rust `std::sync` / 原子量；VM 仍协作调度，**不具备真实并行**，
  跨任务阻塞会合在固定 worker 池下属尽力而为；文档 MUST 显式标注该单线程语义。
- Windows x64 Cranelift：`sync_runtime.c` 用 Win32 `HANDLE`（互斥体 / 信号量 / 事件）保护对象，
  普通计数器沿用进程内门锁。int64/bool 原子使用自然对齐的 C11 原子单元，不经分配门锁执行。
  freestanding 资产按现有 MSVC 路径构建，原子操作不引入系统 DLL 或 CRT 的原子函数导入。
- Web/引擎目标按 [平台能力矩阵](../../docs/platform-capabilities.md) 采用单线程协作语义或通过宿主同步桥接；不能直接提供线程原语的目标必须显式屏蔽，不静默成功。

#### Scenario: 在协作式 VM 中使用同步原语

- **WHEN** 在协作式 VM 中使用同步原语
- **THEN** 不据此宣称支持真实并行。

### Requirement: R7-parallel — 并行迭代器范围说明

- `par_for(n, fn)` 与 `parallel(range)` 不是本包 API，也不作为计划承诺；真实扇出使用 `Task.Launch` + `Channel`/`WaitGroup` 手动分块，示例见 `docs/sync.md` §6 与 `examples/ParForManual.wang`。
- 文档或代码注释不得声称存在内置线程池并行迭代器。

**非目标**

- 不实现调度器 / 协程状态机 / 抢占式调度；`std.sync` 只保护共享状态。
- 不做 `RwLock` 严格公平队列；不提供超时以外的取消回调。
- 不把同步对象以值拷贝方式跨线程共享；跨线程仅传数值句柄。

#### Scenario: 检查并行分派支持范围

- **WHEN** 检查并行分派支持范围
- **THEN** 不声称 par_for 已落地，文档列出 `Task.Launch`/Channel 的替代写法。

### Requirement: R8-dispatch — 原生接线
Cranelift MUST 按参数顺序调用已实现的同步原语，原子量的内存序参数需正常求值并使用现行强序。

#### Scenario: CAS 和等待
- **WHEN** 执行原子计数与等待组回归
- **THEN** 计数和等待结果与解释器一致。

### Requirement: R9-barrier-rounds — 可复用屏障
解释器与 Windows x64 native MUST 在同一临界区登记到达者与轮次，只有本轮人数凑齐才放行。超时者必须撤销自己的登记，已完成轮次的通知不得放行下一轮。

#### Scenario: 连续超时后重新会合
- **WHEN** 两人屏障中同一任务单独执行两次零超时等待，随后两个任务一起等待
- **THEN** 前两次均返回 -1；随后双方均返回 0。

#### Scenario: 跨轮次复用
- **WHEN** 一轮成功后，单个参与者再次零超时等待
- **THEN** 返回 -1，不复用上一轮的唤醒。

### Requirement: R10-posix — Linux hosted 同步
Linux hosted native MUST 提供由线程安全句柄表管理的同步原语，按现有 100–133 接口返回信封，错误种类的句柄返回 InvalidState。等待超时按单调时钟计算；条件等待在释放锁和登记等待之间不得丢失信号，返回前重新获取锁。

#### Scenario: 超时与重用
- **WHEN** 屏障先有超时参与者，随后完成多轮正常会合，互斥锁持有者再次尝试加锁
- **THEN** 超时不污染后续轮次，非重入获取在期限内返回失败，等待组与条件变量仍可复用。

### Requirement: R11-notify — 条件通知隔离与数值边界
解释器、Windows x64 与 Linux hosted native MUST 只向已登记的等待者分发通知。signal 只唤醒一个，broadcast 唤醒当前全部；不得跨条件变量或保存到未来。AtomicI64 经 JSON 信封返回时 MUST 保留符号与全部 64 位。

#### Scenario: 等待、唤醒与重入
- **WHEN** 两个任务持同一把锁先后进入等待，主线程依次单唤醒、广播并在最后做一次空等待
- **THEN** 两次通知分别放行一人，等待返回时持有原锁；空等待超时。

#### Scenario: 原子量跨符号边界
- **WHEN** 有符号最大值执行 fetch-add(1) 再 fetch-sub(1)
- **THEN** 依次返回最大值和最小值，最终恢复最大值。

### Requirement: R12-wait-group — 可重复观察等待组的零计数
VM 与 Windows x64 独立程序对有效等待组的 `wait` MUST 在观察到零计数时返回 `true`，不得消耗完成信号。计数未归零且预算耗尽时 MUST 返回 `false`。写入由受支持的共享原语完成；在 `done` 前发布的写，对随后观察该轮归零的等待者可见。

#### Scenario: 新建、重复观察与再次使用
- **WHEN** 对新组或已归零的组重复执行 `wait(0)`
- **THEN** 每次均成功。上一轮使用者退出后再正向增加计数，`wait(0)` 立即失败，直至再次归零。

#### Scenario: 多个等待者与可见性
- **WHEN** 两个观察者围绕同一次归零调用有界等待，发布者在最后一次 `done` 前写入原子槽，且本轮结束后没有再次增加计数
- **THEN** 两个未超时的观察者都能成功并读到所发布的值，不要求它们先后进入等待的顺序。

#### Scenario: 有限等待与完整计数
- **WHEN** 正计数尚未归零，含仅高 32 位非零的情形
- **THEN** 非正超时只检查当前条件，正超时耗尽也返回失败；失败不改变计数。后续有效调整将计数降到零时，等待者可以重新观察到成功。
