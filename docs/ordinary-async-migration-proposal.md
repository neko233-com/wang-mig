# 普通 async 单向迁移：决策提案与仓库盘点

**状态：提案，非当前发布承诺。** 盘点基线为 `bc1e09e010e16a49c6a33e07b4baf511a419a6dd`；仅审读仓库，未运行新门禁。独立原型 `0c4e8bbe04bb5d47a98ddb2edb88213c1de9c923` 不应合入：它验证了 int32、终态和所有权，不是最终语言语法或 ABI。

> 更新：生产基线 `0c71460` 已迁移五个同步文件；当前剩余两个同步文件和 29 个续体夹具。优先按[逐文件切换账本与放行条件](ordinary-async-cutover.md)执行。下表保留历史范围，计数仅包含真实源码前缀。

## 决策

- 一次性迁移原来同步执行的 async 程序：需要同步就写 `fn`，删除无效的 `await`，保留原有求值顺序和阻塞点。正式语义切换后，没有同步 async 方言、隐式同步回退、按上下文猜测返回值或第二套启动 API。若阶段交付迫切需要开关，只允许一个明确标注删除条件的临时编译开关，不作为长期语言版本。
- 正式 `async fn f(...) -> T` 的函数体返回 T，普通 `f(args)` 求值一次实参、按现有作用域登记并返回 `Task<T>`；不在调用线程内执行函数体，不等待结果。已就绪任务可能并发完成，但从不以内联路径执行。可挂起的 `await task` 只对受检 Task 生效，返回名义 `TaskOutcome<T>` 的 `Ready(T)`、`Cancelled` 或 `Failed`。真正的 await 不产出 Pending；没有魔数、虚拟 T、隐式抛出或用 `Task.Join()` 阻塞替代。普通 `task.Join()` 保留显式同步布尔契约；新语义下 `await task.Join()` 的操作数是 bool，应被拒绝。
- **一个调度器、一个终态。** 结果在本体局部量清理和所有后代排空之后，由已经存在的终态门一次性冻结并投递。取消等待者会停止其后续；仅当等待者仍活着且被等待的任务取消时才投递 Cancelled。失败优先于取消；匹配子任务 Failed 不重置父作用域的聚合失败。业务失败可以是 Ready 里的应用值，不等同于任务 Failed。受检容量拒绝可以返回没有执行过本体的 Failed；连句柄都无法建立的分配错误仍由现有运行错误报告。
- **切换顺序。** 首先落地 Windows 上具名非泛型 int32 worker，加一个证明为同作用域中新建、不可逃逸的 typed child 的调用者；用现有固定槽、生成的清理边和 ready/ticket，验证挂起不占 worker。第二步覆盖 unit/状态等待、现有实际使用的多点、分支、循环和定时起始形态，把旧 `Task.LaunchResumable` 的用例迁到普通启动。若不能一次并行迁移，旧启动入口只暂保真实续体用例，明确以这 29 个夹具的等价替换为删除条件；绝不把它们改回阻塞。最后删掉普通 `await.sync` / `await.task.join.sync` 回退与临时门，更新词法/IR、工具和公开文档。旧源码归档已移除；现有 WBC `WANGWBC1` 归档须按新工具重建；在包加载处拒绝旧/未知魔数或标识而非重新解释。没有外部消费者的实测承诺。

## 可一对一迁移的同步源码：7 个文件 / 13 个声明 / 14 个 await

