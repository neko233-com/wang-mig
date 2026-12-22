# 普通 async 单向切换：源码账本与放行条件

**实施计划，不是当前可用语义。** 按生产基线 `0c71460` 复核。独立 int32 实验的源码、历史冷归档和默认 PE 样例一致（旧源码归档已移除；当前为 `WANGWBC1` WBC 容器），只说明该窄路径能运行，不足以切换默认。历史盘点见[原提案](ordinary-async-migration-proposal.md)；本页接替其中的待迁清单。

## 只留一条公开规则

- `async fn f(...) -> T` 的函数体返回 T；普通 `f(args)` 从左到右各求值一次，挂到当前作用域并排队，返回 `Task<T>`。没有当前作用域时登记为根任务。不内联、不按期望类型选同步路径。同步工作写 `fn`。最终删除 `Task.LaunchResumable`；既有 `Task.Launch*` 只接同步 worker，不再作为 async 的另一种启动方式。
- `await task` 只用于可挂起函数，交付名义 `TaskOutcome<T>`：`Ready(v)`、`Cancelled()`、`Failed()`。无返回值的任务用现有 `Task` 表示 unit 特化，对应 `Ready()`。没有 Pending、伪造值或自动布尔转换。显式 `Join()` 仍是同步 bool；禁止 `await task.Join()`。旧前缀等待须改成直接等待任务，确实只需成功位的地方再显式匹配三态。
- 等待者自身取消即停止后续；被等待者取消才向活等待者交付 Cancelled。清理局部值、排空子树后仅发布一次，失败优先于取消，匹配 Failed 不能抹掉父作用域的聚合失败。挂起不占 worker。拒绝无法证明的形态，不回退到阻塞或旧解释器。

## 可先准备的同步迁移

[之前的五个文件](../openspec/changes/migrate-synchronous-wang-callers/design.md)已去掉 7 个声明和 6 个前缀。剩下 **2 个文件、6 个声明、8 个前缀**。现在可在隔离树准备，替代用例与原断言同批切换：

| 文件 | 迁移与不可丢的证据 |
|---|---|
| [examples/Async.wang](../examples/Async.wang) | `Player.load`、`identity`、`fetch_score`、`main` 改同步，去掉 3 个真实前缀，移至同步示例，保留 `player = Neko, score = 427`。原路径换成真挂起示例；同步更新语言参考 §13 和开发门禁，不再拿旧 `async/await ok` 证明异步。 |
| [tests/typed-task-await.test.wang](../tests/typed-task-await.test.wang) | 两个 `@test` 改同步，去掉 5 个前缀，保留 counted 的实例 Join、实例 Await、静态 Join 各执行一次且 reads=3，集合 Join 得到 left/right、自定义 Join 得到 27。同步改 [foundation.rs](../crates/wang-cli/tests/foundation.rs) 的函数名和 IR 断言：普通调用无 await 指令，另用真异步样例断言启动、挂起与终态。 |

## 必须先补实现的 29 个续体夹具

[源码目录](../crates/wang-cli/tests/support/)下，表中使用稳定的逻辑用例 ID；物理文件名把 ID 的各段合为 PascalCase 并追加 `.wang`。箭头左边是**实际调用函数**，右边是 worker，`*N` 为同一调用关系的源码出现次数。启动/等待是静态位置，不是运行次数。**42 个 worker、57 处启动、109 处等待**：实例 Join 92、实例 Await 7、静态 Join 10（含 2 个 match 选择器）。40 处由 main 启动，17 处来自其他函数。按 A→F 逐组替换；每行是应保留的观测，不是已通过的结论。

