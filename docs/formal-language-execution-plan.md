# 正式语言缺口执行顺序（2026-12-20）

范围：除长稳（72h/168h soak、1000 次热更等）外的全部正式语言缺口。
约束：`main` 共享工作树；分阶段 commit + push；无 legacy 包袱；不假签收；不要求外部真机/付费设备；本机/Kiri/Simulator/Emulator 可复现即验收，只有凭据缺失时记录可选项。
判定基线：`PLAN.md` §2 契约表 + §8 G1–G4 + §5 H01/H02。

## 执行顺序（按可落地收益排序）

### B1 · P0 memory（先判定/落地）
1. `Weak<Class>.Upgrade` / `Option<Arc<Class>>`：
   - 现状判定：checker 在 `crates/wang-core/src/checker.rs` 的 `Type::Weak(inner).Upgrade` 只放行 `Weak<int64>`，其余报 `E_WEAK_UPGRADE_PAYLOAD`；`checker/sum.rs` 的 Option/Result 只支持标量载荷或 `RcOptionI64`，没有 class/句柄载荷。运行时 `Value::WeakArc.Upgrade` 已能返回 `Value::LocalRcOption::Shared`，缺的是 checker 类型与 Option 布局/传播/诊断。
   - 落地切分：先 `Option<Rc<Class>>`（本地类句柄）→ 再 `Weak<Class>`/`Weak<arc Class>` Upgrade → `Option<Arc<Class>>`；每步覆盖 live/expired、clone/downgrade、counts、跨函数返回、VM 与 native 对拍。
2. class 级默认 borrow/move：
   - 现状判定：ownership 已默认 Relaxed，但有 `E_BORROW_*` / `E_MOVE_USE` / `E_VAR_OWNER` 门禁（`crates/wang-core/src/ownership.rs`）；需核对 class 字段/参数/返回的默认 move/borrow 判定和错误码，补齐正反例。
3. 别名/async 竞争边界：
   - 现状判定：`E_UNSYNCED_SHARED_WRITE` 覆盖直接全局写；间接别名、async 协程跨界仍是文档边界（`PLAN.md` P0 memory-order 行）。
   - 落地切分：补齐别名写、跨 await 视图/共享写拒绝用例；必要时收紧 checker/async_view + shared_write。
- 关闭条件：上述三类正反例在 VM + native（Linux x64 可跑；Windows 用现有设备时补）通过；更新 `PLAN.md` P0 memory 状态，不把未实跑项写成已签收。

### B2 · P0 errors
1. `Result<string/bytes>` 非 Copy 载荷：已闭合。新增 `InlineSum` 的 OwnedStr/OwnedBytes 与 `SumCarrier::OwnedResult`；VM 使用 `Value::OwnedResult`，AOT 使用 refcounted `WangResultBox`（`wang_result_*` runtime）并接入构造/match/`Result.Try`/组合子；`Fs.read_text_try`/`try_read_text_result` 返回 `Result<string,int32>`；`tests/ErrorsStringResult.test.wang` VM+native 4/4。
2. 闭包组合子：检查一等函数/闭包捕获现状（当前函数引用为主），只补能落地的类型检查/执行覆盖；匿名闭包若涉及 runtime 大改，单列后续。
3. 网络读写迁移：`Net`/`Fs` 的 Result 化 API 对齐（已有 `Net.TryTcpConnect`、`Fs.try_*` 基础），补读写返回 Result 的一致错误码与 VM/native 对拍。
4. 早返回清理 + 结构化诊断：`Result.Try` 与早返回路径的 drop/释放、AOT file:line（本轮已落 `caa7afb` 的 native trap file:line 基础）统一到 VM/native。
- 关闭条件：`Errors*Result`、`Result*`、`Fs`/`Net` Result 回归 VM+native 通过；PLAN P0 errors 行更新。

### B3 · tasks / async
1. 类型化 Task：现有 `Task<int32>`/部分 `Task<int64>` 受限子集；补 `Task<Class>` 或 `TaskResult` 类型覆盖可行性判定。
2. 任务组/超时/取消交错：`TaskScopedTree`、`TaskTerminalState`、`TaskResourceCleanup`、`Timeout`/`Cancel` 交叉场景；验证等待不占 worker。
3. 失败资源释放：提交前拒绝、入队后取消、父子排空、失败终态先后；对应 openspec `design-owned-task-invocation-handoff`、`plan-checked-task-terminal-failure`。
4. 观察者/调度引用回收：对应 `openspec/changes/design-task-observer-retention/tasks.md`；task observer/scheduler Arc 引用分离后的安全回收（当前 PLAN P0 tasks 行明确“目前未实现这些回收”）。
- 关闭条件：Task 相关 VM/native 回归 + Rust 定向测试全绿；未实跑平台标注。

