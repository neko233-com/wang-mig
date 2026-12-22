# 热重载与模块装卸

> 状态口径：`[implemented]` 的部分有源码依据且可复现；`[planned]` 的部分是目标设计，不得当作已有能力。
> 嵌入 API 见 [`./embedding.md`](./embedding.md)；规格目录约定见 `../openspec/specs/hot-reload-modules/spec.md`（规划路径）。

**开发热重载（`wang run -w`）。** 只在支持的安全点接收通过检查且兼容的编辑，保留受支持的 `hot var`。编译失败、不兼容或无法证明安全时，报告原因，最后一次可用的代码和状态继续运行。遇到未支持的布局或依赖拓扑变化，修正后重试或显式重启；不会静默冷启。不承诺任意状态或初始化器都能热换。

**发布热更新。** 不把开发监听作为发布机制。受支持的 App／ABI／VM 路径须验证受信发布者签名和递增发布序号，再有界装载、兼容检查后提交；拒绝时旧代继续服务，不接受重放或降级。目前的证据仅为 Win64/MSVC 上显式启用 `publisher-archives` 的有限 SDK 夹具，签名方和已登记的激活提供者由调用方供给；不是普通 CLI 的发布入口，生产信任提供者（`TrustProvider`）、持久防降级（`FileRollbackStore` fsync）与受保护会话（`ProtectedUpdateSession`）已落地；完整游戏流程和平台验收仍待。不承诺任意原生模块可热更。

## 1. 已实现机制 [implemented]

源码依据：`crates/wang-core/src/interp.rs`（`Vm::load`、`reload_count`）、`crates/wang-core/src/parser.rs` 与 `checker.rs`（hot 约束）、`crates/wang-cli/src/main.rs`（`wang run -w` 轮询与重装循环）。

### 1.1 `hot var` 声明规则

- 热更全局只能用 `var` 声明，语法为 `hot var <名>: <类型> = <初始化>;`。
- 写成 `hot let` 或非可变声明时编译期报错：
  - parser 错误原文：`` `hot` globals must be declared with `var` so their state can be restored ``（`parser.rs`）；
  - checker 错误原文：`` `hot` globals must be mutable ``（`checker.rs`）。
- 普通 `var` / `let` 全局不是 hot，重载时按非 hot 处理（见第 2 节）。

```wang
hot var hp: int = 100;      // 热更保留
var tick: int = 0;          // 非 hot，重载重置
let MAX_LEVEL = 60;         // 不可变全局，重载后按初始化表达式重建
```

### 1.2 重装时的值保留规则

`Vm::load(project, preserve_hot)` 在 `preserve_hot = true` 时（`interp.rs`）：

1. 在旧工程仍完整可用时准备候选；仅迁移新旧双方都标记为 `hot` 的全局。按入口角色或依赖模块的源码路径配合声明名匹配，调整 import 顺序不应让两个同名计数器交换；移动依赖文件则不再视为同一模块。这不是跨包持久化 ID。
   - 外部包在检查图中的 `deps/pkgN/` 或缓存相对路径可能只是分配位置，也可能是真正的本地路径。若外部包因入口导入重排或本地占位而换槽，只有两代都由入口以同一包导入键唯一直接指向、包内相对入口和全部已检查文件路径、文件导入边及源码字节完全一致时，才按该键和包内相对路径保留热状态。`as` 别名可以改变；序号、别名和可选来源说明都不是身份凭据。
   - 换槽时同时修改依赖内容（包括注释）、重复绑定、别名遮蔽或间接包身份不明，若影响原热状态则在初始化前拒绝。可先保持包内容不变完成重排，再单独提交兼容修改；无法证明归属时需冷装载。此规则不验证 Git 来源，也不提供跨版本持久化 ID。
2. 遍历新工程全局，逐个经 `migrate_hot_value` 迁移：
   - 仅 Rust 宿主显式用 `driver::build_hosted_sources` 检查内存源码、并通过 `Vm::load_hosted_sources` 装入时，入口模块中私有、显式定型且初始化的本地非泛型平面 POD `struct` 的 `hot var` 可按位保留。两代必须是同一受检本地类型，字段名、顺序、类型和布局都不变，且原始载体未使用的字必须为零。修改布局（即使总大小相同）、嵌套结构、数组字段或拥有引用的结构不走此路径；不兼容在候选初始化前拒绝。该宿主模式只支持同步脚本：拒绝 `Task.*`、Task 句柄方法、分离 worker 和 async 声明。这不是字段迁移、归档格式或原生 ABI 保证。
   - 标量种类/位宽匹配：保留旧值，**跳过初始化表达式**。
   - class 实例 / List / Map：按字段名递归迁移（见 §1.6）。带元素的 `List<本地接口>` 仅在普通源码监听中支持：两代都必须直接声明同一配对接口的可变 `hot var` 列表，在用的旧代不能是从归档装入。兼容时保留重复元素与具体对象之间的共享关系；接口或实际实现不匹配在初始化前拒绝。非空的只读视图及嵌套接口列表不能借这条规则保留。
   - `ReadOnlyList`（数组或列表）、`ReadOnlyMap`、`ReadOnlySet` 是视图。若热状态中的视图与可变容器共享底层对象，且迁移前后分别具有一致的存储种类和类型参数，它们在新一代仍共享同一个新副本。通过可变容器写入后，视图立即可见；只读接口不变。内容相同但来源不同的容器不会合并。此保证不扩展到类型参数不同的协变视图。
   - 已支持保留的 `Rc<T>`、`Arc<T>`、`Weak<T>` 还要求新旧检查类型相等；克隆句柄不会转换载荷，连数值拓宽也不能直接沿用旧句柄。改变参数类型时，在候选初始化前以 `E_HOT_SCHEMA_INCOMPATIBLE` 拒绝。需要新类型时，应改用新的全局名并显式初始化。它不会深拷贝可变载荷。
   - 若上述句柄直接持有普通整数枚举（如 `Rc<model.Phase>`），相等指两代工程中模块配对一致、枚举同名、全部成员名称与编码一一相同。仅调整导入顺序或显式编号成员的声明顺序，不会更换底层分配或弱观察者。即使当前未用到某成员，新增、删除、重命名或改码也需要新槽或冷装载。这个规则不适用于携带数据的枚举、嵌套类型参数或类对象；类的工程内编号相同不证明跨版本身份或布局相同。
   - 直接保留 `Rc<类>` 或 `Weak<类>` 时，两代须为配对模块中同名的非泛型具体类，且对象所存类型键不能改变。只有调整其他导入而不改变该键，才可能继续保留。字段须全部只读，限 `bool`、有符号或无符号整数、`string`，名称、顺序、类型和热字段 ID 对应关系必须一致。实际对象的键、字段名、值种类和整数范围也要匹配。不会改写旧对象的键、调用构造器或给共享对象补字段。
   - 同一外层 Rc 的多个 `Clone()` 可以保留；内层对象还被其他强引用单独持有时则可能拆散别名，须冷装载。存活的弱引用必须指向本次直接保留的同类型热全局 Rc，声明先后不限；已失效者仍失效。检查不会提升弱引用。类键移动、同键换来源、可写字段、嵌套载荷或无法证明身份的情况，按 `E_HOT_SCHEMA_INCOMPATIBLE` 在候选初始化前拒绝。遇到这些情况应冷装载，或为相关状态使用新的全局名并重新初始化。这一收紧仅针对句柄直接持有的类，不改变普通类对象按字段迁移的规则。
   - 任一槽位类型不兼容：**拒绝本次换装**，VM 整体回滚到旧工程/旧全局/旧函数表/旧结构表/旧 `reload_count`，旧模块继续服务；诊断命名冲突槽位与 expected/found 类型。
   - 非 hot 全局：取类型默认值，再执行初始化表达式。
