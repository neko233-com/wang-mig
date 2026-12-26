# Wang 基础契约与验收矩阵

这是现行设计，不是已经实现的功能表。**约定从第一天成立；实现必须有证据。** [规范](../openspec/specs/foundation/spec.md) 约束最小可验证部分；[计划](../PLAN.md) 定义升级为完整支持的先后次序。用 `wang capabilities --json` 读取本版本编译器的边界，不把它当本机硬件探测或发布证明。

## 五条设计原则

1. 统一语义：检查器和解释器为现有基准，不让不同后端自行发明语义。
2. 统一内存模型：值复制、引用共享、所有权转移、借用范围必须可区分。
3. 共享核心运行时：先统一数据与原语契约，再逐域收敛实现，禁止多套标准库。
4. 可见成本：装箱、分配、阻塞、异常退出、非确定性须可分析；声明约束后无法证明就拒绝。
5. Agent 可验证：每项能力都给机器接口、负例、版本、权限和结果证据。

## 必要与加分分类

按语言本体标准区分必要项与加分项；必要项必须全部真实签收，加分项不阻塞语言核心，只保持既有功能与测试不回归。

| 分类 | 契约 | 判定 |
|---|---|---|
| 必要（P0，21 项） | `types`、`memory`、`layout`、`ir`、`generics`、`nullability`、`errors`、`memory-order`、`runtime`、`reload`、`numbers`、`abi`、`modules`、`strings`、`containers`、`simd`、`views`、`determinism`、`tasks`、`schema`、`capabilities` | 类型系统、内存/借用、布局与 ABI、IR/代码生成、泛型、可空性、错误处理、内存序/并发、共享运行时、热更、数值语义、容器/视图、确定性、任务、模块/字符串/schema、能力权限；全部是语言或运行时核心契约。 |
| 加分（P1，3 项，已完成保留） | `const-eval`、`incremental`、`observability` | 编译优化、增量缓存与可观测性工具；已实现的证据保留，不阻塞必要项，不回归即可。 |

`agent` 工具面已移出语言契约（不计入 24 项语言契约）：C ABI 导出等并非语言本体需要，原有只读 CLI 命令与测试保留但不新增；用 Wang 开发 Agent 的库归独立仓库/后续项目 `adk-wang`，不在语言仓实现。

## 24 项语言契约决策

P0 表示锁定设计并优先实现最小闭环，不表示已经达到生产可用。P1 不得破坏任何 P0。每行“退出条件”均是完成整个领域的要求，不是当前测试报告。