### B4 · 热更 / D07 / D08
1. 在途帧安全切换：现有受检 VM 热切换/事务证据；补“帧内旧代仍在执行、切换后新帧用新代、旧代回收”的并发安全点测试。
2. 更细粒度：按函数级替换的可行边界判定（当前整包/状态保留为主；函数级需 ir/symbol/lifetime 证明，先出判定与最小切片）。
3. 旧代回收：旧函数/旧模块/旧状态释放后可观察计数归零。
4. 生产信任/签名/防降级/恢复：D07 已有局部 Windows SDK/内存测试；缺生产可信提供者、stock CLI/游戏入口完整闭环、跨进程防降级与恢复；Linux 只做可落地的本地信任样本，Windows 用现有设备补。
5. 模块级增量构建 + 真实 HTTPS 包源：D08 目前只有小样本/模拟偏移；真实 HTTPS 包源需要证书/网络环境，先判定并落本地信任源 + 拒绝降级样本，生产 CDN 标注 blocked。
- 关闭条件：按 D07/D08 清单逐项；不把局部样本写成整体签收。

### B5 · AOT / FFI / 数值边界
1. AOT 覆盖缺口：对 `crates/wang-aot/src/lib.rs` 中明确拒绝的路径建清单，优先补类型化 Task、Result/错误边、闭包/反射能力；每项加 VM/native 对拍。
2. 任意 FFI 边界：`docs/ffi.md`/`crates/wang-aot/src/ffi*`：核对参数/返回/布局/生存期/调用约定/未绑定 extern 拒绝，不支持的 ABI 明确拒绝不伪造 0。
3. 浮点确定性/边界全量核对：`docs/numeric-failure-edges.md` + `tests/Numbers*`；对照 -0/NaN/次正规/溢出/舍入/FMA/归约，VM/native 双端金向量。

### B6 · 发布门槛（跳过长稳）
1. G1–G4 全量对拍：G1 解释器串/并行 vs native 同语料正/边/负例；G2 hello/class/tour/gc/interface/coroutine/logging/模块/库/错误；G3 失败可定位不崩溃不挂死；G4 冻结黄金样本/version/CLI/锁/包/ABI，旧格式检查期明示拒绝并保活状态。
2. 10 万级 parser/checker/fuzz 输入：生成可复现语料/runner；阈值与 crash/hang 计数入库；不造大文件。
3. 性能门槛：按现有 bench 记录阈值与回归对比。
4. Windows 正式门禁：优先用现有 Windows 设备；不可用则 blocked。
5. Linux x64 H01 static musl + H02 超饱和压力：H01 需 static musl 工具链；H02 需 cgroup 限定与可持续基线；Kiri/Docker 环境可用时实跑，否则记录 blocked。
6. MSI 安装/升级/回滚：需 Windows + MSI 工具链；Linux 仅能做输入预检。
7. 项目级 LSP/编辑器能力、双语文档/站点/发布资产/版本兼容策略：按现有 `docs/`、`site`、CLI 补齐可验证项。

## 当前批次（B1）状态
- B1 已完成（2026-12-20，Linux x64 VM+native）：
  1. `Option<Rc<Class>>` / `Weak<Class>.Upgrade` / `Weak.New()`：checker 增加 `Type::RcOption`，sum/内置方法/IR/VM/AOT 全链路支持；`b.Get().a = a.Downgrade()` 类字段 reassign 与 AOT 释放旧槽位已支持。
  2. class 级默认 borrow/move：ownership 默认 Strict，`--no-ownership` 才关闭；借用返回/存储、alias move-use、字段写默认拒绝。
  3. 别名/async 边界：间接列表别名写入仍被 `E_BORROW_WRITE` 拒绝；任务捕获 class 被 `E_TASK_CAPTURE_UNSAFE` 拒绝；class/memview 载体、`Rc<Class>`、`Option<Rc<Class>>` 不得跨 await。