3. 初始化失败时同样回滚：旧工程、旧全局表、旧函数表、旧结构体表与旧 `reload_count` 全部恢复，本次重装不生效。
4. 全部初始化成功后才提交字段删除日志、递增 `reload_count`（首次加载不计数）。初始化期间收到的新版本留在待处理槽，下一个事务外语句边界再处理。

保留值迁移有多个冲突时，按候选工程已检查的全局初始化顺序报告第一个（依赖优先，同一模块按声明顺序）。例如两个模块都声明 `hot var score`，不再按哈希表顺序猜测哪一个失败。`E_HOT_SCHEMA_INCOMPATIBLE` 的值迁移诊断指向候选声明的 `var` 至分号；监听摘要只在这个错误码有位置时附文件、行和列，不回显源码行。嵌入宿主可从原有 `WangError.path` 和 `message` 读取位置。入口、授权及显式 schema 预检依然在值迁移之前。

候选初始化不得调用经 `Host::call_extern` 绑定的 `extern fn`（包括跨模块、嵌套调用）；真正走到回调时返回 `E_HOT_RELOAD_UNCOMMITTED_HOST_CALL`，旧工程和状态保持不变，宿主回调不会执行。把宿主操作移到成功装载后的显式入口或新一轮 `main`。未执行的分支、跳过的 hot 初始式和普通冷装载不受影响。这个闸门不适用于 DLL 或其他 I/O，不代表可以撤销外部副作用。Windows 实测入口：`tests/embed-dotnet-hot-reload.ps1`。

类型匹配判定覆盖：`bool`、各宽度整型/无符号型、`float32`/`float64`、`string`、`json`、数组、`List`、`Map`、`Set`、`Queue`、结构体对象；其余组合不匹配，拒绝换装（不再静默回退默认值）。完整判定矩阵见规格 R5c：整型拓宽保留、收窄须值能往返 `wrap`，`float64→float32` 须值能往返精度，跨种类（int↔float、int↔string、bool↔其他）一律拒绝。

Rust 宿主若从 `Vm::globals()` 保留了可变容器或普通 class 的引用，换装前应先结束对其内容的独占借用。快照需要读取的旧槽位仍被独占时，本次准备以 `E_HOT_SCHEMA_INCOMPATIBLE` 和状态路径拒绝；释放借用后可再次提交候选。只读借用不影响兼容快照，旧引用仍指向旧副本。这不扩展显式共享句柄的迁移规则，也不允许在执行 Wang 代码或其他 VM 操作期间任意借用和改写状态。

热更新候选初始化中的 `Io.Print`、`Io.Println` 和 `Io.Eprintln` 按原调用顺序暂存，成功提交后才转发给宿主；任一初始化失败则不输出。暂存最多 1,024 次写入及 1 MiB UTF-8 内容，超限以 `E_HOT_RELOAD_OUTPUT_LIMIT` 拒绝整次候选。同期 `Io.ReadLine` 在读取宿主输入前被拒绝。首次或显式冷装载，以及提交后的普通调用，仍立即读写。该规则不覆盖日志系统或其他宿主副作用，也不表示回收仍被在途帧或工作任务持有的旧代。

### 1.3 CLI 文件监听与运行中整工程换入

`wang run [PATH] -w`（`main.rs` `cmd_run`）的流程：

1. 首次 `build(path)` 成功后 `vm.load(program, false)`，主线程进入持久执行（可以是 `while true` 服务循环）。
2. 后台 watcher 约每 **200ms** 比较已发现输入的[内容指纹](incremental-syntax.md)。改动后重新读取配置、验证锁、解析依赖并检查导入授权。若本轮入口、源码和解析出的图、有效模块策略及锁与仍活着的已检查结果完全相同，可跳过重复类型检查；否则重查。
3. 检查成功后把新程序及其生效 `[modules]` 策略作为单个候选放入共享槽，不直接改 VM。日志中的 `published` 仅指入槽，并非已装载。
4. VM 只在可重启的 `main` 根帧安全点取候选。允许集合与已安装集合相同或更窄才可继续，默认开放可收窄；扩大授权（包括删除限制）会报 `E_HOT_RELOAD_POLICY_WIDEN`，需要主动重启。VM 复核候选引用，程序、策略及 hot 状态一起提交或一起回滚。成功后用内部 `reload` 标记重进 `main`。
5. `Vm::run()` 捕获 reload 标记后重新查找新工程的 `main` 并进入；旧 `main` 的栈帧与旧函数表被丢弃，新代码完全接管。
6. watcher 打印发布日志：

```text
[wang] published new program (N module(s)) in MS ms
```

7. 检查、迁移或初始化失败时旧程序和旧授权继续生效。收窄不撤销旧在途任务或已打开的句柄；改清单不是即时撤权。归档监听和宿主发布仍沿用已安装策略。

**较新的源码编辑。** 如果监听器读到同一已跟踪输入的新字节，且与已入槽候选记录的字节不同，会在下一次检查前撤回仍未被 VM 取走的候选。若差异是在失败检查的实际读取中首次确认，先撤回，再报告错误。暂时读不到、路径缺失或字节没变不会单独撤回。此规则不影响正在服务的代码和 hot 状态，不撤销 VM 已取走的候选，也不推断监听器尚未看到的编辑。