| 批 | 文件 | 调用者>worker | 启动/等待 | 必须保留 |
|---|---|---|---:|---|
| A | `resumable_task_join` | `main>waiter*3, main>static_waiter*3, main>alias_waiter, main>scalar_waiter` | 8/4 | pending、已就绪、取消、失败、链式依赖、标量与 Arc 捕获、除零清理 |
| A | `resumable_task_workers` | `main>dormant` | 1/1 | 128 个休眠帧不增等待线程，取消不跑尾段 |
| A | `resumable_task_race` | `main>waiter` | 1/1 | 100 轮就绪与取消竞争，至多交付一次 |
| A | `resumable_task_limit_drain` | `main>dropped_handle*3` | 3/1 | 256 帧、超额失败、取消回收后可再入队、退出排空 |
| B | `resumable_task_two_joins` | `main>work*5, main>partial, main>final_trap, main>drain_two` | 8/8 | 两种就绪顺序、相同目标、跨点失败不执行后续操作数、退出排空 |
| B | `resumable_task_two_race` | `main>waiter` | 1/2 | 第二次交付与取消竞争，Arc 回基线 |
| B | `resumable_task_two_workers` | `main>middle` | 1/2 | 两个休眠窗口均释放 worker，取消后不执行第二段 |
| B | `resumable_task_chain` | `drive>chain, main>spill_failure*2` | 3/6 | 三次恢复不重放，两个失败阶段只释放已初始化槽 |
| B | `resumable_task_chain_workers` | `main>parked` | 1/3 | 三个独立休眠窗口与末次释放 |
| B | `resumable_task_sequence_limit` | `main>maximum` | 1/8 | 同目标八次等待，跨点保存五个数，最后输出 39 |
| C | `resumable_task_scope` | `parent>suspended, resumed_parent>nested_panic, failure_tree>resumed_parent, ancestor_parent>constrained, drain_parent>drain_leaf, drain_scope>drain_parent` | 6/7 | 父/令牌取消、兄弟隔离、嵌套失败、祖先环、退出排空 |
| C | `resumable_task_scope_race` | `parent>continuation` | 1/1 | 通道转交任务后 100 轮作用域取消竞争 |
| D | `resumable_task_branch` | `drive>run` | 1/4 | 条件一次，单臂等待，收敛后外层 Arc 仍有效 |
| D | `resumable_task_branch_workers` | `main>branch` | 1/4 | 只等待所选臂和汇合目标，停放时无额外 worker |
| D | `resumable_task_branch_scope_race` | `parent>branch` | 1/4 | 通道交接、分支选择和继承取消竞争 |
| D | `resumable_task_graph` | `drive>chain` | 1/8 | 两次独立决策、重复等待、生命周期跨汇合点 |
| D | `resumable_task_graph_workers` | `main>graph` | 1/7 | 两组所选目标与最终目标分别停放 |
| D | `resumable_task_nested_graph` | `drive>nested` | 1/8 | 嵌套作用域、同名遮蔽、臂内失败及局部清理 |
| D | `resumable_task_nested_workers` | `main>nested` | 1/7 | 外层和内层各选一次，汇合无重放 |
| E | `resumable_task_counted_loop` | `drive>counted` | 1/3 | 8 次有界回边，恢复外层同名变量，逐轮清理 |
| E | `resumable_task_guarded_break` | `drive>work` | 1/3 | 受检 break 跳过余下迭代，保留退出等待 |
| E | `resumable_task_accumulator` | `drive>tally` | 1/3 | uint8 累积写回顺序、break 和除零边 |
| E | `resumable_task_loop_workers` | `main>counted` | 1/3 | 回边与提前退出均不重跑前段，累积为 3 |
| E | `resumable_task_alternating_workers` | `main>alternate` | 1/3 | L/R/L/R，两个目标必须可区分 |
| E | `resumable_task_scheduled_workers` | `parent>scheduled, main>scheduled` | 2/3 | R/R/L/L，保留父取消及排空，不能退化为奇偶选择 |
| F | `task_after_ms` | `main>deadline_success*2, main>deadline_cancelled` | 3/2 | 零延时、正常到期、取消及末个无句柄计时器排空 |
| F | `task_after_ms_dynamic` | `main>observe_failure` | 1/1 | 动态参数求值一次，超界得到 Failed 和原因码 1 |
| F | `resumable_local_deadline` | `main>activate*3` | 3/1 | 局部计时器只创建一次，保留前奏、捕获和失败 |
| F | `resumable_local_deadline_workers` | `scene>activate` | 1/1 | 父取消清理计时器和帧，尾段无副作用 |