- `Arc<Class>` 仍拒绝：跨线程纯数据 `Shared` 边界不允许 class 对象；本地强弱环使用 `Rc<Class>` 闭合。
- 验证：`weak_class_ring_limit` 8/8、`ownership_mode_boundary` 6/6、`async_view_boundary` 6/6、`f2_borrowed_returns` 3/3、`readonly_borrow` 1/1、`errors_native_location` 5/5；`WeakClassUpgrade.test.wang` 3/3 VM+native。
- B2 已落地（2026-12-20，commit 590b0e4 / 97493d8，Linux x64 VM+native）：
  1. `Result<string,int32>` / `Result<byte[],int32>` / `Result<int32,string>` owned payload：VM `Value::OwnedResult`，AOT refcounted `WangResultBox`（`wang_result_*`），构造/match/`Result.Try`/`IsOk/IsErr/UnwrapOr/ErrorOr` 全链路；`Fs.read_text_try` / `try_read_text_result`。
  2. 回归：`tests/ErrorsStringResult.test.wang` VM 4/4、native 4/4；`f2_inline_result` 6/6、`f2_scalar_sums` 4/4、`f2_wide_result` 5/5、`wang-aot --lib result` 16/16、`f5_query_diagnostics` 4/4。
  3. 已完成：`Result.Map`/`MapErr`/`AndThen`/`OrElse` 命名函数引用回调、Net 其余读写 Result 化（`TryTcpSend/TryTcpRecv/TryTcpExchange`）；未完成：匿名闭包捕获模型、string/bytes owned 载荷回调组合子。
- B3/B5/B6 本轮已复验：`numeric_failure_edges` 6/6、`scoped_task_contract` 8/8、`hot_transactions` 3/3、`hotswap` 2/2、`resumable_task_parity` 5/5、`archive_interface` 27/27；`input_robustness mutation_campaign` 100000 rounds（21.13s，0 crash/hang）通过。`Task<Class>` 类型化任务、闭包、Windows/MSI、H01 static musl、H02 Kiri 超饱和、真实 HTTPS 包源、真机 GPU / macOS / iOS / Android 仍未实现或环境 blocked。
- 下一批：B3/B4/B5/B6 中可在当前 Linux 环境落地的代码项；外部平台项保持 blocked。

### 本轮（2026-12-21，Linux x64）补充证据
- B5/B6 AOT 对拍：修复 AOT task panic 混入顶层 `[E_TRAP_*] file:line` 导致的 VM/native 输出不一致；`scripts/verify-aot.ps1` 27 个样本 + 32 个 worker 全通过（`build/ci/verify-aot.out`），覆盖 G1/G2 常见语料、scoped fallible/cancel/join/numeric/index。
- 定向回归：`scoped_task_contract` 8/8、`task_executor_parity` 2/2、`hot_transactions` 4/4、`hotswap` 2/2、`numeric_failure_edges` 6/6、`capability_ffi_gate` 7/7、`f4_hot_publication` 2/2、`hot_handle_reload` 3/3、`hot_entry_recovery` 2/2、`hot_pod_state` 1/1；CLI `archive_interface` 27/27、`resumable_task_parity` 5/5 及相关任务测试通过；`wang-aot` `class_weak_option_uses_one_private_handle_without_wrapper` 1/1。
- B6 可验门禁：`verify-conformance.ps1` VM `-j 1/-j 4` 各 **51968 passed**；native `-j 1` **51968 passed**、`-j 4` **51968 passed**（`build/ci/verify-conformance-full.out`）；`generate-conformance.ps1 -Check` 83 groups/51968 cases；`check-readmes.ps1` 通过 14 editions/182 switches；`check-capability-docs.ps1` 修正契约数 24 后通过（memory scope 与实际 Strict 默认一致）。
- 全量测试目录：`wang test tests --strict -j 4` VM **52409 passed / 0 failed**；`--native --strict -j 4` **52395 passed / 0 failed / 6 unsupported**（6 项为 `packed float32 lists require a checked synchronous Win64 frame`，Linux 平台不支持，不冒充通过）。hot/archive 定向套件 20 个测试二进制全部通过（Linux 上 Windows cfg 组为 0 tests）。
- 仍未完成（不计通过）：B3 `Task<Class>` 类型化任务与任务观察者/调度引用回收；B4 热更 D07/D08；B5 任意 FFI 边界与浮点全量金向量；B6 Windows 正式门禁/MSI、H02 Kiri 超饱和、真机 GPU、macOS/iOS/Android、真实 HTTPS 包源。按用户口径取消 Wang 的 static musl 概念门禁；物理真机/商店签名也不作为门禁，本机/Kiri/模拟器证据即可。

## 不签收/阻塞口径
- 未实跑的外部项（Windows 原生/MSI、macOS、真机 GPU、iOS/Android、Kiri cgroup2、真实 HTTPS/CDN、72h/168h soak、1000 次热更）保持 blocked/planned，不算通过。