**首代的生命周期。** 源码监听先提取检查时的输入指纹和路径，再把首个检查结果交给 VM；CLI 和原生插件宿主的归档入口也不为启动过程额外保留首代。入槽不代表换装，拒绝后旧代继续服务。成功切换时，旧调用或工作任务仍可持有旧程序；最后一个持有者离开后才可释放。这不表示释放了所有语法缓存、立即回收了操作系统内存或卸载了宿主 DLL。

**应用入口与宿主库不同。** `Vm::run()` 和运行中换入的候选，入口模块都必须有 `fn main()` 或 `fn main(args: [string])`。缺失或形参不匹配时，VM 在迁移 hot 状态和执行候选初始化前拒绝，继续执行旧语句，不增加 `reload_count`，也不发送提交成功通知；源码监听会标明 `E_HOT_RELOAD_ENTRY`。修正后可在同一 VM 继续换入。嵌入宿主直接 `Vm::load` 并通过 `run_function` 调用具名函数时，库仍可没有 `main`。

**给本地 Agent 的候选结果。** 普通源码监听 `wang run . --watch --error-format json` 在 stderr 输出 `wang-source-watch/1` 单行记录。`rejected` 区分 `stage: "check"`（发现、加载或检查失败）与 `stage: "activate"`（VM 拒绝换入）。`applied` 只在 VM 实际提交后输出，包含该 VM 的 `generation`，不表示候选仅入槽，也不保证新 `main` 随后执行成功。`attempt` 只在本进程内有意义，可能跳号或交错；未消费、被更新覆盖的候选没有成功记录。错误提供首个诊断的短代码或通用代码和诊断数，不输出源文件路径、源码、诊断正文。需要定位问题时可用默认文本模式，或对同一工作树运行 `wang check --error-format json` 查看检查细节。

这些记录供可信本地开发环境观察，不是独立协议通道：应用自己的 stderr、启动/运行日志和已有统计仍可能混合，不应把单行记录当成发布、修改或重启的授权。默认文本与归档监听行为不变。若记录指出 `E_HOT_RELOAD_POLICY_WIDEN`，只有确认确实要扩大权限后才应主动重启。

这条路径已用长驻循环实测：运行中把 `src1` 改为 `src2`，stdout 从 `src1 n=1` 切到 `src2 n=1`，证明不是等程序退出后才重跑。

### 1.3.1 Agent 提交整批源码

在固定的 Windows x64 MSVC 本地 NTFS 普通包目录，用 `wang run . --watch --watch-batch --error-format json`。这个模式仅接受启动时已有的普通、无依赖、无锁文件的同一源码图；清单、入口或导入图变化需退出后重新启动。默认 `--watch`、WorkspaceMember 和归档更新不受影响。

一位 Agent 管理固定文件 `wang.watch-batch`。以现有、完整的 `commit N` 启动（首次为 `commit 0`，启动基线不重放）。每批选更大的 N：**原子替换成功为 `begin N` 后再改任何输入**；全部文件写完关掉写句柄，再原子替换为 `commit N`。不必等待 watcher 应答。两次轮询之间错过 begin 不妨碍一次有效 commit；重复、较旧、缺失、不可读或格式错误的记录不能触发检查或恢复已消耗的编号。失败后修复用更大的新编号。批次打开时不重新检查文件；检查失败、VM 拒绝或候选已被更新替换，继续运行上一代。

**批次中断。** 已写入 `begin N` 但尚未提交时，让当前监听进程继续运行上一代，不要在清理时自动写入 `commit N`。接手的 Agent 应先检查磁盘上的改动，完成或撤回未完成的编辑，使源码恢复一致，再按协议显式提交。`commit N` 只请求检查和编译，不代表换入；只有 `applied` 表示已生效。若退出并冷启动，Wang 检查当时的磁盘内容，不会恢复之前的 VM 或其状态。

下面是同目录 PowerShell 7+ 示例。不用 `Set-Content wang.watch-batch` 直接覆盖活动文件。遇到正在检查或提交的共享冲突，先等待并重试**同一步骤**；begin 替换失败不允许开始编辑。

```powershell
function Set-WangWatchBatch {
    param([ValidateSet('begin','commit')] [string] $Phase, [UInt64] $Ticket)
    $dir = (Get-Location).ProviderPath
    $target = Join-Path $dir 'wang.watch-batch'
    $temp = Join-Path $dir ('wang.watch-batch.' + [Guid]::NewGuid().ToString('N'))
    $bytes = [Text.Encoding]::ASCII.GetBytes(
        $Phase.ToLowerInvariant() + ' ' + $Ticket.ToString([Globalization.CultureInfo]::InvariantCulture) + [char]10)
    $stream = [IO.File]::Open($temp, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try {
        try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Dispose() }
        [IO.File]::Move($temp, $target, $true)
    } finally {
        if ([IO.File]::Exists($temp)) { [IO.File]::Delete($temp) }
    }
}
# Only on first setup, before starting Wang:
# Set-WangWatchBatch commit 0
Set-WangWatchBatch begin 1
# Save all source files, close all writes, then:
Set-WangWatchBatch commit 1
```

`waiting` 只是观察到打开的批次；`queued` 只是检查后到达 VM 待选槽。唯有 `applied` 表示该票号实际换入。`queued` 和 `applied` 可能交错，应按 `batch` 和 `attempt` 关联，不依赖行顺序。被更新覆盖的票号可能没有终态，请有界等待，仍需重试时使用新票号。JSON 的 `batch` 是十进制字符串，避免大编号丢失精度；候选输出仍和应用共享 stderr，不能作为授权。这个协议不提供任意编辑器的全树快照，不适用于多个写入者绕过 begin 或倒退票号，也不更改客户端归档热更新信任规则。退出会停止等待新票号，并等待已经开始的本机同步检查结束，不承诺固定的退出时限。

### 1.4 `reload_count`

`Vm.reload_count: u64`（pub 字段）记录成功换入次数。嵌入方可读取它判断脚本是否发生过热更，或在日志中关联第几次热修。

### 1.5 `.wanglib` WBC 整代替换 [implemented]