| 级别 / 契约 | 规则 | 当前实现及边界 | 退出条件 |
|---|---|---|---|
| P0 · 强类型与身份 `types` | 静态类型保留到执行入口；查找短名冲突必须报歧义，禁止以 Display 做缓存键。 | [已验] mN::Name 跨模块隔离；结构化 Type::key 递归保留类别和限定名，真实 VM 对象携带限定 key，不把 Display 当身份或缓存键。`nominal_module_isolation` 3 例、`generic_class_symbol_privacy`、`dynamic_reflection_identity` 及既有反射、CLI 短名歧义用例全绿。 | 同名跨模块嵌套类型不碰撞；去除剩余动态擦除漏洞。 |
| P0 · 内存模型 `memory` | 值复制，引用共享受限；禁止悬垂、双释、跨线程裸引用、过期 Arena；无法证明拒绝。 | [已验] 显式 Rc/Arc/Weak、Arena；ownership 默认 Strict（`--no-ownership` 显式关闭，`--ownership` 兼容），默认拒绝 `E_BORROW_WRITE`/`E_MOVE_USE`/`E_BORROW_ESCAPE` 及 `E_ARENA_ENDED`/`E_ARENA_ESCAPE`/`E_TASK_CAPTURE_UNSAFE`/`E_UNSYNCED_SHARED_WRITE`；`Option<Rc<Class>>`/`Weak<Class>.Upgrade()`/`Weak.New()` 支持 class 强弱互持环，VM 与 Linux native 双端（`WeakClassUpgrade` 3/3、`weak_class_ring_limit` 8、`ownership_mode_boundary` 6、`async_view_boundary` 6）；活环 Upgrade 得同一对象，强边释放后 Upgrade 返回 None、StrongCount 归零、弱边不阻回收。限制：`Option<Rc<Class>>` 字段/全局/async 帧/List 元素所有权读写在 native AOT retain/release（`RcOptionFieldStorage`/`RcOptionGlobalStorage`/`RcOptionAsyncFrame`/`RcOptionListElement` VM+Linux native 双端 StrongCount 平衡）；`Option<Rc<Class>>`/`Weak.Upgrade()` 放行局部、普通参数、返回值、泛型/注解/async 签名、class 字段、模块全局、List 元素，保留 `E_OPTION_CONTEXT` 拒绝 extern/entry-main 签名与固定数组内联标量槽位（`rcoption_storage_boundary` 13 例：4 拒/9 放）；`@ThreadSafe` 标注冻结记录（字段全 send-safe、禁止写 self 字段）时 `Arc<@ThreadSafe>` 可跨线程捕获，未标注 `Arc<Class>`/不安全字段仍在捕获点 `E_TASK_CAPTURE_UNSAFE`，方法写字段 `E_THREAD_SAFE_MUTATION`（`thread_safe_class_captures` 7 例、`F2ThreadSafeClassCapture` VM+Linux native 双绿）；Windows x64 自链接经 macOS/Linux 交叉构建结构验证（PE/COFF/重定位/逐字节可重复，`cross_windows`）并在 Windows 真机实跑 Hello、GUI、SIMD、Net 与 junction 用例通过（`capability_junction_escape` 1 passed；Win64 交叉 PE 7 例 EXIT=0）。限制：`@ThreadSafe` 无跨线程内部可变性，可变共享走 Channel/原子/`@Synchronized` worker；泛型 @ThreadSafe 拒绝；方法/字段级 @ThreadSafe 仍 `E_EFFECT_UNSUPPORTED`；Windows ARM64 未验；Wine/Kiri Windows x86_64 已实跑全量测试与越界拒绝探针。 | 借用/逃逸检查默认开启；跨线程、释放后访问、循环弱边正反例。 |
| P0 · 值与布局 `layout` | 字段顺序固定，大小、对齐、间距可查；内部载体不等于 ABI。 | [partial] POD struct 支持 int32/uint32/float32/uint64、嵌套 POD 及这些类型的 1–4 元素内联字段，含填充至多 16 字节，可按范围内的字面量读取，同一布局的精确 `int32` [运行时下标已定向验证](../openspec/changes/read-runtime-inline-pod-indices/validation.md)；class 为引用。受限的 4 与 8 字节对齐紧密 POD 行按逻辑步幅存放，`var` 支持整行替换。能力摘要（`wang capabilities`）：struct 可嵌套或内联固定数组字段，共最多 4 个 int32/float32 标量；class 为引用；布局可查。局部紧密记录数组按逻辑步幅存放，`var` 支持整行替换。 | 平铺 Vector3 12/4/0,4,8；内嵌 Vec2 或 [float32; 2] 的 Point 12/4/0,8；uint32 后接 uint64 的 Header 16/8/0,8；[uint64 和嵌套 POD 的固定字段](../openspec/changes/stride-inline-pod-fields/verification.md)、8 字节对齐的有界紧密行和私有单 Arc 成员已验；[双 Arc 局部值](../openspec/changes/own-two-arc-fields/tasks.md)单列验收。通用数组、任意引用布局、公共边界和致命终止的清理不作推定。 |
| P0 · 类型化 IR 与 CFG `ir` | 源信息→解析→类型与效应→统一 Typed IR/CFG→VM、Cranelift。IR 不承诺跨版本稳定。 | [已验] VM 与 Cranelift 共享受检语句和运算；有限 bool 与同宽整数自由函数（含局部赋值、有符号区间、`while` 和带兜底的同型标量 `match`）执行私有寄存器程序；同模块受检标量叶调用直传寄存器值。`executable_body` 缓存指针复用、寄存器图同一缓存产物，无第二份独立求值器；表达式求值顺序、短路、异常边和析构/Arc 克隆计数在 VM 与 Linux native 对照一致（`ir_flow_contract` 5、`IrFlowContract.test.wang` 5、conformance flow 1536）。 | 表达式求值顺序、短路、异常边和析构一致；两后端实际从同一 IR 执行后再删除旧路径。 |
| P0 · 泛型特化 `generics` | 按需实例化，以限定符号和具体类型序列作键；仅布局、生命周期、调用约定同构时共享。 | [已验] 按限定模板命名空间与有序具体类型序列按需实例化；模块同名隔离、标量类各 64 实例上限、实例私有且反射/符号/stable 排除，通用约束与递归显式拒绝。`generic_rejection_contracts` 4 例、`generic_instance_privacy` 2 例、`B04*.test.wang` 10 项 VM/native 全绿，`generic_class.rs` 声明期拒绝递归泛型类。 | 模块同名隔离、64 实例上限、严格 VM/PE 及真实对象私有符号；通用泛型约束和递归未实现。 |
| P0 · 空值与初始化 `nullability` | 默认非空；Option<T> 代表缺失；读取前所有入边须确定初始化。 | [已验] 默认非空；内联标量 Option 有穷尽匹配与合法解包，以及 `IsSome`/`IsNone`/`UnwrapOr`/`Map`/`AndThen`/`OrElse` 命名函数回调组合子（VM/WBC/native AOT 对拍，`OptionCombinators.test.wang` 5/5（含 `Option.Filter`）、`option_combinators` 2/2、`wbc_option_combinators` 1/1）；读取前所有入边须确定初始化，分支漏赋、零次循环、未完成构造在检查期拒绝。`nullability_contract` 6 例、`f2_definite_initialization`、`NullabilityContract.test.wang` VM/native 2/2 全绿。嵌套/owned 载荷与匿名闭包回调仍未开放。 | 分支漏赋、循环零次、未完成构造拒绝；合法解包、可选返回与组合子正反例对照。 |
| P0 · 错误通道 `errors` | 可恢复失败用 Result<T,E>，无值用 Option；边界违规 Trap/Panic，不跨 C ABI 展开。 | [已验] Diagnostic、Panic、受检任务失败；内联标量 Result 与 boxed 非 Copy `Result<string/bytes/int32, ...>` 载荷；`Result.Try` 早返回与 `Result.IsOk`/`IsErr`/`UnwrapOr`/`ErrorOr` 组合子 VM+native（`ErrorsStringResult` 4/4、`ErrorsResultCombinators` 3、`ErrorsResultCombinatorApi` 2）；`Fs.try_exists`/`try_write_text`/`read_text_try`/`try_read_text_result`/`read_text_record` 可恢复文件入口；`Net.TryTcpConnect`/`TryTcpExchange`/`TryTcpSend`/`TryTcpRecv` 失败返回 `Result.Error`（错误码连接 1/发送 2/接收 3，`ErrorsNetResult`/`ErrorsNetExchange` VM+native）；稳定 `E_TRAP_*` 码与 native 编译期 `file:line` 诊断对齐（`errors_native_location` 5、`errors_trap_codes` 6），退出码 trap=1/成功=0 双端对拍。`ErrorsNetExchange` 补稳定断言：`TryTcpSend(0,"x")`→`Err(2)`、`TryTcpRecv(0,16)`→`Err(3)`、loopback 关闭后 `TryTcpSend`→`Err(2)`（VM 与 `--strict --native` 双端 5 passed）；native 缺口 `pn_borrow` 对 recoverable TRY_SEND/TRY_RECV 查找失败改为映射 `Err(2)/Err(3)` 不 trap，非 recoverable 入口不变。Windows 真机交叉 PE `ErrorsNetResult`/`ErrorsNetExchange` EXIT=0；Win64 `t_net_lookup` 对未知/类型不符句柄改为可恢复探针（trap 参数），与 POSIX `pn_borrow` 对称。`Result.Map`/`MapErr`/`AndThen`/`OrElse` 已支持命名函数引用回调（标量 `Result` 载荷，`ErrorsResultCallbackCombinators` VM+native 双端通过）；`Option.IsSome`/`IsNone`/`UnwrapOr`/`Map`/`AndThen`/`OrElse`/`Filter` 也支持标量载荷与具名同步回调（VM/WBC/native `OptionCombinators` 5/5、`wbc_option_combinators` 1/1）；匿名闭包捕获模型与 owned string/bytes 载荷回调组合子仍不支持；Net 存量信封式 API 保留不强制迁移。 | 统一错误联合、组合传播与网络/文件迁移；验证退出码、代码和位置。 |
| P0 · 并发内存模型 `memory-order` | 只传递可移动值或显式安全共享；发布与接收、解锁与后续加锁、完成与等待建立先行关系。 | [已验] 原子操作显式序或省略缺省 SeqCst（非法序仍拒绝，VM/native `F2MemoryOrderDefaultSeqCst`）；任务内直接写模块级可变全局或写捕获的 class/数组/容器句柄字段/元素/变更器方法无同步证据时编译期拒绝 `E_UNSYNCED_SHARED_WRITE`（通道/原子/Arc/取消令牌/`@Synchronized`/只读/局部/非任务函数放行，`shared_write_rejections` 5、`F2MemoryUnsyncedSharedWrite` VM/native）；取消可见性与先行关系沿用既有通道/原子/任务终态回归。保守欠逼近：间接别名、嵌套实参内写与 async 协程未纳入，仍非数据竞争完备证明。 | 声明原子序，默认顺序一致；拒绝未同步共享写，验证取消和可见性。 |
| P0 · 共享运行时 `runtime` | 共用原语契约与测试向量；业务语义留在 Wang，平台只做最小实现。 | [已验] 原语契约与布局共享；字符串、容器、任务、错误四域同一 Wang fixture 在 VM 与 Linux native 对拍通过（`RuntimeDomainVectors` 4/4、`StringAlias`/`CollectionParity`/`TaskScopedTree`/`ErrorsResultBoundary` 等回归）；模块 allow/deny 策略进入 Build `pruned_modules`、VM 门控与 AOT 裁剪，`module_policy_artifact` 2 例验证 deny 清单落产物与安装前拒绝。 | 逐域统一字符串、容器、任务和错误；运行时接口按模块裁剪并有产物证据。 |
| P0 · 热更新 `reload` | 稳定符号、布局指纹和持久化模式分离；版本校验后原子切换，失败回滚。 | [已验] 稳定符号、布局指纹与持久化 schema 分离；依赖重排后 hot 槽身份不变，布局冲突或迁移失败时旧模块继续服务并支持回滚；WBC 安装/激活前强制精确 safepoint 覆盖（调用/抛出/任务启动/异常处理器入口与清理 PC，缺失/多余/重复均拒绝）及 program 异常/resume 表边界与 catch 类型校验（`malformed_stackmaps`、`program_section` 用例）。`hot_reload_identity` 2 例、`hot_transactions` 6 例、`hotswap` 8 例及既有 hot 批次全绿。 | 依赖重排后身份不变；布局冲突及迁移失败时旧模块仍可服务。 |
| P0 · 数值规则 `numbers` | 禁止隐式有损收窄；除零、边界与移位必须有定义；严格模式固定浮点和归约顺序。 | [已验] 整数收窄回绕与 int32x4 逐路回绕；Math.Round 平局取偶；`Simd.SumFloat32` / `MinFloat32` / `MaxFloat32` 固定顺序横向归约全链路；NaN 统一规范为正向安静 NaN（原始载荷不承诺，无损走整数/字节位接口）；`NumbersScalarExtrema` 4、`NumbersFloatExtremeEdges` 3、`NumbersFma32Specials` 2、`NumbersSimdMinMax` 4 等 `Numbers*` 13 文件 VM 49/49、Linux native 全量通过、0 failed / 0 unsupported（3 个 SIMD 归约文件已跨平台支持），最小负数/NaN/负零/次正规/FMA 金向量与标量 minNum、SIMD 传播 NaN 两条规则分别固定。 | 最小负数、NaN、负零、次正规数、FMA 及固定归约金向量。 |
| P0 · ABI 隔离 `abi` | 内部 ABI 仅限同版本；C ABI 独立版本、长度和所有权；禁止把内部对象裸传。 | [Windows 核心已验](../openspec/changes/hide-internal-resources-from-embed/verification.md)：独立 checked C ABI 和受限 FFI 拒绝不兼容描述和内部资源。单轨 checked C ABI v2（`WANG_EMBED_ABI_VERSION=2`，无 v1 legacy 双轨）；`WangConfig` 含 sandbox_root/allowed_modules/allowed_paths/allow_ffi/allow_native_pointer/single_thread/error_cb，策略在构造前校验并在 FFI 注册/派发、FS 路径白名单与 NativePointer 门禁强制生效（`abi_v2` 6、`policy_paths_pointer` 4；`cargo test -p wang-embed` 78 passed）；有嵌入 ABI 和受限 FFI，值结构由 checked C ABI v2 约束。 | 跨语言往返、拒绝不兼容版本和非 FFI 安全类型，验证释放责任。 |
| P0 · 包与模块 `modules` | 包身份包含来源、名称与锁定版本；限定名包含模块路径与声明；依赖别名不改变身份。 | [Windows 核心已验](../openspec/changes/reconcile-durable-transitive-pins/verification.md)：同名双源、私有与传递能力、双锁、离线复算和真实裁切。能力摘要（`wang capabilities`）：清单、锁文件、权限策略和模块级裁剪。 | 同名包、传递依赖隔离、离线还原，导入及最终产物双检。 |
| P0 · UTF-8 字符串 `strings` | 不可变 UTF-8；字符 API 按 Unicode 标量，不等于字素簇；字节窗口显式标注单位。 | [Windows x64 公开受检路径已验](../openspec/changes/check-string-scalar-contract/verification.md)：标量位置、字节窗口、不可变快照与错误边界；[文件路径](../openspec/changes/require-utf8-win64-fs-paths/verification.md)另验，字素切分与正规化属 E02。能力摘要（`wang capabilities`）：区分 string 与 bytes，提供字符长度和字节操作。 | 非法 UTF-8、组合字符、嵌入 NUL 与边界行为双端对齐。 |
| P0 · 连续容器 `containers` | 具体值元素采用连续步幅，动态装箱必须显式。固定长度数组与 AoSoA 按需演进。 | [已验] 已有 bytes、按列连续 int32、受限局部紧密记录数组及显式的局部 PackedList<float32>（Win64 与 hosted macOS/Linux 扩容与分配已验）；通用 List 为显式装箱 `Vec<Value>`，不承诺紧密存储。固定列 1,000,000 float32 在 VM 与 Linux native 实测 `len=capacity=4,000,000` 字节，仅 2 个 tracked 槽（Obj 头+载荷），首/中/末行小端往返且载荷地址稳定（`containers_fixed_column_million` 2、`ContainersFixedColumnMillion.test.wang`）；PackedList f32/i32/u32 越界 9 例带源文件/span/`(index,length)`/`E_TRAP_BOUNDS`；通用 List 装箱边界由 `containers_generic_list_layout` 2 例钉住。 | 百万 float32 的 4,000,000 字节是在独立的[固定列](soa-float32-win64-storage.md)上实测，容量、头部和分配另计；不外推到通用可增长容器。 |
| P0 · SIMD128 `simd` | 向量操作显式；指定越界、溢出、通道次序与对齐；无隐式自动向量化承诺。 | [Windows x64 默认普通路径已验]：同步 `int32x4`／`float32x4` 的源码 VM、历史 ABI2 源码归档（格式已移除）与禁插件原生运行核对真正向量值、未对齐小端访问、尾部及逐路数值与归约规则；定向原生内核无装箱。能力摘要（`wang capabilities`）：int32x4 与 float32x4 均有未对齐小端字节读写；float32x4 构造、加乘、取路和原始位模式复制（Win64 已验证）；跨宿主 Win64 交叉 `.obj`/PE 结构性验证含 `shufps`/`addss`（`cross_windows`），并在 Windows 真机实跑 `NumbersSimdSum`/`NumbersSimdMinMax`/`SimdFloat32TailWindows` 交叉 PE 通过（EXIT=0）。 | 标量尾部不越列。hosted macOS/Linux native 与 Win64 同语料已覆盖上述归约/极值与 SIMD 尾部；不向 FFI／任务或变更后的浮点环境外推。 |
| P0 · 零拷贝视图 `views` | Span/Slice 绑定拥有者、范围、可写权和有效期；重分配后失效。 | [已验] bytes/受限视图与[紧密 float32 局部窗口](packed-float32-list.md)只读子域、[受检独占写](../openspec/changes/add-exclusive-packed-write-spans/verification.md)既有证据；Simd.Load 返回快照。VM 方法路径 backing 守卫 + 公开 `Bytes.Clear()`；VM 与 AOT/native 视图头记录 owner 代际（AOT 复用 `owner_len` 作为代际计数），Clear 与等长扩容后旧视图 Get/Set/Sub/AsString 仍干净 trap（`bytes_clear_then_same_length_regrowth_keeps_old_view_stale`、`runtime_c_tests` Clear/等长 regrow 契约、`ViewsMemviewStale`/`ViewsMemviewBounds`/`ViewsMemview`/`ScopedWriteWindow` VM+native 绿）；本地临时/本地所有者派生 memview 从函数 return 或存全局在编译期报 `E_VIEW_ESCAPE`（`ViewsBorrowEscape` VM/native，参数/全局所有者借用放行）；packed 别名写与跨 async 逃逸既有拒绝回归（`async_view_carriers` 6、`async_view_readonly_field` 5）。窄证明边界：复杂别名/虚分派/extern/泛型特化来源未跟踪。 | 越界、过期、别名写、跨异步逃逸均有拒绝用例。 |
| P0 · 确定性 `determinism` | 默认模式与确定性模式分开。严格模式固定 RNG 算法与种子、时钟、顺序、数学和调度；拒绝外部副作用。 | [已验] @Deterministic 严格子集拒绝外部副作用；固定种子与重放摘要，同输入 10,000 帧逐帧及最终摘要一致并可定位首个分歧。`deterministic_replay_summary` 3 例、`deterministic_frame_replay`、`seeded_vm_random`、`deterministic_host_clock`、`effect_contracts` 全绿。 | 同输入 10,000 帧逐帧及最终状态摘要一致，首个分歧可定位。 |
| P0 · 统一任务 `tasks` | 统一启动、完成、失败、取消和等待；父作用域负责子任务；Executor 可不同。 | [已验] 普通 Task/Scoped/With/Fallible 与 LaunchResumable 共用同一 `TaskSlot` 终态机（Completed/Cancelled/Failed 不可变、父链按 Failed>Cancel >Completed 上卷、等待者经同一终态唤醒）；`Vm::with_executor(host, parallelism)` 预绑串行/池化 executor，`executor_descriptor` 可观测；`task_executor_parity` 在两种 executor 上同一嵌套任务图/取消/失败/清理结果一致；`TaskScopedTree`/`TaskResourceCleanup`/`TaskDetachedBoundary`/`TaskTerminalState` 等在 VM 与 Linux native 全绿，detached `wang func` 明确仅为进程退出排空、不计入结构化并发。 | 嵌套任务、无 Join、等待取消和资源清理；不把进程退出等待当作完整结构化并发。 |
| P0 · 序列化与迁移 `schema` | SchemaId 与稳定字段编号独立于内存偏移和字段名；删除编号禁复用，迁移需版本链。 | [Windows WNGR1 基础已验](portable-records.md)：显式编号和迁移，真实 C 宿主跨进程读写及失败回滚；通用热换另验。能力摘要（`wang capabilities`）：显式标量记录 C ABI 与热更字段采用独立版本和稳定字段 ID；未覆盖通用持久化。 | 新旧双读写、未知字段、重命名、拒绝降级、失败回滚。 |
| P0 · 平台能力 `capabilities` | 按最小授权提供时钟、文件、网络、进程和 FFI；未授权不能经反射、插件或导入绕开。 | [已验] 模块令牌 `Ffi`（extern/DLL）与 `NativePointer`（`Ptr.`/`Lib.`）在 check/load/call 三层拒绝且正反例覆盖；反射仅解析已检查声明且禁用内置命名空间返回 `E_MODULE_DENIED`；归档 admission 校验 `required ∪ referenced`。宿主策略 host allow ∩ 归档 ceiling 已接入 CLI cold/watch、embed open/install、hosted/owned 装载与原生插件热候选 apply；Linux 真实 symlink 逃逸拒绝与权限撤销回归绿，`capability_*` 与 `host_policy_admission` 全绿。Windows `Sys.FsSymlink` 源经 macOS/Linux 交叉构建为 Win64 PE，导入表含 `CreateSymbolicLinkA`+`GetFileAttributesA`（`cross_windows`）；Windows 真机实跑 `capability_junction_escape`（`mklink /J` 真实 junction 逃逸被 `Sys.FsReadText`/`Sys.FsNormalize` 拒绝并非递归清理，1 passed）与 Windows-only hosted Rust 测试、`install.ps1` 隔离安装/回滚通过；Kiri Windows（Wine）以 Unix symlink 预建越界路径验证 `SandboxViolation` 拒绝；C ABI v2 策略入参 `allowed_paths`/`allow_ffi`/`allow_native_pointer` 已接入 embed 构造/派发门禁（`policy_paths_pointer` 4）。 | 检查和执行双重拒绝；逐宿主验证路径逃逸和权限撤销。 |
| P1 · 常量求值 `const-eval` | 纯函数子集，限制步数、内存、递归，无宿主 I/O。 | [partial] [`@ConstEval`](const-eval.md) 强制求值零参纯标量返回，VM / Cranelift 读取同一结果；普通 `@Pure` 保留原运行路径。 见[可选折叠范围](bounded-constant-calls.md)。 | 共用整数数值规则，保留导入辅助函数上的陷阱位置；强制求值超预算拒绝，未覆盖通用 CTFE。 |
| P1 · 可观测性 `observability` | 性能事件按符号、任务、模块和源码范围归因。 | [已验] 性能事件按符号、任务、模块与源码范围归因；真实调用计数/调用树/分配计数对照，@NoAlloc 有编译期与运行时零分配双证据。`observability_attribution` 2 例，profile 行含 module/start/end，analysis JSON 输出 edges/allocations；`wang analysis --json` 冒烟通过。 | 对照真实计数和调用树；零分配契约有编译期与运行时双证据。 |
| P1 · 增量编译 `incremental` | 缓存键包含输入内容、依赖接口、目标、工具版本、策略与编译选项。 | [Windows 固定工程已验](../openspec/changes/serve-incremental-local-checks/verification.md)：本地检查会话和原生缓存隔离；非全链路增量。源码 watch [复用未改模块语法和同一进程的等价检查结果](incremental-syntax.md)，每轮仍重新加载和授权；实际检查输入变化则重新类型检查。能力摘要（`wang capabilities`）：有文件图和局部缓存，非全链路增量。 | 冷/热结果一致；改接口、布局、权限或锁文件均正确失效。 |