## 四个不能用“能编译”替代的检查

1. **通道交接。** 45 处 let 之外有 4 处直接 `Send(worker(...))`（scope 两处及两个 scope_race 各一处）。任务只创建一次。发送、接收和取消前后，接收端操作同一任务；作用域仍属原父，不能因转交而提前结束。还要覆盖先 let 再发送。
2. **丢弃句柄。** 另 8 处是独立语句。允许丢弃 unit 观察句柄，不等于分离任务；禁止悄悄丢弃带值结果。验证容量拒绝不执行本体、取消归还槽、调用者返回后仍排空、捕获引用回基线。
3. **恢复后再启动。** `resumed_parent` 的 nested_panic 和 `drain_parent` 的 drain_leaf 都在恢复体内启动。恢复一次只派生一次，先清理后发布；父等待整棵子树，失败不取消无关兄弟。
4. **祖先环。** constrained 中旧 `await ancestor.Await()` 得 false，并不表示祖先失败。先保留同步 Join 对已识别祖先立即返回 false 的独立断言，再验证新 await 在登记依赖前显式拒绝环且无悬挂票据。不得伪造 Cancelled/Failed，也不得拿阻塞 Join 代替挂起。两项均通过前不得划掉原用例。

## 类型扩展、默认切换与回退

1. 先固化 int32 极值和三态，再补 unit 与状态任务，支持同种句柄在**不同**等待点被观察；同一次交付只能消费一次。A 解开“仅 main、立即 await”限制并验证现有四槽标量/通道/整数 Arc 捕获；B 支持最多 8 个等待点和 12 个保存槽；C 处理转交与嵌套；D 做条件和词法汇合；E 做有界回边与受检选择；F 接入计时器。每批只验受影响组。
2. 默认切换只承诺已验证的 unit 与 int32 结果，不要求先完成全部泛型。后续值类型按 bool → 其余固定宽度整数 → 浮点 → 有界值记录递进，各自验证表示、边界、清理和两端一致。所有权负载、多观察者复制/移动策略、跨模块泛型和通用 I/O 单独立约，未证明就拒绝，不把 int32 的私有打包布局外推为 ABI。
3. **一次切默认。** 上述同步替换与 A–F 均须在 Windows 源码 VM、重新生成并冷读的归档、默认 Win64 PE 验证输出、失败、清理与排空；worker 类用现有受控脚本观测挂起期间的线程，不直接运行等待外部信号的样例。同步迁移 Rust 内嵌源码及反例（language、foundation、resumable_task_parity、fallible_checked_statements、scheduler、async_result_contract 和 IR 的 async_call），保留短路、数字宽度和错误定位断言。更新 IR、三套编辑器、文档与能力查询后，同批删除旧启动、同步 await 指令和临时编译门。仅通过 int32 或 29 个源码检查都不能切默认。
4. **只读匹配的归档。** 当前生产 `WANGWBC1` / `wanglib/1` WBC 与隔离实验标识不互读；正式切换需要新的未占用语义标识（冻结前核号），即使只有同步源码也不猜兼容。冷启动、嵌入及热替换在安装前拒绝缺失、未知或不匹配的标识；匹配后仍核验目标、ABI/完整性和依赖，WBC 编译期已检查源码不再做端上二次重检。拒绝替换须保留旧项目；不移植活动帧。
5. **回退按整套工具链。** 保留切换前源码和匹配的编译器、运行时、归档。先停新任务并按旧约定排空，再回到同一代整套产物或从对应源码用 `wang build-lib` 重建。不得改写包头、跨版本复用帧或保留双语义运行时。

[仅复核源码清单](../openspec/changes/plan-ordinary-async-cutover/verification.md)；该审计不启动程序，也不代替行为验证。