`wang run app.wanglib --watch` 是本地 WBC 归档监听，不验证发布者签名或递增发布序号；签名下载更新见 `wang_core::hybrid::update`（feature `publisher-archives` 下的 SDK API；生产信任提供者与受保护会话已落地（`TrustProvider` / `ProtectedUpdateSession`）；本机/模拟器/Kiri 验收即可，物理设备另计）。它和源码 watch 使用同一“校验后入槽、VM 安全点提交”原则，但装载路径是 WBC `HybridRegistry`：

1. 启动读取 `WANGWBC1` 归档；非 `WANGWBC1`（含旧 `WANGLIB\x01/\x02`）直接报错 `... is not a WBC wanglib/1 archive (expected WANGWBC1); legacy WANGLIB source archives are not executable`。`Lib2Image::decode` 校验魔数、WyABI、target、section 哈希、整体摘要、镜像/栈图/程序段/slab 与 section 9 capabilities / section 10 策略快照；`Vm::load_hybrid_module` 先按宿主 `allowed_modules` 与归档内 profile 策略校验 `required_capabilities`（拒绝 `E_MODULE_DENIED` 且不装载），然后首次绑定方法槽；`WbcArchiveWatch::open` 记下通过校验的完整字节 SHA-256。
2. CLI watcher 每 200ms 轮询归档内容（`WbcArchiveWatch::poll`）。仅修改时间、暂时缺失或恢复为仍被观测的相同字节，不会重复入槽；内容不同则先 `Lib2Image::decode` 校验，只有通过校验才更新观测指纹并把字节写入 `hybrid_reload_slot`。即使复制保留了长度与时间戳，合法新版也可生效。推荐同目录临时归档原子替换；不保证观察到两次轮询之间的中间版本。
3. watcher 入槽不算换装成功。VM 在 WBC 安全点（语句边界 `Op::Nop` 的 `poll_reload`）取候选并调用 `HybridRegistry::load`：先解析导入/执行候选全局初始化，再以严格递增 generation `bind`/`rebind` 方法槽；成功后 `run_hybrid_main_watch` 重新进入入口导出，原 `main` 循环被新代接管。当前 CLI 成功换装不打印旧的 `unload old + install new` 安装行。
4. 无法读取归档、损坏/截断、旧 `WANGLIB` 魔数、ABI/target/摘要不符时，CLI watcher 打印 `[wanglib] WBC reload rejected: ...`（原生宿主打印 `[wang-host] WBC reload rejected: ...`），旧模块继续运行；失败字节不更新观测指纹，修复后仍可触发重试。
5. 候选解码通过但装载/全局初始化/方法表提交失败时，`prepare_load`/`install_prepared` 保持当前方法表、全局存储和观测状态；VM 打印 `[wang] WBC hot-swap rejected: ...`，旧代在原循环继续服务，进程不重启。
6. 把文件恢复成仍被观测的已安装归档时，字节指纹未变化，watcher 不入槽、不重启；若另一代已经成功安装，同一份旧归档会按新内容重新校验并提交。原生插件监听同样以内容指纹去重，半写或缺失不撤回候选。
7. `hybrid_reload_slot` 只保存通过 `Lib2Image::decode` 的完整候选；与源码 watch 的撤回/统计逻辑不同，WBC watcher 不解析源码或旧源码归档封套，也不执行 `WANG_WATCH_STATS` 统计。

WBC 装载语义（`Vm::reload_hybrid_module` / `HybridRegistry::load`）：

- 新代方法表绑定新 WBC 实现，导出名映射重建到当前代；旧代库归档至在途 WBC 帧退出后由 `drain_archived` 回收，旧代导出不再作为新调用目标。
- 候选全局按新代入口/初始化表达式建立；旧代 `hot var` 按 `(module, name)` 与精确 `RegType` 从旧 `GlobalStorage` 复制（`copy_hot_from`），同 `image_id` 才复制；非 hot 全局不保留。
- WBC 路径不执行源码 VM 的 class/字段级 schema 迁移，也不在热全局类型不匹配时拒绝整代（不匹配时采用新代初始化值）；需要字段迁移或严格 schema 规则时使用源码热更路径或冷启动。
- 方法表提交失败恢复已改绑槽位快照；句柄表跨 reload 不清空，旧句柄/旧代载荷按代际规则拒绝。不做 C# `partial` 式新旧同名类型共存。

回归测试 `crates/wang-core/tests/language.rs::reload_unloads_old_module_code` 验证：第一版源码定义 `old_only` 与 `hot var generation = 1`，运行输出 `a:1:1`；第二版源码定义 `new_only` 与 `generation = 2`，替换后输出 `b:1:2`（hot 值保留 1、新代码执行 2），并断言 `old_only` 已从 `project.functions` 消失、`new_only` 存在。

### 1.6 字段级 schema 迁移 [implemented]（2026-12-07 实测）

默认情况下，`hot var` 持有的未标记 class 实例按**字段名**递归迁移，不整对象丢弃。显式标记的类按下节的稳定字段 ID 迁移。

| v1 → v2 变更 | 迁移行为 |
|---|---|
| 保留同名兼容字段 | 旧值递归迁移，跳过 v2 初始化表达式 |
| 新增字段 | 取类型零值；字段带 `@Default(<literal>)` 时取注解值 |
| 删除字段 | 丢弃；stderr 打印 `` [wang] hot-swap: dropped field <name> `` |
| 字段类型不兼容 | 拒绝换装 + 回滚，诊断命名字段与 expected/found 类型 |
| 类被删除/重命名 | 拒绝换装 + 回滚 |

新增的 class 字段按声明递归构造。例如旧 `Room` 新增 `stats: Stats;`，而 `Stats` 声明 `@Default(3) level: int; name: string;`，则迁移后 `room.stats.level` 为 3、名字为空串。不同房间各有独立的新实例，不执行新 hot 初始式。缺少隐式零值（例如枚举）、越界注解、循环依赖、嵌套超过 32 层或单次新增超过 65,536 个字段均拒绝。紧凑值 `struct` 不是可迁移的 class 引用。

**新增枚举字段需显式指定成员。** 例如新增状态字段时，在未标记的 class 内写 `@Default(member = "Ready") phase: Phase;`，其中 `enum Phase { Idle = 0, Ready = 7 }`。旧实例换入后得到 `Phase.Ready`（7），不是 0，也不执行新 hot 初始式。新建嵌套 class 的字段同样适用。注解语法也接受 `member = Ready`，名称区分大小写，仅查找该字段确切类型所属的普通枚举。