## 身份、版本与兼容

| 概念 | 有效范围 | 禁止代用 |
|---|---|---|
| DisplayName | 人类短名，允许重名 | 跨模块绑定、缓存、热更 |
| QualifiedName / TypeId / SymbolId | 加载期 ABI 键仍用 mN 和递归类型键，模块重排可改变编号；稳定身份须走 `@WangSymbol` 显式编号 | 磁盘持久化、跨版本协议 |
| LayoutHash | wang-layout/1：固定小端规则，SHA-256 覆盖大小、对齐、顺序、字段名、类型和偏移 | 代替名义类型或证明迁移安全 |
| 持久 SymbolId [partial] | 显式 `@WangSymbol` 加 `[package].stable_id` 生成 `wpkg1:`/`wsym1:`，用于已检查公开顶层声明与进程/跨宿主快照查询；`wang check` 已强制声明形状/重复注解，跨模块唯一性、锁来源与字段/方法仍由查询/后续开放 | 使用加载序号、地址或显示名 |
| SchemaId / FieldId [partial] | `@WangSchema`/`@WangField` 用于 VM 热更迁移；`@WangRecord` 显式版本/字段编号用于 WNGR1 跨进程记录；`wang stable-symbols --json` 的 `schemas` 统一输出包限定持久 `wsch1:`/`wfld1:`（跨版本/改名/重排稳定，墓碑字段 ID 不复用）；带 `stable_id` 构建的 `WANGWBC1` section 13 携带并解码校验同一元数据（`Lib2Image.schema_identities`，`wbc_schema_identity` 2/2） | 尚未自动执行跨版本迁移链；复用对象偏移、内存镜像 |
| 内部 IR、对象和调用 ABI | 同工具链和运行时构建；内部可演进 | 对插件承诺永久二进制兼容 |
| C ABI、归档、字节码和公开语言 | 分别版本化；加载前校验；公开破坏性变更单列迁移 | 因版本号相同推断不同契约可以互通 |