| 现有文件 | 改动与必须保住的证据 |
|---|---|
| `examples/Async.wang` | `Player.load`、`fetch_score`、`identity`、`main` 改 `fn`，删除 3 处前缀。建议把原演示移至 `examples/sync-calls.wang`，保留 `player = Neko, score = 427`；`async/await ok` 是旧冒烟标记，不再把同步示例称作 async。原 `examples/Async.wang` 留给真实 typed demo，同次更新门禁和文档预期。 |
| `examples/hotpatch/src/Main.wang` | 只删 main 的 async，无 await；保留 room 调用、hot generation、WBC 归档输出 `server room-42 generation=1` 与现有热重载。此例不能用 typed async 根替代。 |
| `tests/l01-keyword-contract.wang` | double/main 改 `fn`，直接执行 `double(go(20))`；保留 go、wang、上下文名字与 VM/默认 PE 精确 `42 / 43 / 44 / 15`。原关键字拒绝仍保留，用新的真实 async 例证明允许位置。 |
| `tests/typed-operators.test.wang` | nested_add/sync_score 改 `fn`，两个有序直接调用仍使 sync_score(40) == 42；保留原有窄值宽度、无符号及左右求值断言和 stdout。 |
| `tests/typed-task-await.test.wang` | 两个 @test 改 `fn`。保留 `counted(task).Join()`、`counted(task).Await()`、`Task.Join(counted(task))` 各只求值一次；List.Join 和用户 Join 仍各自按正常调用。测试名改为同步契约，不再声称这些调用会挂起。 |
| `tests/task-join-boundary.test.wang` | 仅取消测试 worker 改 `fn`，移除实例/静态两处 await；保持三个显式阻塞形态、先取消参数、后续操作数不运行、目标 pending/已终态、活等待者收到被取消目标 false。 |
| `crates/wang-cli/tests/support/task_join_boundary.wang` | worker 改 `fn`、直接 Join；`fallible_task_parity.rs::cancelled_await_never_delivers_a_join_result_to_later_operands` 可改名但必须保留 VM/PE 退出 0、空 stderr、`false / true / false / true` 以及 Arc 基线。同步更新 `scripts/verify-aot.ps1` 的描述。 |

其余 **29 个文件 / 42 个声明 / 109 个等待点** 都是真续体资料：`crates/wang-cli/tests/support/resumable_*.wang`（27）、`task_after_ms.wang`、`task_after_ms_dynamic.wang`。要按当前含义迁移，而非机械删词：.Join/.Await/静态 Join、挂起图和循环控制、定时器产生、作用域、竞争、Arc 清理、容量/排空。 `crates/wang-core/stdlib/io.wang`、`server.wang` 的命中只是注释，改说明而非调度代码。仓库外调用方未盘点。

## 后续针对性验收（本提案未执行）

- `crates/wang-core/tests/language.rs::async_await_evaluates_in_order` 的旧字符串改同步调用，保持 `value=42`。`crates/wang-cli/tests/foundation.rs::ir_shows_folding_without_evaluating_partial_or_lazy_expressions` 改普通有序调用见证；`ir_projects_only_nominal_task_join_awaits` 改真正 typed Start/Suspend/Terminal 的 IR 与非 Task 操作数拒绝。不能借迁移删掉 const/除零/短路、名义类型和 receiver 单求值断言。
- 审查 Rust 内嵌源，而非替换所有 Rust 代码：`checked_assertion_exits.rs`、`resumable_task_parity.rs`、`wang-core/src/scheduler.rs` 的实际挂起证明随其 worker 迁移；`wang-core/tests/fallible_checked_statements.rs` 用普通标量/方法作新负例；effects、explicit_var、inline sums、FFI/Span、命名枚举和泛型对 async 的禁止测试继续检查相同拒绝边界。保留 `keyword_contract.rs::keyword_misuse_is_rejected_identically_before_execution_or_native_codegen`。
- 以后按影响区运行 `wang test tests/typed-operators.test.wang --strict`、`tests/typed-task-await.test.wang`、`tests/task-join-boundary.test.wang` 的 VM 和 `--native --strict` 对拍，及 `cargo test -p wang-cli --test keyword_contract|foundation|fallible_task_parity` 各目标。WBC 归档/热更用 `wang build-lib examples/hotpatch -o build/hotpatch.wanglib`、冷 `wang run` 和 watch 冒烟；新 typed 样例必须观察门控期间无 worker lease、精确终态/负例、源码/WBC 归档/新鲜默认 PE 一致。
- 更新生效中的 `openspec/specs/async-await/spec.md` R1–R3、R7 和实验条款，`docs/language-reference.md`、`docs/developer-gates.md`、`docs/resumable-task-join.md`；旧验证记录保留为历史，不用新结论覆盖旧证据。N06 的锁、原子、屏障/等待组门禁与 C02 的通用 async/I/O/单线程宿主仍分开。Rust 编译器、VM 和底层调度器不自举；Wang 写上层示例与组合工具。

复核盘点：`git grep -n -E 'async[[:space:]]+fn|(^|[^[:alnum:]_])await([^[:alnum:]_]|$)' bc1e09e -- '*.wang'`（剔除注释/字符串，按文件分类）并对 `crates/wang-{cli,core}/tests/*.rs` 与 `crates/wang-core/src/scheduler.rs` 的内嵌 Wang 片段单独审读。