- 在迁移实际需要构造新字段时检查。无默认、错误成员、重复默认、数字、位置字符串或 `value = "Ready"` 都不是枚举默认值；拒绝候选时诊断指出字段路径，旧程序仍可用。冷初始化仍需要普通的合法构造表达式。
- 已有字段永远保留兼容的当前成员，不重新套用默认值。即使新默认有效，也不能替代被删除、改名或重编码的旧成员。此规则不支持带载荷枚举，不改变 `@WangSchema` 或 `@WangRecord` 的类型范围。

List/Array/Set/Queue 元素及 Map 键值递归迁移；枚举要同时保留类型、成员名和编码。JSON、bytes 复制内容；同一对象的明确类型槽位与 `any` 擦除槽位（含嵌套字段）共享一个候选副本。允许保留不可变擦除标量；其它无法隔离的擦除状态在执行候选初始化前拒绝。模式不兼容诊断携带 `E_HOT_SCHEMA_INCOMPATIBLE` 并指出状态路径。

支持快照的状态在失败时保留旧数据、VM 随机状态和原项目。这不是跨进程事务，不能撤销 I/O、宿主调用、已启动的任务或显式共享句柄的副作用。不要在初始化中执行不可逆操作。擦除槽位回归见 [f4_erased_reload.rs](../crates/wang-core/tests/f4_erased_reload.rs)。

回归：`cargo test -p wang-core --test hot_transactions`。在同一 VM 中交替成功换装 1,000 次，每次分别注入字段冲突和污染候选队列后初始化失败，并调用仍在服务的上一份已提交代码。该测试不替代并发在途任务、签名校验、设备端或 72 小时长稳。

当前示例（`examples/hotpatch/`）：v1 `Room { hp: int; owner: string }` → v2 `Room { hp: int; @Default(3) level: int }`。此前用旧拼写 `@default` 端到端实测换装后的 v2 行：

```text
v2 c=4 hp=120 level=3 label=v2-room extra=7
```

`hp=120` 由 v1 旧值累加而来，`level=3` 取当时的 `@default(3)`，`owner` 已丢弃；stderr：

```text
[wang] hot-swap: dropped field owner
```

不兼容包（`hp` 由 int 改 string）拒绝证据（stderr 原文）：

```text
[wang] hot-swap rejected: `room.hp`: expected string, found int; old module kept serving
```

此时 stdout 不出现坏包的 `bad` 输出，v2 继续服务，进程 PID 不变。

#### 稳定字段 ID：显式声明的版本化 Schema

同一 VM 中，选择稳定字段 ID 的类可在字段重排或改名后保留旧值。先在初始版本发布 ID：

```wang
@WangSchema(id = "game.room", version = 1)
class Room {
    @WangField(id = 1)
    hp: int;
    @WangField(id = 2)
    owner: string;
}
```

新版将 `hp` 改名为 `health`、移除 `owner` 并添加 `level`：

```wang
@WangSchema(id = "game.room", version = 2)
@WangReservedField(id = 2)
class Room {
    @WangField(id = 3)
    @Default(3)
    level: int;
    @WangField(id = 1)
    health: int;
}
```

- `health` 读取旧 ID 1 的值，不读取新版初始式；新 ID 3 取默认值 3；ID 2 退役且后续版本必须持续声明为保留。
- 标记限于非泛型 `class`，字段必须有唯一 ID，且限于布尔、整数、标量浮点、字符串、自有 bytes 和 JSON。同一工程的 schema ID 必须唯一，使用 1–128 个 ASCII 字母、数字、点、下划线或连字符；版本和字段 ID 均为正 uint32。用普通 `wang check` 可发现无效声明（`E_HOT_SCHEMA_INVALID`）。
- 字段换名、增删、新增保留 ID 需要提高版本；只重排不需要。已保留的 ID 不得再用或移除。相同 ID 的字段类型必须保持一致，不支持自动类型转换。已安装的类不能在热更中删除、整类改名、更改依赖路径、换 schema ID，或由有标记切换为无标记（反之亦然）。
- 即使当前没有这个类的实例，也会在运行候选初始化器之前拒绝不兼容换装（`E_HOT_SCHEMA_INCOMPATIBLE`）。无标记的类继续按旧规则迁移。冷加载开启新一段历史；不能保证跨进程持久化，也不生成持久化格式或原生 ABI，不支持用户迁移钩子。

同一 VM 的源码热重载进程内验证：`cargo test -p wang-core --test f4_stable_field_ids`。WBC `.wanglib` 热更只复制同名同类型 `hot var`，不执行本节的 class/字段级 schema 迁移。这些测试不替代真实 BlackEngine、APK、iOS 或 Web 宿主验收。

### 1.7 原生插件宿主的边界

Cranelift hosted runtime 与 Windows x64 自链接 PE 可在设置 `WANG_PLUGIN` 时装载 `WANGWBC1` `.wanglib`；`WANG_PLUGIN_ONCE=1` 只装一次。`--no-plugins` 关闭原生插件引导。`wang_host_run` / `wang_host_run_watch`（及带模块 allow-list 的 `wang_host_run_with_modules` / `wang_host_run_watch_with_modules`）只接受 `WANGWBC1`，旧 `WANGLIB\x01/\x02` 在安装前以退出码 2 拒绝。Windows 的 [专门验证](../scripts/verify-windows-player.ps1) 观察同一进程 v1→v2 正常退出；这里替换的是 WBC VM 插件，不会重写 AOT 机器码。默认监听模式与 CLI 共用 `WbcArchiveWatch` 内容观测，按实际解码的字节判断变化。仅触碰时间戳不会重启；保留时间戳和长度的真实替换仍可生效。轮询读取整份归档，但未变化时不装入整份字节。当前通用 host/Embed 路径对“合法但目标不匹配的已知 target”尚未做宿主角色拒绝（gap；签名更新 admission 会精确校验 target）；Windows 本机已有 WBC watch/legacy 拒绝证据，未测其它平台。

验收要观察**同一进程**执行 v1、接收更新、执行 v2，并检查退出码。WBC 直接重载与原生宿主引导是不同测试，不能互相代替。见 [Cranelift 插件说明](aot-cranelift.md)。

`.wanglib` 是 WBC `wanglib/1` 容器：magic `WANGWBC1`，运行时 `wbc/1`。`--format` 选择与旧源码归档生产路径已移除。

### 1.8 并发换装安全 [implemented 于单解释线程模型]（2026-12-08 并发压测实测）