## 执行边界

- 现状：源码 → AST → CheckedProject。检查器生成 `Compute` 与 `SimdOp`。两端共用操作数绑定、短路条件、整数宽度和 SIMD 立即数。整数常量折叠与 VM 共用运算；条件分支、循环、词法作用域及循环跳转由共享语句 IR 控制；[调用目标和参数顺序](checked-call-execution.md)同样共享，[赋值位置和写回顺序](checked-store-execution.md)共享；一般表达式存储及异常清理仍未完整统一。`wang ir` 是语句级类型 CFG，不能当成可重新执行的序列化格式。
- 目标：以具体类型特化环境构造 Typed IR，显式表达存储、复制/移动、借用、调用、清理和异常边；分析、VM、Cranelift 共用。不做自研通用机器码优化器。现有 PE 链接器限既定平台，新增平台优先工具链。
- 数据：库优先实现 [SoA](soa.md)、AoS/AoSoA、位集、环形缓冲、内存池；ECS 留给引擎。NoAlloc 等合同的精确范围见 [效应检查](effects.md)。对性能目标必须附真实工作负载与基线，禁止由向量宽度推算提速。
- 并发：状态按创建→运行→完成/失败/取消请求→清理→可观察终态演进。取消是请求，不是强杀。等待应见到子任务已发布写入；进程正常退出时等待本程序派生的任务。不保证永不返回任务自动结束。
- 明确不做：多重类继承、任意动态改布局、无界宏、隐式有损转换、自动循环 GC、业务层多套标准库或异步系统、自研 GPU 语言、强制编译器自托管。JIT、自动向量化与额外机器后端不是基础验收前提。