- watcher 只在 `Vm::run` 的可重启 `main` 根帧语句边界取走候选；嵌套函数仍按旧代完整返回。命名的 `Vm::run_function` 不消费 watcher，正常返回原代结果；嵌入宿主在调用结束后显式 `load`。要让长期服务换装，在可重启的 `main` 循环下调用有限处理体；不会截断从不返回的嵌套函数。
- 在 `main` 根帧写 `while (serve_one()) {}` 时，若条件已完整返回真且循环体没有可执行语句，VM 在下一次求值前也会尝试取一次候选。旧请求先完成，再决定是否由新入口接手；候选被拒则旧循环继续。首次求值不重复检查，返回假不会额外取候选。这个规则不扩展到非空循环体、初始化、命名宿主调用或嵌套函数的循环。
- 已入队的原生 VM worker 持有提交时的 `CheckedProject`，包括旧模块号、旧代码和其独立解释器状态。新入口派发的任务取新版本；旧 worker 后续再派发的子任务仍从其旧 VM 取快照。
- 待装载程序存于互斥槽；`load` 同步完成——成功才整体替换工程/全局/函数/结构表，失败整体回滚；装载失败只打 stderr 诊断，不 panic 终止进程。
- 边界：一个 VM 实例仍由单个解释线程拥有；不在 C 宿主中并发调用同一实例。保留式换装的候选初始化阶段禁止 `wang func` 和 `Task.Launch*` 派发，返回 `E_HOT_RELOAD_UNCOMMITTED_TASK`；需把派发挪到成功装载后的入口。冷装载不受此限制。同步外部 I/O、宿主调用或已共享句柄的写入仍不承诺回滚；可挂起任务的热迁移仍不支持。网络句柄等宿主资源不自动重建。

**保留式热更的文件与进程操作。** 已有程序时，候选全局初始化实际执行到 `Sys.Fs*`、`Sys.Os*`、`Sys.Exec`、`Io.ReadBytes`、`Io.WriteBytes` 或原始 `Fs.*` 的非观察操作，会以 `E_HOT_RELOAD_UNCOMMITTED_IO` 拒绝本次安装。原始 `Fs` 仅保留 `ReadToString`、`Exists`、`ListDir`、`Cwd`、`Canonicalize` 的既有行为。`Sys` 的文件和系统操作即使看似只读也可能建立共享状态，所以包括经 `fs`、`io`、`os` 库或别名间接到达的相应调用。拒绝发生在实参正常求值之后、实际操作之前；导入、未执行的分支及跳过的旧热变量初始式不会单独导致拒绝。

请把这些操作移到提交后的入口函数。首装（包括没有旧程序的保留式装载）和显式冷装载不变。失败仍由旧代码服务。此门禁不提供文件系统快照，不回滚访问时间、已求值实参的其他副作用、标准输入输出、网络或任意外部行为，也不扩大模块或文件权限。

Windows 真 VM 门闩回归：`cargo test -p wang-core --test f4_hot_publication`。发布线程在旧调用中交付候选：旧调用先完整返回，停候 worker 按重排前模块执行，而新入口启动的 worker 按新模块执行。连续 80 次不兼容 admission 拒绝未创建 worker、未改共享旧标记或换装计数，随后成功代可正常派发。

既有并发压测脚本 `tests\hotswap-concurrent.ps1`：3 个 worker job 持续调用插件业务函数，期间 v1 → v2 换装，再覆盖不兼容包；断言在飞 v1 job 跑完旧快照、新 job 跑 v2、无 panic/无失败 job、hot 计数延续、bad 被拒绝后 v2 继续服务。

### 1.9 常驻服务动态切业务插件实测 [implemented 解释器 VM + AOT 宿主路径]（2026-12-08 端到端实测）

`tests\hotswap-server.ps1`：长跑 TCP 回环服务，业务体在插件内；3 个 runspace 客户端持续发请求，中途 v1 → v2，再覆盖不兼容 bad 包。实测统计（debug 构建）：

| 阶段 | 断言 |
|---|---|
| v1 基线 | 响应带 `v1` 标签，hot 计数累加 |
| 换装 v2 | 响应切到 `v2` 标签；计数从 v1 延续（不重置）；进程 PID 不变 |
| 覆盖 bad | 拒绝诊断命名冲突槽位；v2 继续应答；bad 不产生任何响应 |
| 全程 | 最终失败请求数为 0 |

fixture：`examples/hotpatch/SrvV1.wang` / `SrvV2.wang` / `SrvBad.wang`。服务端为顺序 accept 循环；监听句柄用 `hot var listener: int` 保留，避免换装重启 `main` 后重绑同一端口；连接句柄本身不迁移。

### 1.10 插件 capability gating [partial / 剩余缺口]

旧源码归档 header 的 `required` / `policy` 字段与 `LibPackage::check_capabilities` 已随 `WANGLIB\x01` 格式物理删除。当前 `WANGWBC1` 容器以可选 section 9 `capabilities` 承载 `Lib2Image.required_capabilities`：`hybrid::build::build_lib2_inner` 从 `project.required_capabilities() ∪ referenced_capabilities()` 收集（含模块根与 `Ffi` / `NativePointer`），排序去重写出；`encode` / `decode` 校验名称非空、唯一且数量 ≤ 4096，非法载荷以 `Lib2Error::InvalidCapabilities` 拒绝。可选 section 10 `policy` 承载 `Lib2Image.policy: Option<ModulePolicy>` JSON 快照：`build_lib2_inner` 在 `build.allowed_modules` 为 `Some` 时写出排序 allow 与排序裁剪 deny（显式空 profile 通过 `profiles.default` 保留），非法 JSON 以 `Lib2Error::InvalidPolicy` 拒绝。

装载前校验：`Vm::load_hybrid_module` / `reload_hybrid_module` 与 watch 热更用 `check_wbc_capabilities` 同时校验宿主 `allowed_modules`（设置时）与归档内 profile 策略（非默认快照按 `effective_allow(None)`），越界以 `E_MODULE_DENIED`（无 profile 名时文案 `exceeds the archive profile policy`，有 section 11 所选 profile 名时文案 `module <X> not allowed by profile <Y>`）在装载前拒绝；`wang-embed::WangEngine::install_archive` 解码 `Lib2Image` 后以 `admit_wbc_capabilities` 按 `allow_ffi` / `allow_native_pointer`、非空 `host.allowed_modules` 与归档内 profile 策略校验，拒绝返回 `Compile` 3 且保留旧镜像。