## Agent 查询示例

```powershell
wang check examples/ValueLayout.wang --json
wang layout examples/ValueLayout.wang --type Vector3 --json
wang symbols examples/ValueLayout.wang --json
wang ir examples/ValueLayout.wang --json
wang ast examples/ValueLayout.wang --json
wang references examples/ValueLayout.wang --symbol Add --json
wang capabilities --json
```

`wang ast <path> --json`（`wang-ast/1`）是只读单文件解析接口：不加载项目、不做类型检查、不执行入口/钩子/插件，失败非零退出且 stdout 只输出单份 JSON；顶层 items 按 span 稳定排序，区间为 UTF-8 字节偏移左闭右开，诊断复用 `wang check` 的全序排序。它只覆盖 AST 子项，不替代引用、分配、测试 JSON、ABI/Schema 差异、bench 或迁移工具。

`wang symbols --json` 的 `symbol_id` 标识声明，`type_id` 标识已检查类型。例如 `enum EnumMotion { Idle(), Move(int32) }` 的声明仍是 `enum:m0::EnumMotion`，类型键是 `payload-enum:10:m0::EnumMotion`，与函数参数和返回值中的键一致。普通整数枚举沿用 `enum:` 类型前缀。旧版若已缓存载荷枚举的声明行，请重查；不要把这两种 ID 跨工程持久化。