现状与剩余缺口：容器在 section 11 携带所选 profile 名（归档策略拒绝时给出 `module <X> not allowed by profile <Y>` 诊断），在 section 12 携带静态路径清单（宿主 `allowed_paths` 安装前预检）；`wang-host` 路径式 C ABI 的 `wang_host_run_with_modules` / `wang_host_run_watch_with_modules` / `wang_host_run_with_policy` 与 C 会话 ABI `wang_host_session_create_with_modules` / `wang_host_session_create_with_policy`（默认 `create` 保持不限制）已按 `required_capabilities` 与静态路径清单执行模块/路径预安装准入（拒绝 3，无效名单 1），未传名单的 `wang_host_run[_watch]` 保持不限制；`HostedArchiveSession::open_with_policy` 接受宿主 manifest `HostPolicy`（模块策略、profile 名与 `allowed_paths`）并在 open/apply 预检；WBC extern 宿主回调在安装时绑定 `EmbedHost` 回调并由 `register_host_fn` 刷新，未绑定调用返回运行时错误；物理设备与 Google Play 签名/政策不再作为 1.0.0 门禁；本机/Kiri/Simulator/Emulator 可复现证据为准。

- 构建期保证：`wang build --mode lib --profile NAME` / `wang build --profile NAME` 用所选 profile 检查并降低，禁用模块会在检查/lowering 阶段拒绝（`module-gating` M3/M10）；归档记录所需 capability 集合与 section 10 profile 策略快照，并记录所选 profile 名（section 11）。
- 后续目标：容器/sidecar 记录静态路径清单（按 profile 名诊断已通过 section 11 落地），宿主在安装/替换前继续复用失败保留旧代路径（`module-gating` M7、`hot-reload-modules` R14）。
- 测试口径：`crates/wang-core/tests/wbc_memory_lifecycle.rs`（11 项，含 `vm_hybrid_load_enforces_wbc_capability_policy`、`wbc_extern_call_lowers_to_call_native_and_dispatches_registered_native` 与 `wbc_archive_profile_policy_snapshot_is_enforced_before_load`）、`crates/wang-embed/tests/embed_test.rs` 的 `wbc_capability_metadata_enforces_host_allow_list_before_install` / `wbc_extern_callback_binds_and_dispatches` / `wbc_archive_profile_policy_snapshot_is_enforced_by_embed`、`crates/wang-host/tests/wbc_modules.rs`（4 项）与 `hybrid/container.rs` capability 编解码拒绝用例覆盖 WBC 归档 gate；`crates/wang-core/tests/wanglib_gate.rs` 仍只测源码 VM 模块策略（`build_script` + `Vm::set_allowed_modules`），不能替代 WBC gate。

## 2. 语义边界：重载时各类状态的命运

| 状态位置 | 示例 | 重载（`preserve_hot = true`）时的命运 | 依据 |
|---|---|---|---|
| hot 全局 | `hot var hp: int = 100;` | 兼容则按 §1.6 迁移保留，跳过初始化；不兼容拒绝换装并回滚，旧模块继续服务 | `interp.rs` `load` / `migrate_hot_value` |
| 非 hot 可变全局 | `var tick: int = 0;` | 重置为类型默认值，重新执行初始化表达式 | `interp.rs` `load` |
| 不可变全局 | `let MAX_LEVEL = 60;` | 重载后按新工程的初始化表达式重建，不保留旧值 | `interp.rs` `load` |
| 局部变量 | 函数体内 `let k = 3;` / `var y = 2;` | 不跨重载保留；换入后从新 `main` 重新开始，旧栈帧在安全点回卷时丢弃 | `interp.rs` 作用域表；`Vm::run` reload 分支 |
| 方法栈 / 在途调用帧 | 正在执行的函数调用链 | 在语句安全点检测到新 program 后，当前调用链以 reload 标记回卷并丢弃；不会出现旧帧继续执行旧函数体的长期共存 | `interp.rs` `exec_stmt` / `run`；watcher `publish_reload` |

> 已知边界：当前重载是**整工程替换**。若脚本在持有资源（网络连接、文件句柄、协程）的状态下被替换，旧资源的析构时机没有专门保证。wasm32 下协程是单线程 FIFO 延迟任务，重载会丢弃尚未排空的旧队列；native 下协程由独立线程跑独立 VM 实例。

## 3. 一致性规则

### 3.1 hot 变量的约束 [implemented 机制，约束为使用规范]

能放进 `hot var` 的状态应满足：

- **可复制、可比较**：保留路径只做类型匹配与值克隆，不做深序列化；容器内若持有循环引用，克隆行为受 `Rc<RefCell<..>>` 引用计数约束。
- **幂等**：重载后脚本从 `main` 重新进入，hot 变量承载的是跨轮次必须延续的状态（血量、累计计数、缓存）；不承载只能在单次运行内推导的临时量。
- **类型稳定**：热修时不要改 hot 变量的类型；改类型会命中"不兼容 → 拒绝换装 + 回滚"，旧模块继续服务但新版装不上，需要走重启或迁移钩子。

### 3.2 版本化迁移钩子 [planned]

> 尚未实现。规划注解形式：`@hot_migrate(version = 2)`。

- 每个 hot 全局带一个版本号；旧值进入新工程时，若版本落后，按注册的迁移钩子从旧版本值转换到新版本值，而不是直接回退默认值。
- 钩子链按版本顺序执行；无法迁移的值回退默认值并产生诊断。
- 该能力依赖第 4 节的模块级元数据与反射表（`checker.rs` 的 `Reflection`）落地。

## 4. 模块装载/卸载设计 [基础实现 completed，按模块增量 planned]

### 4.1 现状：整代替换已实现，CLI 监听为全量重建

WBC `.wanglib` 路径已实现整代方法表改绑（§1.5）：`HybridRegistry::load` 在执行候选初始化与预检后 `bind`/`rebind` 到新代，旧代库归档至在途帧退出后回收；兼容 `hot var` 按同名同类型复制。回归测试覆盖旧代导出消失、新代导出可调用、旧代拒绝与句柄表跨代有效。

源码 `wang run -w` 每次检测到变化仍调用 `build(path)`：`loader::load` 从入口文件开始**重新解析全部模块**，checker 重新检查整个工程，再由 VM 在语句安全点通过 `Vm::load(new, true)` 整体替换函数表、结构体表、全局表并重启 `main`。两条路径都是整工程/整代重建，不是按单 module 粒度的 AST 局部替换，也没有旧模块析构回调与跨模块引用失效检测。