查询只解析检查，不执行用户入口。成功和项目诊断都以单份 JSON 写 stdout，失败退出非零；命令行拼写错误仍由参数解析器处理。`check --json` 针对单一项目，与 `--all` 和 `--error-format` 互斥；单工程 `check --error-format json` 的失败诊断只在 stderr 逐行输出旧版 JSON 记录，不附加纯文本收尾；显示列与字段不变，工程或 profile 错误的位置为 `null`。需要版本化单文档或 UTF-8 字节区间时用 `check --json`。四个项目查询接受 `--profile`。源范围是 UTF-8 字节偏移，左闭右开；CFG 后继为块数组索引，分支顺序为真、假。模块 ID 和表达式编号只在当前检查图内有意义。`inputs[].opcode` 标识直接操作（如 `simd.add`、`and.short`、`await.sync`、`await.task.join.sync`）。`const.integer` 的 `constant` 为十进制字符串，保留 uint64 精度。这里不展开嵌套表达式；普通调用省略此字段。

## 能力摘要原文与同步

以下条目与 `wang capabilities --json` 的契约 `scope` 逐字同步（脚本 `check-capability-docs.ps1` 核对）：

- `nullability`: 默认非空；内联标量 Option 有穷尽匹配、合法解包与命名函数回调组合子 IsSome/IsNone/UnwrapOr/Map/AndThen/OrElse/Filter（VM/WBC/native AOT 对拍，tests/OptionCombinators.test.wang 5/5）；读取前所有入边须确定初始化，分支漏赋、零次循环、未完成构造在检查期拒绝；嵌套/owned 载荷与匿名闭包回调仍未开放。
- `errors`: Diagnostic、Panic、受检任务失败；内联标量 Result 与 boxed 非 Copy `Result<string/bytes/int32, ...>` 载荷；`Result.Try` 早返回与 `Result.IsOk`/`IsErr`/`UnwrapOr`/`ErrorOr` 组合子 VM+native（`ErrorsStringResult` 4/4、`ErrorsResultCombinators` 3、`ErrorsResultCombinatorApi` 2）；`Fs.try_exists`/`try_write_text`/`read_text_try`/`try_read_text_result`/`read_text_record` 可恢复文件入口；`Net.TryTcpConnect`/`TryTcpExchange`/`TryTcpSend`/`TryTcpRecv` 失败返回 `Result.Error`（错误码连接 1/发送 2/接收 3，`ErrorsNetResult`/`ErrorsNetExchange` VM+native）；稳定 `E_TRAP_*` 码与 native 编译期 `file:line` 诊断对齐（`errors_native_location` 5、`errors_trap_codes` 6），退出码 trap=1/成功=0 双端对拍。`ErrorsNetExchange` 补稳定断言：`TryTcpSend(0,"x")`→`Err(2)`、`TryTcpRecv(0,16)`→`Err(3)`、loopback 关闭后 `TryTcpSend`→`Err(2)`（VM 与 `--strict --native` 双端 5 passed）；native 缺口 `pn_borrow` 对 recoverable TRY_SEND/TRY_RECV 查找失败改为映射 `Err(2)/Err(3)` 不 trap，非 recoverable 入口不变。Windows 真机交叉 PE `ErrorsNetResult`/`ErrorsNetExchange` EXIT=0；Win64 `t_net_lookup` 对未知/类型不符句柄改为可恢复探针（trap 参数），与 POSIX `pn_borrow` 对衬；Option 标量组合子 IsSome/IsNone/UnwrapOr/Map/AndThen/OrElse/Filter 支持命名函数引用回调并与 VM/WBC/native AOT 对拍（tests/OptionCombinators.test.wang 5/5、crates/wang-core/tests/option_combinators.rs、crates/wang-cli/tests/wbc_option_combinators.rs）。
- `reload`: 稳定符号、布局指纹与持久化 schema 分离；依赖重排后 hot 槽身份不变，布局冲突或迁移失败时旧模块继续服务并支持回滚；WBC 安装/激活前强制精确 safepoint 覆盖（跨边界调用/抛出/任务启动/异常处理器入口与清理 PC，缺失/多余/重叠重复均拒绝）及 program 异常表/resume 表边界与 catch 类型校验（VM 加载期，malformed_stackmaps/program_section 用例）。
- `schema`: 显式标量记录 C ABI 与热更字段采用独立版本和稳定字段 ID；wang stable-symbols 的 schemas 统一输出包限定 wsch1:/wfld1: 持久身份（跨版本/改名/重排稳定，墓碑 ID 不复用）；WANGWBC1 section 13 内嵌同源元数据（Lib2Image.schema_identities，解码校验）；自动迁移链仍未开放。