### 4.2 目标设计：按模块增量装卸（在整包替换之上）

> 以下为规划方案 [planned]，对应 `openspec/specs/hot-reload-modules/spec.md`。

**模块标识与符号表版本**

- 每个模块有稳定 `module id`（文件路径 + 包名派生），模块内符号以 `模块 id + 符号名` 为键。
- 每个模块维护符号表版本号；重建时只对内容哈希变化的模块重新检查，产出新版本符号表。

**两阶段切换**

1. **装载阶段**：编译新模块版本，构建新符号表；先不替换 VM 中的旧表。
2. **校验阶段**：检查跨模块引用——被调用函数签名、被实例化结构体字段、被访问全局是否兼容；不兼容则拒绝本次热更并保留旧版本。
3. **切换阶段**：无在途帧占用旧模块时，把旧模块符号表替换为新版本；旧模块进入析构流程（释放其持有的宿主资源回调）。

**活跃帧保护**

- 记录每个函数帧所属的模块版本；旧版本模块只要仍有在途帧，就保留代码与数据直到帧退出。
- 新调用一律走新版本；跨版本调用通过符号表版本路由，不允许旧帧直接进入新函数体。

**引用失效检测**

- 结构体字段增删、函数签名变更属于不兼容变更：校验阶段报错，提示需要走重启流程或迁移钩子。
- 兼容变更（函数体修改、内部局部变量调整、新增可选字段）允许模块级替换。

### 4.3 验收标准（模块级热更）[planned]

- 工程含两个以上模块；只修改其中一个模块的函数体，触发热更后：
  - 仅该模块被重新检查与替换，其他模块的 VM 帧与符号表不失效；
  - 其他模块中正在执行的调用链继续使用旧版本直到帧退出；
  - `reload_count` 增加，日志标明替换的模块 id；
  - 输出与手动重启后的结果在兼容变更下一致。
- 不兼容变更（签名/字段变更）被校验阶段拒绝，旧版本继续运行并给出诊断。

## 5. 后端与客户端热更场景

### 5.1 游戏服务器 [planned 场景落地，hot var 机制已实现]

| 场景 | hot var 放什么 | 不能热更 / 需走重启的部分 |
|---|---|---|
| 战斗逻辑热修 | 房间内玩家血量、连击数、战斗阶段标记等跨轮次状态 | 协议结构、网络消息序列化格式；连接句柄本身 |
| 配置热更 | 缓存的数值表副本（热更后由脚本重新加载配置覆盖） | 配置文件 schema 的不兼容变更 |
| 脚本化 AI |  AI 状态机当前状态、仇恨目标引用、累计仇恨值 | 行为树节点签名变更；与原生引擎交互的 extern 接口签名 |

策略：服务器进程常驻，逻辑模块走模块级热更（第 4 节）；hot var 只存必须延续的会话状态。不兼容改动（函数签名、字段增删、协议字段）不在热更内处理，按发版重启流程发布。

### 5.2 客户端 [planned 场景落地，hot var 机制已实现]

| 场景 | hot var 放什么 | 不能热更 / 需走重启的部分 |
|---|---|---|
| UI 脚本 | 当前面板状态、输入焦点、暂存的表单值 | UI 控件原生类型、布局树结构、引擎侧组件绑定 |
| 数值表 | 运行中缓存的表数据，热更后刷新 | 表结构字段增删；与存档格式耦合的持久化字段 |

策略：客户端热更限于脚本层表现逻辑与数值；原生对象、场景资源、存档结构不随脚本热更。签名变更或字段增删一律提示重启客户端。

### 5.3 变更类型处理策略（通用）

| 变更类型 | 处理 |
|---|---|
| 函数体修改（签名不变） | 兼容，允许热更（当前实现为整工程替换；模块级替换见第 4 节） |
| 新增函数 / 新增可选字段 | 兼容，校验通过后可热更 |
| 修改函数参数类型 / 返回类型 | 不兼容，拒绝热更，需重启或迁移钩子 |
| 删除/重命名字段 | 删除字段兼容：旧值丢弃并记 dropped 行；重名字段按不兼容处理 | 字段改名按新字段+删除字段对待 |
| 改变字段类型 | 不兼容，拒绝热更并回滚，旧模块继续服务；需重启或迁移钩子 |
| hot 全局改类型 | 不兼容；拒绝换装 + 回滚，规划走 `@hot_migrate` |

## 6. 实操：验证进程内热重载

> 用仓库已构建的 `target\debug\wang.exe`，或先 `cargo build`。下列步骤不创建测试文件，脚本内容直接写在你自己的工程目录里。

1. 准备一个单文件脚本 `hot.wang`：

```wang
hot var counter: int = 0;
var log: string = "boot";

fn main() {
    counter += 1;
    Io.Println("tick = {counter}, log = {log}");
}
```

2. 第一个终端启动监听：

```powershell
.\target\debug\wang.exe run hot.wang -w
```

首轮输出 `tick = 1, log = boot`，随后等待文件变化。

3. 第二个终端修改 `log` 的初始值（或函数体内输出文本），保存。观察第一个终端出现类似：

```text
[wang] published new program (1 module(s)) in 3 ms
tick = 2, log = edited
```

4. 核对行为：
   - `counter`（hot）跨重载累加：第二次为 2，第三次为 3；
   - `log`（非 hot）每次重载回到新文件中的初始值；
   - 再改 `hot var counter` 的类型（例如改成 `float64`），类型不匹配，本次换装被拒绝并回滚，旧模块继续服务。

5. 验证失败回滚：把替换包改成字段类型冲突（见 `examples/hotpatch/Bad.wang`），装载被拒绝，旧工程状态不被替换，诊断通过 stderr 的 `hot-swap rejected` 行输出。端到端一键脚本：`pwsh tests\hotswap-smoke.ps1`。并发压测与常驻服务换装分别走 `pwsh tests\hotswap-concurrent.ps1`、`pwsh tests\hotswap-server.ps1`（三者均退出码 0 全绿）。

## 归档发布

打包到现有归档路径时，构建器先独占创建同目录临时文件，完整写入后再替换。目标被占用或无法替换时，旧产物仍可用；构建器只清理自己创建的临时文件。多个发布者的版本顺序仍需外部协调。
