# Cranelift AOT：`wang build` 与 `wang build-bin`

> 已写待验：只读反射元数据（含混合动态参数）、字符串数组显示和[反射裁剪证据](native-retention.md)。修改了 `runtime_types.c`，集中验收须先重建目标运行时；不能直接用旧预编译对象。

> **Windows x64 开发机更新：** `wang_hex_decode` 由 FS 移至 types。拉取后先在同一检出执行 `pwsh -NoProfile -File scripts/build-aot-runtime.ps1`，整条命令成功后再 `cargo build --locked -p wang-cli`。脚本不加 `-Force` 也会逐个重建，失败时不要复用中间对象。构建会检查实际选中的 FS／types 各自定义了正确的十六进制函数；缺少伴随对象时的警告仍表示产物不完整。这个检查不能证明同一 ABI 的所有内容都是最新的。已生成的 PE 须重新构建。

> **macOS/Linux 交叉宿主：** 四个 Win64 freestanding COFF 运行时对象已入库；执行 `scripts/build-aot-runtime-cross.sh` 可用 clang 逐字节复现并刷新（`chkstk.gnu.s` 经 clang IAS 汇编后由既有 `scripts/merge_chkstk.py` 合并 `__chkstk/_chkstk`，当前资产即该脚本产物并在 Windows 真机实跑交叉 PE 通过）。无需 Windows SDK；`wang build[-bin] ... --target windows|windows-gnu --no-plugins` 直接生成 PE。

> **只更新 types 时：** 若 FS、sync、log 已与本检出匹配，执行 `pwsh -NoProfile -File scripts/build-aot-runtime.ps1 -TypesOnly` 再构建 CLI，无需重编另外三件。与 `-Force` 互斥。构建会核对实际选中的 types 对象与 [本地输入清单](../crates/wang-aot/build_support/windows_types.inputs) 的源码标识；旧手工对象缺少标识时也必须刷新。切分支、回退或改变输入文件换行后按目标检出刷新。暂存文件已被占用时不覆盖；先确认没有在编译，才处理上次中断留下的 `.runtime-types-x64-windows.stage`。不据此证明其他对象、编译选项或工具链版本一致。

> 当前 Windows x64 测试口径见 [测试运行器](testing.md) 和 [稳定计划](../PLAN.md)。以下各日期普查保留作历史快照，不代表当前可用命令。

2026-12-13，Windows x64 原生测试：`fs.normalize` 使用沙箱路径解析；`fs.join` 从根拼接相对路径并消解点段，末尾的 `..` 不留下多余分隔符；`io.read` 与 `Reader.read_chunk` 的请求上限均截到 1–1,048,576 字节。修改 `runtime_types.c` 后，先用 `pwsh -NoProfile -File scripts/build-aot-runtime.ps1 -Force` 重建对象，再重新编译 CLI 后验证。

> 状态：**[implemented: core subset]**。`wang build-bin` 有两条互斥后端：**native**（Cranelift 发射目标文件 + 链接原生可执行文件）与 **vm**（当前运行时 + 内嵌 `WANGWBC1` 载荷，WBC 解释执行；要求完整 WBC lowering）。后端由 `--backend native|vm` 选择，默认 `native`。
>
> `wang build` 与 `wang build --target native` 的 server/app 模式只走 Cranelift，不走 `auto` 降级。旧源码导出已删除，见[迁移说明及 BlackEngine 风险](aot.md#consumers)。

## 0. 两条后端路径与边界

| 维度 | native 后端（Cranelift AOT） | vm 后端（自包含 bundle） |
|---|---|---|
| 产物 | 单文件原生可执行文件 | 当前 `wang` 运行时副本 + 尾部 `WANGWBC1` 载荷 + `WANGBIN\x01` 固定 trailer |
| 执行方式 | 机器码直跑，无解释器 | 启动时读 trailer，负载交给内置 VM 解释执行 |
| 工具链依赖 | Windows x64（MSVC/GNU）本机与跨宿主自链接 PE 均用内置目标文件与 in-tree 链接器；其余平台依赖目标工具链（MSVC、`cc` / `$CC` 或 `TARGET_CC`） | **零工具链**：不调用编译器、链接器，不依赖同目录运行时文件；读取 `current_exe()` |
| 语言覆盖 | 本文 3.1 子集；3.2 特性构建期报错 | 完整语言面（与解释器一致） |
| 性能定位 | 接近原生；无解释器分派与堆值装箱成本 | 解释器级别；启动与内存成本等于运行时本身 |
| 产物体积（本机 debug，hello，见 §7） | 0.14 MB（`--no-plugins`）/ 8.91 MB（内嵌宿主） | 25.48 MB（内嵌整个 debug 运行时） |
| 失败语义 | 见 §3.2 与 §8：错误结构化分类；所有原生错误均显式失败 | 不触发原生代码生成；打包失败按 IO/归档错误上报 |

**禁止自动降级**：`native` 路径失败即报错，不生成 VM 包。`vm` 路径不尝试原生编译，直接打 bundle。`--vm` 是不能与 `--backend` 同用的显式简写；`--runtime` 仅能指定已显式选择的 VM 运行时。

## 1. 为什么单独写 Cranelift 后端

Go 式 AOT 的核心不是“把源码塞进可执行文件”，而是：

- 构建期完成类型检查和机器码生成；
- 产物是单个原生二进制，启动不解析源码；
- 内存占用接近原生程序，不背负完整解释器；
- 可以用目标三元组交叉编译；
- 构建缓存只保留可复用的目标文件，不反复编译运行时。

显式 `build-bin --backend vm` 是 “wang 运行时 + 尾部 `WANGWBC1` WBC 镜像”：启动时读 trailer，把负载交给 WBC/VM。它打包快，但要求完整 WBC lowering（存在未降低/跳过函数时以 `E_WBC_INCOMPLETE` 失败）；不是 AOT，内存和启动成本都是解释器成本。

Cranelift 后端把 `CheckedProject` 直接降到 Cranelift IR，发射 COFF / ELF / Mach-O 目标文件，再链接一个小型 C 运行时。不经过 C++ 代码生成。

## 2. 流水线

```text
.wang source
  → lexer / parser
  → checker（CheckedProject：类型表、符号解析、函数体）
  → wang-aot：AST → Cranelift IR
  → cranelift-object：COFF / ELF / Mach-O
  → C 运行时 runtime.c（字符串、打印、插件 bootstrap）
  → Windows x64 内置 COFF 链接器，或对应目标的托管工具链（MSVC / cc / TARGET_CC）
  → 单文件原生二进制
```

关键文件：

| 文件 | 职责 |
|---|---|
| `crates/wang-aot/src/lib.rs` | 可达函数收集、签名、表达式/语句 lowering、`main` 包装、对象发射、链接 |
| `crates/wang-aot/src/runtime.c` | `WangStr`、字符串拼接/格式化、`Io.Print*`、panic、插件 bootstrap |
| `crates/wang-cli/src/main.rs` | `build-bin` 参数与 AOT/`--vm` 分流 |
| `crates/wang-cli/src/native_test.rs` | `wang test --native`：测试发现、`build_test_bin` 调用、结果解析与汇总 |
| `crates/wang-core/src/checker.rs` | 共享的 `CheckedProject`、`FnDef`、`Res` |

## 3. 当前支持子集

### 3.1 已实现

布尔形参支持直接传入 `Map.Has` 和 `Set.Has`。运行时的 64 位槽与 Wang 函数的布尔参数按被调签名转换；回归见 `tests/BoolSlot.test.wang`。

- `fn main()`，无参数；返回 `void`、`bool` 或整数时映射为进程退出码。
- 顶层普通函数：参数和返回值支持 `int` / `uint` / `bool` / `float` / `string`。
- `let` / `var`、局部变量、变量遮蔽、作用域。
- 赋值：`=`、`+=`、`-=`、`*=`、`/=`、`%=`。
- 控制流：`if` / `else`、`while`、`for i in start..end`、`break`、`continue`、`return`。
- 表达式：整数、浮点、布尔、字符串字面量、字符串插值 `"{expr}"`、变量、一元 `-` / `!`、算术、比较、`&&` / `||`、cast、函数调用。
- 字符串：`+`、`==` / `!=`、`<` / `<=` / `>` / `>=`；插值中的 `int` / `uint` / `float` / `bool` / `string` 会转字符串。
- 内建：`Io.Print`、`Io.Println`，支持 `string` / 整数 / 浮点 / `bool`；`Io.ReadLine` 从宿主 stdin 读一行（剥尾部 `\r`/`\n`，EOF/错误返回空串，与解释器宿主一致），freestanding PE 未绑定 stdin 返回空串；`Io.ReadAllStdin` 读取 stdin 直到 EOF 的完整文本（保留换行与空行，freestanding Win64 PE 通过 Win32 `ReadFile` 读取，其余平台用 `fread`/`read_to_end`）；`Io.ReadChunk(max: int64) -> bytes` 非 EOF 阻塞分片读取（单次系统 `ReadFile`/`read` 至多返回 `max` 字节，适合 LSP/stdio 增量协议，与解释器宿主一致）。
- 断言：`Assert(cond)`、`AssertEq(a, b)`、`AssertNe(a, b)`，比较支持整数 / 浮点 / `bool` / `string`；失败时记录诊断并标记用例失败（语义见 §4.2）。`panic` 仍未支持。
- 编码：`Crypto.HexEncode(string) -> string`（小写 hex）、`Crypto.HexDecode(string) -> string`。解码器为切片实现：非法 hex 字符所在字节对跳过；解释器在非法输入上报错，native 不报错（差异见 §4.2 限制）。`Crypto.Sha256` / `Crypto.Sha512` / `Crypto.Sha1` / `Crypto.Sha256Hex` / `Crypto.Sha1Hex` 与 Base64 编解码由 `runtime_types.c`/`runtime.c` 提供并覆盖 VM、WBC、native 对拍。
- 内建 `math.*` 浮点函数（`Math.Pi()` 直接发出 float64 常量；整型数学实参按数值转换，不重解释位模式；布尔槽位比较统一宽度）：`Math.Abs` / `Math.Sqrt` / `Math.Floor` / `Math.Ceil` / `Math.Round` / `Math.Sin` / `Math.Cos` / `Math.Tan` / `Math.Exp` / `Math.Log` / `Math.Atan2` / `Math.Pow` / `Math.Min` / `Math.Max`；入参按解释器口径转 double，返回浮点。整数内建 `Math.Iabs` / `Math.Imin` / `Math.Imax` 亦可用（整数比较/取绝对值代码生成分支）。`Math.Random` / `Random.Float` 调用 `wang_math_random`，`Random.Int` 调用 `wang_random_int`；两者共享运行时 xorshift64 流（首个抽样按系统时钟播种，互斥自旋锁保护并发工作线程），`Random.Int(min,max)` 在 `max <= min` 时返回 `min` 且不抽数。
- 容器：字符串数组和 `List<string>` 的 `Join(sep)` 一次预分配，线性构造。数组、列表的 `Get`、`Remove`、`Pop` 按元素类型从槽位还原，包括浮点与布尔值。下标、Get、Set、Insert、Remove 越界或空 Pop 报运行时错误，不能静默返回零、截断位置或忽略写入。
- 递归调用与多层调用；只编译从 `main` 可达的函数。
- `wang func`、`Task.Launch`、`Task.LaunchWith`、`Task.LaunchScoped`、`Channel<T>`、`Task`、`Cancellation`；`send` / `receive` / `trySend` / `tryReceive` / `receiveOr` / `close` / `isClosed` / `len` / `capacity`。
- 协作取消：`Cancel.Token`、`token.cancel`、`Task.Cancel`、`Task.Join`、`isDone` / `isCompleted` / `isCancelled`；循环与阻塞通道等待会轮询取消标志。
- AOT 任务使用固定上限的 M:N 工作线程池（默认最多 32 个热线程，阻塞时按需增长到 1024），不再为每个 `wang func` 创建一条 OS 线程。
- 原生 `main(int argc, char** argv)` 包装器。

### 3.2 支持边界

早期的“不支持类和容器”结论已过期。具名类的构造、字段、方法，以及数组、列表和映射的实际覆盖见 `selfhost/gates/fixtures/arrays/Main.wang`；只读别名、队列等见 §3.5 的集合回归。不据此推导任意接口、泛型、反射、异步或容器组合均可编译。使用 `--backend native` 防止工具链缺失时切换到 VM；以具体用例的构建与执行结果为准。

#### 3.2.1 GC 模型差异（by-design，不是 unsupported）

AOT（Cranelift）后端走 bump arena / 所有权模型，**没有可达性追踪（tracing）GC**：不扫描栈/堆引用、不做 mark-and-sweep、也不移动存活对象。S0 后解释器同样拆除了收集器与 `gc.collect`；native 产物中不存在 `wang_gc_collect` 等 collector 符号，环引用回收语义在两端都**不适用**（设计内泄漏）。

- 与解释器一致的部分：无环对象由引用计数即时释放；`reachable`/存活对象计数、子对象保留等断言在两端口径相同。
- 历史差异：旧 `cycle collected` 输出随收集器一并废弃；不再有“native 恒为 0”的并列口径。
- 测试口径：涉及旧环回收的用例已随收集器删除，环引用应由应用主动断开。

遇到不支持的特性时，native 后端在构建期返回 `UnsupportedFeature` 错误（消息形如 `AOT does not support ...`）。这类错误**不可降级**：CLI 不会把它藏进 VM bundle，直接失败；要跑该程序需显式 `--backend vm`，或用 `wang run` 解释执行。`--target` 交叉构建失败同样直接上报。

### 3.3 原生构建错误分类

`wang_aot::build_bin` 返回结构化 `AotError`。调用方使用 `kind()` 区分缺少工具链、工具链失败、不支持的语言特性、内部链接器失败和配置错误，不按错误文本猜测。原生构建一律失败，不改用解释器。工具链建议随错误显示。

### 3.4 模块裁剪（`--prune` 与 `[modules].deny`）

`build-bin` 接受一份裁剪集合：清单 `[modules].deny`（含选中 `--profile` 的 `deny` 并集）自动汇入，CLI `--prune=<name>,...` 追加同名集合；二者 union 后存进 `Build.pruned_modules`，透传到 native 后端。

- 可达性扫描（`main` BFS）命中被裁模块的函数：编译期报错，不发射该函数体；
- 被裁模块的模块全局 / 静态数据从 `.wang.globals` 块与 load-time 初始化里剔除；
- 代码生成碰到被裁 builtin 命名空间（`json.*` / `math.*` …）调用：编译期报错，不生成 thunk 调用。

报错原文形如 `AOT: builtin module \`<ns>\` is pruned from the product; reference to \`<ns>.<fn>\` cannot be compiled` 或 `AOT: module \`<name>\` is pruned from the product; reachable function \`<key>\` cannot be linked`。这类错误属 `UnsupportedFeature` 级别，不可降级到 vm bundle。

裁剪只作用于 native 代码生成。例：`wang build-bin examples/Hello.wang --backend native --no-plugins --prune=json,os`。裁剪按模块源文件名（去掉扩展名，所有同名模块）或内置命名空间匹配，忽略 ASCII 大小写。它不改变清单权限检查，也不阻止前端检查被导入的源文件。CLI 的模块数是加载数，不是最终发射数。

显式指定 `--prune` 时禁止降级；与 `--backend vm`、`--vm` 或 `--runtime` 同用将报错。VM 包仍内嵌整份运行时与载荷。

Windows x64 由 `crates/wang-cli/tests/cli_tools.rs` 检查 PE；Kiri Linux x86_64 由 `scripts/verify-hosted-linux.ps1` 检查 ELF。导入带有全局字符串标记的模块，未裁版本必须含标记，显式裁剪后必须不含标记，两份产物都要输出 `kept`。如入口实际调用被裁模块的函数或被裁的 `Io`，则构建必须失败，不能生成替代产物。

**符号剔除边界（已写待验）**：运行时 ABI 目录不再一次性向对象声明全量符号；首次生成调用时才绑定该入口。保留路径、实际未定义符号与重定位、最终映像可见符号和字节数见[原生保留证据](native-retention.md)。仍需单独核对最终链接器合入的运行时节、数据和动态库。

### 3.5 Linux hosted 运行时

Linux 的 C 运行时按函数和数据分节，链接使用 `--gc-sections`。musl 目标需要目标 C 编译器及静态库，不是无工具链自链接。编译器根据可达调用分别导入同步、文件、时钟与环境、子进程、帧编解码、网络、接收窗口和 RPC 服务入口。裁剪粒度是入口域，不保证剔除同一入口内的每个分支，也不改变 VM 包。

在配置了 Rust musl 交叉工具链、Kiri 上已有 `alpine:3.20` 的 pwsh 中执行：

```powershell
pwsh -NoProfile -File scripts/verify-hosted-linux.ps1
pwsh -NoProfile -File scripts/verify-hosted-linux.ps1 -Full
```

脚本只用 Docker 的 `kiri` 上下文，在临时容器内安装 GCC、musl 头文件、binutils 和 file，不挂载仓库。模块门禁已写待验：检查 Linux x86_64 静态 ELF 与无插件原生产物的 `wang.pack.json`，核对 `retention.granularity = module`、入口及依赖模块状态、实际文件字节数。可选模块分别按启用和排除构建，检查其唯一数据标记、真实输出及禁止引用诊断。记录两份产物的大小，不假定每次裁切都能缩小对齐后的文件。

12 个能力探针分别构建并运行。脚本将 `nm` 可见的宿主入口按能力域聚合，只检查是否引入无关域，不要求固定函数名、数量或遍历路径。例如时钟、原子量不能拉入文件域，帧与纯内存程序不能拉入网络域，UDP 不能拉入 RPC 服务域。实际能力由程序行为断言；符号表不可观测时不把空结果当成裁切成功。此项观察针对门禁构建的 ELF，不要求分发清单保存符号表。

另核对 argv、条件变量和文件访问、固定时钟日志 stdout / stderr 的原始字节，以及 VM 和 native 中 13 个错误场景的非零退出和诊断（包括已结束的 arena、非法释放、空地址、读超时、窗口越界、缺库和占位符错误）。加 `-Full` 后再复制测试范围内的 Wang 源文件并运行解释器及 native 严格套件；仍有 unsupported 时按失败退出。

2026-12-13，原先 Linux 不支持的 7 个文件全部通过；新增帧扩容、UTF-8 日志及自举模块图、类身份与原始字符串回归后，严格套件结果如下。跳过项按解释器报告统计，不将平台限定用例算作通过。

| 目标 | 解释器通过 / 跳过 | native 通过 / 失败 / 不支持 | native 文件 |
|---|---:|---:|---:|
| Kiri Linux x86_64 musl | 56,124 / 2 | 56,124 / 0 / 0 | 156 |
| Windows x64 | 56,122 / 4 | 56,122 / 0 / 0 | 155 |

两端各发现 56,126 项，包含 `tests/eval_order.test.wang`、`tests/array_parity.test.wang`、`tests/selfhost_project.test.wang`、`tests/json_paths.test.wang`、`tests/replace_unicode.test.wang` 各 2 项、`tests/selfhost_compile.test.wang` 10 项和 `tests/native_string_order.test.wang` 1 项。Windows freestanding 的 `wang_str_cmp` 按无符号 UTF-8 字节逐一比较，共同前缀相等再看长度；不在内嵌零字节处停止。旧实现把高位为 1 的字节当成负数，导致自举编译器将清单中的中文误判为控制字符。

字符串 `Replace` 使用非重叠匹配。空查找串在首尾及每个 Unicode 标量之间插入，空输入只插入一次。Cranelift 在查找空串时不再直接返回原文，现与 VM 和自举 C 一致；回归入口为 `tests/ReplaceUnicode.test.wang`。普通 JSON 的路径、代理对和基本格式化通过，不代表原生后端已覆盖所有浮点边界。

独立的 `selfhost/gates/compile.ps1` 对照 VM、Cranelift 和子集编译器产物。求值顺序、缓冲区、数组以及错误场景的诊断和退出码按实际运行后端分别记账。

Linux 使用 `pwsh -NoProfile -File scripts/verify-hosted-linux.ps1 -Full -Libraries 'wang-redis,wang-mysql,wang-cache,wang-guava'`。先跑仓库套件，再为编译器重建创建独立副本，避免二次发现内置包测试。省略 `-Libraries` 不复制独立库，不能与含库结果直接比较。

本次包含集合回归 4 项、binary 内置包 4 项及当前四个独立库的 29 项，不同检出范围的总数不可直接比较。历史记录：Windows 和 Linux 的 VM、Cranelift、旧版 wang2cpp 均运行了 `tests/collection_parity.test.wang` 所覆盖的四组断言：只读别名、集合清空与快照、GetOr 默认值及类型槽、环形队列跨界扩容。Windows 自研链接器遇到未定义的 `wang_` 内部符号会在链接阶段提示重建资产，不再把它们列入 kernel32 的导入表。改动 C 运行时后先用 `pwsh -NoProfile -File scripts/build-aot-runtime.ps1` 重建目标文件再构建 CLI。

仅代表当前被选中的测试。macOS ARM64 完成 Rust 交叉检查及两个 C 运行时翻译单元的 Mach-O 目标编译，没有在 Mac 上运行。Linux 静态 musl 产物未验证成功加载动态库。

## 4. 命令

```powershell
# 默认：严格 native；无法生成原生产物就报错
wang build-bin examples\Hello.wang -o build
.\build\Hello.exe

# 只走 native：失败直接报错，不降级
wang build-bin examples\Hello.wang --backend native -o build\native

# 直接打 vm bundle（零工具链，解释执行）
wang build-bin examples\Tour.wang --backend vm -o build\vm

# 高性能网关：编译掉插件 bootstrap
wang build-bin examples\Hello.wang -o build\gateway --no-plugins

# 交叉编译（Linux 默认静态自包含；设置目标 C 工具链仅用于非 Win64 目标）
$env:TARGET_CC = "x86_64-linux-musl-gcc"
wang build-bin examples\Hello.wang -o build\linux --target linux --no-plugins
```

`--mode server|app` 仍写入 `wang.pack.json`，AOT 目标标记为 `bin-aot`，vm bundle 标记为 `bin`。 仅前者附带 `retention`，可用 Wang 工具 `wang run tools/retention -- --list build/wang.pack.json` 查看。

### 4.1 工具链探测（Windows）

Windows 明确选择托管链接时，按以下顺序定位 MSVC 环境；Windows x64 本机默认内置 PE 链接不需要探测 MSVC：

1. 环境变量 `WANG_MSVC`：可直接指向 `vcvars64.bat`，或指向 Visual Studio 安装根目录（自动拼接 `VC/Auxiliary/Build/vcvars64.bat`）；
2. `vswhere.exe`（`ProgramFiles(x86)\Microsoft Visual Studio\Installer\vswhere.exe`）取最新安装；
3. 默认 VS 2022/2019 安装根（Community / Professional / Enterprise / BuildTools）。

三者都找不到时返回 `ToolchainMissing`，建议文本给出安装「Desktop development with C++」工作负载或设置 `WANG_MSVC` 的具体命令。非 Windows 探测 `CC`（默认 `cc`）；交叉构建探测 `TARGET_CC` → `CC_<triple>` → `cc`。

### 4.2 `wang test --native`：用原生 AOT 二进制跑测试

解释器测试跑在 VM 里；`--native` 路径把每个 `*.test.wang` 编成**一个**原生测试可执行文件，`main` 依次调用选中的 `@test` 函数，不经过解释器，也不静默回退 VM。

库 API（`crates/wang-aot/src/lib.rs`）：

```rust
pub fn build_test_bin(
    build: &wang_core::driver::Build,
    out_dir: &std::path::Path,
) -> Result<std::path::PathBuf, AotError>
```

用例选择规则与解释器测试器一致：

- 注解 `@test` / `@Test`；`@skip` / `@ignore` 排除；
- 跳过带参数、`extern`、无函数体的函数；
- 按函数名排序，只编译从这些用例可达的函数（测试文件不需要 `main`）。

产物与输出：

- 每个文件一个原生 exe，排他创建临时目录 `<temp>/wang-native-tests/<pid>-<序号>/`，成功后清理，运行失败保留定位。不杀同名进程；
- 测试二进制在每个 `test <name> ... ok` 或 `test <name> ... FAILED` 整行前写入私有分隔符（记录分隔符 `0x1e`、`wang-test/1`、换行），失败诊断写到 stderr。即使 `Io.Print` 未换行，结果也不会粘在用户输出末尾。CLI 仍按顺序与数量检查整行，兼容原有无分隔符的完整状态行；
- 退出码：全部通过 0；有用例失败 1。

断言与失败语义：

- `assert` / `assert_eq` / `assert_ne` 失败时，运行时记录诊断与失败标志并**正常返回**；native 模型没有异常展开，失败点之后的语句仍会执行（切片限制，不等同解释器的抛异常回退）。
- 非测试二进制里调用失败入口仍按历史行为 `abort()`。
- 文件用了后端不支持的特性时，`build_test_bin` 返回 `UnsupportedFeature`，**不产出可用二进制**；CLI 测试器把这类文件计入 `unsupported`，不算测试失败。

CLI 侧汇总（`crates/wang-cli/src/native_test.rs`，由 CLI 车道接线 `wang test --native`）：

```text
native: X passed, Y failed, Z unsupported, N file(s)
```

- `X` / `Y`：二进制输出里的 `ok` / `FAILED` 用例数；进程退出码非零也计失败；
- `Z`：仅统计 UnsupportedFeature 文件；`--strict` 下任何 unsupported 或零通过均非零退出。解析、链接、工具链失败均计真正失败；
- `filter` 按用例名子串过滤。`-v` 或失败时 CLI 隐去测试分隔符，保留用户输出及空行；末尾无换行的文本仅在结果行前补一个换行。普通程序的 `Io.Print` 行为不变。

已知限制（本轮切片）：

- 用例在单个原生进程内顺序执行；`-j` 控制文件间并行，编译入口应用函数过滤条件；
- 断言比较只覆盖整数 / 浮点 / `bool` / `string`；容器、数组、类型相等不在支持面；
- 未支持的可达构造仍按文件报告 `unsupported`，不回退解释器。

## 原生测试覆盖率（2026-12-07 普查）

普查命令（仓库根，debug CLI）：

```powershell
.\target\debug\wang.exe test . --native -j 8
```

扫描范围：仓库内全部 `*.test.wang`（stdlib 测试 + examples + libraries 镜像）；每个文件在 native 后端独立构建并运行，首个不支持点即归类为 unsupported。

### 总体数字

| 口径 | 文件数 | passed | failed | unsupported |
|---|---|---|---|---|
| 普查基线（补 hex 之前） | 24 | 0 | 0 | 24 |
| 复测（补 `Crypto.HexEncode/hex_decode` 之后） | 24 | 0 | 0 | 24 |

### unsupported 原因归类（基线）

| 类别 | 数量 | 说明 |
|---|---|---|
| 类型缺失 | 22 | `cl_type` 拒绝非标量 / 非字符串类型（容器、JSON 值、具名结构体、数组） |
| builtin 缺失 | 2 | `Mock.Set`、`Crypto.HexEncode` |
| 构造缺失 | 0 | 本轮无此类首错 |
| 其它 | 0 | 本轮无此类首错 |

### 类型缺失 Top 榜

| 类型 / 原因 | 次数 | 代表文件 |
|---|---|---|
| `json` 动态值 | 5 | `test_csv`、`test_jwt`、`test_kafka`、`test_prometheus`、`test_redis` |
| `List<int64>` | 3 | `cron.test`、`test_bmsg`、`test_cron` |
| `DateTime` | 3 | `datetime.test`、`tests.test`、`test_datetime` |
| `[string]` 数组 | 2 | `test_guava`、`test_mysql` |
| `Progress` | 2 | `cli.test`、`test_cli` |
| 其它具名类型（`Stopwatch` / `LegacyPoint` / `Cache` / `Snowflake` / `Message` / `Dialect` / `Packet`） | 7 | 各 1 个文件 |

### builtin 缺失

| builtin | 次数 | 代表文件 | 复测状态 |
|---|---|---|---|
| `Mock.Set` | 1 | `mock.test.wang` | 未补：依赖 class/interface 与 VM 注册表，属类型系统面 |
| `Crypto.HexEncode` | 1 | `test_pg.test.wang` | 已补；复测该文件错误推进到下一层「mutable globals」 |

### 结论

当前 Cranelift native 后端能原生跑通的，是**只含标量算术 / 比较 / 字符串、`Io.Print*` 与断言、不碰容器/类/外部值类型**的程序；仓库内真实业务测试文件全部卡在类型系统面（容器、JSON 值、具名结构体、数组）。builtin 缺口是次要矛盾——补单个标量 builtin 不会翻转任何整文件，因为其后仍被类型缺口阻塞。类型系统面（容器 / JSON / 类 / 数组）是覆盖率的主要瓶颈。

### 原生测试覆盖率（2026-12-10 复测：sys.fs / sys.os 下沉）

> 上一节 2026-12-09 的“4 个 unsupported”仍是历史口径。本节为当前实测，命令 `wang test <file> --native`。

`sys.fs_*` / `sys.os_*` 已从“报 unsupported”改为在 `runtime_types.c` 里有实现（46 个 opcode 走
当时的 `wang_sys_dispatch`，新分域入口见 §8.5，旧结果不能签收新实现），逐文件结果：

| 文件 | 结果 | 说明 |
|---|---|---|
| `crates/wang-core/stdlib/tests/fs.test.wang` | 8 passed / 1 AV | `streaming_eight_megabytes_roundtrips` 崩在 `fs.open_writer` 的 Writer 类封装上（`Sys.FsOpenWriter` 直接调用正常，返回句柄 1） |
| `crates/wang-core/stdlib/tests/os.test.wang` | 5 passed / 1 AV | 剩余一项同样是包装层而非 opcode |
| `examples/Tests.test.wang` | 历史记录：0 passed / 1 次 `0xC0000139` | 旧版 thunk 作为 C 文本拼进 runtime 翻译单元，自研链接器没有 C 编译步骤，`wang_task_thunk_N` 变成未解析导入；现在 trampoline 由 Cranelift 在模块内直接发射，该未解析导入路径已移除 |

本轮同时修掉的运行时/链接器缺陷：

- **PE 基址必须钉死**：生成代码里大量 ADDR32 绝对地址（静态变量、字符串字面量、数据），而 `.reloc` 只带 ADDR64
条目。原先带 `DYNAMIC_BASE` 且可重定位，加载器一旦改基址，所有 ADDR32 都指向旧基址 —— 表现为“写进未映射页”的
随机 AV（同一份源码不同构建崩在不同语句）。现在固定 `IMAGE_FILE_RELOCS_STRIPPED`、不开 `DYNAMIC_BASE`。
- **导入表按 DLL 分块**：所有 DLL 共用一条 thunk 数组时，kernel32 会解析到 ws2_32 的名字 → `0xC0000139`。
现在每个 DLL 各自一份 ILT/IAT，各自 8 字节 null 结尾；`IDATA_RESERVE` 提到 0x2000 且溢出直接报错。
- **`fs.append_text` / `fs.open_append`**：`GENERIC_WRITE + OPEN_ALWAYS` 从偏移 0 覆盖原内容（实测 `hello wang`
变 `!ello wang`），改用 `FILE_APPEND_DATA`（0x4）追加到 EOF。
- **`Sys.FsTempDir`**：与解释器对齐为 `<root>/.wang-tmp/<prefix>-<stamp>-<id>`，用堆缓冲 + 纯循环拼路径
（不再依赖 `t_sys_copy` 这类可能被 MSVC 内联掉、因而不进目标文件的小静态函数）。

已知边界（未完成，别写成已支持）：

- 任务 trampoline（`Task.Launch` / Scoped / Detached 与 resumable `wang_resume_thunk_N`）由 Cranelift 在同一目标文件内发射为 `Linkage::Local` 符号，不再经过每程序 C 胶水；自研链接器与托管链路都不再为 thunk 编译 C 翻译单元。
- Writer / Reader 这类把句柄包进类实例的 stdlib 封装在 native 下仍 AV，`sys.*` 裸调用正常。
- 当时 `test_orm.test.wang` 受阻于 `Net.TcpConnect`。当前 Windows x64、Linux x86_64 已有 TCP 实现；数据库客户端仍须单独验证。
- 密集 `switch` 的 32 位跳转表仍不可用（链接器不重定位该表），新写 C 一律用 if 链。


### 原生测试覆盖率（2026-12-09 复测）

> 上面的 2026-12-07 普查与“结论”仅作历史基线，已过时。当前口径如下，命令 `wang test . --native -j 8`：**48 个文件，197 passed，0 failed，4 unsupported**。

本轮已落地（均实机跑通）：

- **JSON 数值 / 布尔 / 浮点**：槽字低两位打标（`10` 整数、`11` 布尔），浮点走 tag=6 的堆盒。旧实现用“地址落在用户空间就是指针”的启发式，任何 ≥ 65536 的 JSON 整数都会被当指针解引用，`{"iat":1700000000}` 直接 AV。
- **`Crypto.HmacSha256Hex` / `Crypto.Pbkdf2Sha256Hex`**：入参按十六进制解码，与解释器语义一致；此前把十六进制文本当原始字节，Postgres SCRAM 静默算错。
- **interface 动态派发**：构造对象时写入 FNV-1a 类型 tag（`WangObj.type_id`），调用点按所有实现类做 tag 比较链分派；`collect_calls_expr` 同步把所有实现方法纳入可达集。
- **`Http.Response`、`Sys.OsCwd`、`Mock.Set/get/has/clear`**（键按内容比较）、真实 `Time.NowMs` / `Time.SleepMs`。

仍为 unsupported（逐文件，首个缺口即整文件归类）：

| 文件 | 缺口 |
| --- | --- |
| `fs.test.wang` | `sys.fs_*` 整个沙箱文件系统面（读写、流式句柄、walk、能力位） |
| `os.test.wang` | `Sys.OsEnv` 等 os 面，且依赖 `fs.temp_dir` |
| `tests.test.wang` | `Reflect.New` / `Reflect.FieldSet` 需要运行期类型描述表 |
| `test_orm.test.wang` | `Net.TcpConnect`（ws2_32 客户端） |

镜像基址同时从 `0x1_4000_0000` 下移到 `0x0040_0000`：MSVC 把密集 `switch` 降级为 `.rdata` 跳转表（`IMAGE_REL_AMD64_ADDR32`，32 位绝对重定位），4 GiB 以上的基址无法编码，旧基址下首个间接跳转即 AV。`gc.collect` 接线与 `wang_gc_collect` 桩已从 native 侧移除，差异见 §3.2.1。


## 5. 插件：默认开启，可编译关闭

以下流程由 hosted 与 Windows x64 自链接 PE 支持，两者使用同一 Rust 宿主 ABI。用 [Windows 专项](../scripts/verify-windows-player.ps1) 验证自链接产物的默认入口、中文归档路径、显式拒绝及同一进程 v1→v2 和正常退出；单有宿主字节或入队通知不算通过。

1. 构建时读取 CLI 旁边的 `wang_host` 运行时，追加到可执行文件尾部（`[host][u64 长度]["WANGHOST"]`）；不生成巨型 C 数组，构建缓存仍然很小。
2. 启动时读 `WANG_PLUGIN`；未设置时直接执行 AOT `main`，不解压任何文件。
3. Windows 自链接产物优先从尾部读取宿主并写入独立临时目录，卸载后清理；无尾部时只尝试可执行文件旁的 `wang_host.dll`。不从工作目录或 PATH 选宿主。hosted 平台按各自加载流程处理。
4. 校验 `wang_host_abi_version == 1`。
5. 调 `wang_host_run_watch`（默认）或 `wang_host_run`（`WANG_PLUGIN_ONCE`）。
6. 宿主返回值 `>= 0` 时作为进程退出码，不再执行 AOT `main`。

`wang_host_run[_watch]` accepts only `WANGWBC1` containers and rejects legacy `WANGLIB\x01/\x02` before install. In watch mode `WbcArchiveWatch` validates changed bytes and the VM binds/rebinds method slots in the same process, preserving compatible `hot var` values by module/name/type; a rejected candidate leaves the installed generation and hot state serving. `WANGWBC1` containers carry required capability metadata (section 9 `required_capabilities`) and an optional build-profile policy snapshot (section 10 `SECTION_POLICY`, `Lib2Image.policy`), enforced by the VM when `allowed_modules` is set or the archive carries a non-default policy and by Embed before install; `wang_host_run_with_modules` / `wang_host_run_watch_with_modules` and the C session ABI `wang_host_session_create_with_modules` (default `wang_host_session_create` stays unrestricted) enforce a module allow-list against `required_capabilities` before install (denied returns 3, invalid list returns 1; `wang_host_run[_watch]` without a list stays unrestricted). The archive records the selected profile name in section 11 and reports it in `module <X> not allowed by profile <Y>` archive-policy denials, but it does not carry a static path list, and the generic host/Embed WBC path does not yet enforce host-role target admission (signed `hybrid::update` does enforce exact target/ABI/rollback). This is separate from the Rust owner API and does not confer worker shutdown or DLL unload authority.

纯 AOT 是默认行为（`--plugins` 才嵌入热插拔插件宿主；`--no-plugins` 作为兼容开关保留，语义与默认一致）：

- 不声明、不调用 `wang_plugin_bootstrap`；
- 不读取、不链接宿主字节数组；
- 用不带 `WANG_PLUGINS` 宏的 `runtime.c` 编译缓存；
- 不复制、不追加 `wang_host` 到可执行文件或输出目录。

这适合高性能网关：没有 `dlopen`，没有宿主解压，二进制的启动路径只剩 AOT `main`。本机 debug 实测：内嵌宿主 8.91 MB，`--no-plugins` 0.14 MB（见 §7）。

### 5.1 插件边界

`.wanglib` 是 WBC `wanglib/1` 容器（`WANGWBC1`，运行时 `wbc/1`），由 WBC 宿主装载并整代替换；旧 `WANGLIB\x01/\x02` 与 `--format` 选择已移除。当前插件机制是“AOT 宿主 + 可热更的 WBC 业务模块”，不是宿主函数级原生热补丁；模块级跨代热替换由 `HybridRegistry` 方法表代际改绑与宿主生命周期 API 承载。

iOS 禁止原生动态库，因此 iOS 上只能走 `.wanglib` 解释模块；桌面/服务端可以在此之上再加 DLL/SO。

## 6. 交叉编译

目标 ISA 由 `target_lexicon::Triple` 决定，Cranelift 负责生成对应目标文件；C 运行时按目标编译。

解析顺序（默认纯 AOT）：

1. `TARGET_CC`（最高优先级）；
2. `CC_<sanitized-triple>`，例如 `CC_x86_64_unknown_linux_gnu`；
3. Linux 交叉目标自动走内置 `zig cc` 引导（`WANG_ZIG`/`ZIG` → PATH `zig` → `~/.wang/tools/zig` 缓存的 0.14.1 → 自动下载并做硬编码 SHA-256 校验，`WANG_ZIG_AUTO_DOWNLOAD=0` 关闭下载），gnu 目标固定 `-target <arch>-linux-gnu.2.39`（glibc 2.39 即 Ubuntu 24.04 基线），musl 目标 `zig cc -target <arch>-linux-musl` 直接静态链接；
4. 其他交叉目标回退默认 `cc`。

显式 `TARGET_CC`/`CC_*` 且编译器名包含 `clang` 时额外传 `--target=<triple>`（内置 zig 路径直接传 `zig cc -target <zig-triple>`，不经过 shell wrapper）。Linux 目标默认追加 `-static -no-pie -Wl,--gc-sections -lm -ldl -lpthread`；例外：glibc（非 musl）Linux 目标若程序对象引用 `wang_ptr_resolve`/`wang_ffi_resolve` 或链接插件/嵌入宿主，则省略 `-static` 动态链接 libc，避免静态 glibc 进程 `dlopen` X11/GL/libcurl 时拉入第二份动态 libc 导致崩溃。musl 目标始终静态。Windows 目标追加 `-static -lkernel32 -lws2_32`。`--target linux` / `linux-arm64` 默认就是静态自包含目标，不需要选择 musl 变体。

当前限制：

- 交叉构建默认即纯 AOT（无插件宿主）；显式 `--plugins` 与交叉 `--target` 同传会被显式拒绝，因为 `wang_host` 是平台相关的；
- Windows x64 MSVC/GNU 跨宿主默认走仓库内 in-tree PE 链接器 + 内嵌四个 freestanding Win64 COFF 运行时对象，不需要 `TARGET_CC`（显式设置 `WANG_AOT_CC` 才切到宿主工具链）；
- Linux musl/gnu 交叉默认无需预装工具链，自动使用 `zig cc` 完成运行时编译与静态/链接，首次下载 Zig 后离线可复用缓存；
- macOS 目标需要 macOS SDK 与对应 clang。

## 7. 构建缓存与体积

Windows x64 MSVC/GNU 目标（本机或 macOS/Linux 交叉宿主）默认用内置链接器把 COFF 链成 PE32+，不走下述宿主 C 运行时编译缓存。设置 `WANG_AOT_CC`（例如 `WANG_AOT_CC=1`）会改走托管链接。判断依据是变量是否存在，恢复默认时须取消该变量。链接失败直接报错，不切换后端。

以下为宿主工具链的运行时缓存路径，目录为 `<out>/.wang-aot/`：

- 运行时 C 源按 `runtime_<hash>.c` 写一次；hash 覆盖 `runtime.c`、`runtime_types.c` 与日志运行时，改运行时或改签名会自动失效；任务 thunk 不在 C 源内，不参与该 hash。
- 运行时目标文件按 `runtime_<triple>_<plugins|noplugins>[_appended]_<hash>.<obj|o>` 缓存，不会每次重编；
- 宿主以尾部载荷追加，不生成 `host_blob.c` / 巨型目标文件，`.wang-aot` 缓存保持很小；
- 用户程序每次重新发射 `.obj` / `.o`，再由链接器生成可执行文件；
- 显式 Windows 托管链接使用 MSVC，Unix 使用 `cc`；交叉使用 `TARGET_CC`。

本机实测（Windows x64，debug CLI，2026-12-07，`examples/hello.wang`）：

| 产物 | 体积 | 说明 |
|---|---|---|
| vm bundle `hello.exe` | 25.48 MB | 内嵌整个 debug `wang` 运行时 + `.wanglib` 载荷 |
| native `hello.exe`（plugins on） | 8.91 MB | 尾部追加 `wang_host.dll`（8.75 MB） |
| native `hello.exe`（`--no-plugins`） | 0.14 MB | 无宿主、无 CRT 动态依赖 |
| 缓存内 `runtime_*.obj` | 0.05 MB（53.94 KB） | 基础 C 运行时目标文件，按 hash 复用 |

体积会随程序、优化级别和链接器变化；debug 运行时本身远大于 release，这里只记录本机量级，不作为跨机器承诺。

## 8. 链接路径调研：native 能否不经 C 编译器

目标：在没有 MSVC/`cl` 的机器上也能链接出 native 产物。三条路径均已评估，结论如下。

### 8.1 发布期预编译 `runtime_<target>.o`，`include_bytes!` 内嵌，运行时只链接 —— `[留待后续]`

- 思路：CI 发布时按目标三元组把 `runtime.c` 预编译成 `.obj/.o`，CLI 内嵌字节；用户机器省掉 C 编译，只剩链接。
- 实测基础运行时目标文件仅 0.05 MB（53.94 KB），体积可行。
- 阻塞点：
  1. ~~任务 thunk 是每程序生成的 C 胶水~~ 已解决：任务 trampoline 由 Cranelift 在同一目标文件内直接发射为本地符号，没有随程序变化的 C 翻译单元，不需要预编译 thunk。
  2. 需要为每个发布目标（Windows x64/ARM64、Linux musl x64/aarch64、macOS arm64/x64）在产物中携带预编译对象，ABI 对齐与二进制资产入库责任增加；当前仓库只入库 Windows x64 四个 freestanding 对象并附可重复生成脚本，不再沿用“禁止二进制资产入库”的旧约束。
- 降级方案：保持现状（用户机 C 编译器编 runtime，缓存复用）；无工具链时走 vm bundle。
- **现状更新（交叉编译）**：Windows x64 的四个 freestanding 运行时对象（fs/types/sync/log）已入库并由 `scripts/build-aot-runtime-cross.sh` 在 macOS/Linux 用 clang（含 `chkstk.gnu.s` 合并）可重复生成，`include_bytes!` 内嵌进 CLI；macOS/Linux/Windows 宿主交叉 `--target windows` / `windows-gnu` 都直接生成 PE。任务 thunk 不再有每程序 C 胶水；Linux/macOS 原生与交叉目标仍走目标 C 工具链链接托管运行时。

### 8.2 自带 `lld-link` —— `[blocked]`

- rustup 工具链内 `gcc-ld/lld-link.exe` 仅 0.32 MB，但实测脱离 `rust-lld.exe` 启动即报错：`lld-wrapper: error running rust-lld child process: 系统找不到指定的文件`。它是 wrapper shim，不是独立链接器；独立 LLD 需另从 LLVM release 取并 vendoring 进 CLI（本机未安装，未测体积，不写数字）。
- 残留依赖：即便换成 LLD 链接，MSVC CRT 导入库（`libvcruntime`/`libcmt`）与 Windows SDK 导入库（`kernel32.lib` 等，位于 `Windows Kits\10\Lib\<sdk>\um\x64`）仍必须在 `LIB` 路径上；没有 VS/SDK 的机器链接照样失败。
- 降级方案：现状 vcvars → `cl` 链路；vm bundle。

### 8.3 复用 rustc 自带 `rust-lld` —— `[blocked]`

- 实测 `rust-lld.exe` 116.91 MB（122,592,768 字节），不可内嵌进 CLI；同样依赖 MSVC/SDK 导入库。体积不可接受，排除。

### 8.4 链接路径结论

§8.1–8.3 是早期方案的历史评估。当前 **Windows x64（MSVC 与 GNU）的本机及 macOS/Linux 交叉构建**都默认使用内置 COFF → PE32+ 链接器；它从编译器内嵌的四个运行时对象链接，不调用宿主 MSVC/目标 C 编译器。Windows x64 可显式设 `WANG_AOT_CC=1` 改走托管链路。Linux 和 macOS 的正式原生构建保留宿主工具链，其他交叉目标使用目标 C 工具链。链接错误就报错，不切换到 VM。

### 8.5 内置 Windows PE 与托管平台的实际边界

| 目标 | Cranelift 目标文件 | 正式链接路径与验收边界 |
|---|---|---|
| Windows x64 | COFF | 本机与 macOS/Linux 宿主均默认内置 PE32+ 链接器（MSVC/GNU），显式 `WANG_AOT_CC=1` 使用托管工具链；跨宿主产物已结构验证并在 Windows 真机实跑（Hello/GUI/SIMD/Net 等 7 例 EXIT=0）；Kiri Windows（Wine）已实跑全量 Wang 测试与 symlink 越界拒绝探针。 |
| Windows ARM64 | COFF | 不使用内置链接器；所需 ARM64 工具链和实机验证另计。 |
| Linux x86_64 gnu / musl | ELF64 | 托管 C 工具链链接；`cross_posix` 集成测试在 Linux 宿主构建并执行 gnu/musl 产物，Kiri 本地 CI 另查静态属性与真实执行。 |
| Linux aarch64-musl | ELF64 | 托管 C 工具链静态链接；需要 aarch64 交叉工具链和独立运行证据，当前宿主未配置。 |
| macOS ARM64 | Mach-O 64 | 托管 Darwin 工具链；macOS 宿主原生 arm64 产物本机执行。 |
| macOS x64 | Mach-O 64 | 托管 Darwin 工具链；arm64 宿主经 `--target=x86_64-apple-darwin` 产出 x64 Mach-O，头/架构已校验；本机装 Rosetta 2 时可直接执行 x64 镜像，未装 Rosetta 的宿主只保证产物生成。 |

早期 ELF syscall 和 Mach-O 头部示例没有链接过 Wang 程序，已删除。生产 ELF/Mach-O 目标文件由 Cranelift 发射，后续调用各自工具链，不经过这些示例。用真实可重定位对象、运行时符号和重定位检查生成路径：

```powershell
cargo test --locked --offline -p wang-aot --lib hosted_targets_emit_real_relocatable_objects
```

Windows x64 内置路径由 `crates/wang-aot/src/linker/{mod,coff}.rs` 实现：合并 COFF 对象、去重 COMDAT、应用重定位、按 DLL 生成导入。它固定镜像基址 `0x400000`，设置 `RELOCS_STRIPPED`，不启用 `DYNAMIC_BASE`。默认按实际大小写入 `.reloc` 目录；其中的 DIR64 记录不包含 ADDR32，不代表可移动基址。`WANG_AOT_RELOC=off` 仅用于调试目录生成。

开发机更改 freestanding C 运行时后，Windows 上用 `pwsh -NoProfile -File scripts/build-aot-runtime.ps1` 重新生成对象；macOS/Linux 上用 `scripts/build-aot-runtime-cross.sh` 交叉生成四个 COFF（`chkstk.gnu.s` 汇编后经既有 `scripts/merge_chkstk.py` 合并进 fs 对象；TimeDateStamp 清零，SHA256 可复现）。再构建 CLI。仅重建 Rust 不能替换旧的内嵌运行时。运行时对象缺失或解析失败归类为 `LinkerInternal`，不回退 `link.exe` 或 VM。

#### Windows x64 大型 COFF 输入节

自研链接器按节读取 [COFF 扩展重定位计数](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format#section-flags)。未置溢出标志时，`NumberOfRelocations = 0xffff` 表示 65,535 条真实记录；置 `IMAGE_SCN_LNK_NRELOC_OVFL` 时，节头计数须为 `0xffff`，首条记录给出包含自身的 32 位总数，该记录不参与修补。先校验表头和整表长度，再预留内存；损坏输入报告对象和节名。无需更改 Wang 源码、拆分模块或切换后端。

专项回归：`cargo test --locked --offline -p wang-aot --lib linker::coff`。覆盖普通及扩展表、截断、伪造计数和一百万处 REL32 的最终映像。此能力只针对输入节的重定位条数，不改变 PE 地址范围、指令位移、内存约束或 COFF 节数限制；与生成 PE 的 `.reloc` 目录不同。

#### Windows x64 运行时节裁剪（已写待验）

`/Gy /Gw` 分开编译函数和全局数据。自链以用户对象已发射的映射节与 `mainCRTStartup` 为根，跟踪重定位、关联 COMDAT 和展开记录。静态符号保留本对象的节偏移，重复外部定义按输入顺序绑定首份；`__ImageBase` 始终是 RVA 0。只有存活引用进入桩与 DLL 导入表。保留的 `.pdata` 按开始地址排序，异常目录指向有效记录而非尾部填充。

Windows 的 `wang_win_os`、`wang_win_fs`、`wang_win_exec`、`wang_win_sync`、`wang_win_net`、`wang_win_recv_into`、`wang_win_server` 和 `wang_frame_codec` 分别按调用生成导入。设置工作目录需要路径沙箱，走文件域；`wang_win_read_buffer` 复用文件域，不再将文件读取或接收窗口塞进内存字节操作。只导入帧编码不要求 RPC 服务。

帧协议迁移（已写待验）：Wang 的 `server.frame / frame_len / pack_i64 / unpack_i64` 通过 `framing` 和 `binary` 实现，不应再保留 `wang_frame_codec`。直接调用 `Sys.ServerFrame` 等仍需该符号；两种入口均不应单独引入套接字。Windows PE 和 Linux musl ELF 各自保留正反对照。

**旧运行时对象不适用。** 进入集中验收时，先执行 `pwsh -NoProfile -File scripts/build-aot-runtime.ps1`，再从同一候选构建 CLI；缺少已用的内部入口必须报错，禁止改成系统 DLL 查找或 VM。Windows x64 发布任务也先生成运行时，再用实际 release CLI 自链执行 hello，检查省略统计与导入表。该流程尚未运行，未更新二进制或哈希基线。结果解释见[保留证据](native-retention.md)。

显式 Windows x64 托管诊断继续使用 `WANG_AOT_CC=1`，使用当前 SDK 的 `Ws2_32.lib` 与缓存的 Windows 同步对象。默认仍自链接，失败不换后端。需要 VM 时显式选择 `--backend vm`。

## 9. 测试

`crates/wang-cli/tests/cli_tools.rs` 覆盖：

- `build-bin` 默认产出可执行文件并与解释器输出一致；
- 默认构建把插件宿主嵌进可执行文件，不产生 `wang_host` 伴随文件；
- 递归 + `for` + 字符串插值；
- 不支持的 `class` 在 `native` 后端显式失败，不静默降级出 VM 包；
- `--backend vm` 仍能产出 VM 包并运行；
- `build-bin --mode lib` 拒绝；
- `build` 默认与显式 `--target native` 都生成 `bin-aot`，禁用插件后运行实物，核对读写、工作目录、标准流及退出码；旧命令和源码导出选项必须拒绝（新增用例待验）。

`crates/wang-cli/src/bundle.rs` 单测覆盖：载荷逐字节往返（含非 UTF8/ NUL 二进制）、纯运行时无载荷、损坏 trailer 拒绝、零长度载荷拒绝、bundle 套 bundle 替换旧 trailer、trailer 单独存在不构成 bundle、运行时与产物同路径拒绝。

原生测试链路本机实测（2026-12-07，Windows x64，VS2022）：

- 通过用例：`test add_and_compare ... ok`、`test string_equal ... ok`，退出 0；
- 失败用例：stderr `assertion failed`，stdout `test fails_on_purpose ... FAILED`，退出 1；
- 不支持用例（数组）：`UnsupportedFeature: AOT does not support type `[int32]` yet`，不产出二进制；
- 目录汇总：`native: 2 passed, 1 failed, 1 unsupported, 3 file(s)`。

临时本机 harness（需 MSVC）在验证后已从 `crates/wang-aot/tests/` 移除，避免无工具链的 CI 被卡住；`wang-aot` 常驻单测只覆盖纯函数注解判定。

AOT 语义回归命令：

```powershell
cargo test -p wang-aot -p wang-cli
cargo check --workspace
```

新增 AOT 特性时，至少补一个“解释器输出 == AOT 输出”的用例；错误路径要断言构建失败与错误分类，而不是只看退出码。

## 9.5 自研 PE 链接器阶段的四个坑（2026-12-10 实测）

这一阶段的四条结论都是实测踩出来的，改动 `runtime.c` / `runtime_types.c` / `linker/coff.rs` 时不要回退。

1. **`task.spawn` 的 thunk 必须在模块内生成**。早先靠 C 侧导出 `wang_task_thunk_N`，自研链接器没有 C 编译步骤，这些符号变成未解析导入，link 直接失败；走 `cl` 又撞 `wang_rt_free_str` 的 LNK2001。正解是用 `Context` + `FunctionBuilder` 在模块里定义 `Linkage::Local` 的 thunk：从 `raw + 8*(i+1)` 取参数，按 `cl_type` 做 `ireduce(I8)` / `bitcast(F64)` 后调目标函数。注意 cranelift 0.138 里 `MemFlags` 是 interned handle，`load`/`bitcast` 要传 `MemFlagsData`。
2. **freestanding 段必须自带线程实现**。`runtime.c` 里真正的线程代码在 `#ifndef WANG_FREESTANDING` 分支，而自研链接器只吃 freestanding obj；不补就会静默走 no-op stub，协程一个 worker 都不跑。现在 freestanding 段用 Win32 `CreateThread`/`WaitForSingleObject` 实现 `wang_task_ctx_new`/`spawn`/`join`/`done`，`cancel` 仍为 0（无协作取消）。`Task.Join()` 等待线程结束后按 `done && !cancelled && !token-cancelled` 返回 true/false，不再恒返 0。
3. **多线程下堆必须加锁**。全局 bump arena + free list 无锁，两个 worker 并发分配会写坏堆（表现为第二 tick 就 AV）。`InterlockedCompareExchange` 作自旋锁在 x64 上不可行——MSVC 内联它、kernel32 不导出该名字，进程直接 `0xC0000139 STATUS_ENTRYPOINT_NOT_FOUND`。改用 `InitializeCriticalSection`/`EnterCriticalSection`/`LeaveCriticalSection` + 64 字节静态 `RTL_CRITICAL_SECTION` 缓冲，原函数改名 `*_unlocked` 再包锁。
4. **`__ImageBase` 必须解析为 RVA 0**。MSVC 对静态数组用 `lea reg,[rip+__ImageBase]` + `ADDR32NB`(RVA) 寻址；链接器若把 `__ImageBase` 当成 `runtime.c` 里那个同名 C 变量（`.data` 里的地址），`t_sys_handles[id-1]` 会算成 `基址 + 0x13B08 + id*8`，必然 AV。现象很有欺骗性：单独调 `Sys.FsClose(h)` 必崩，加两行打印又"自愈"。修法是在 `resolve_sym()` 开头特判 `__ImageBase → Defined(0)`。
5. **导入目录里 DLL 名必须整体先写**。原实现把 DLL 名字符串和 20 字节 descriptor 交错追加（name0, desc0, name1, desc1…），加载器按固定 20 字节步长遍历，第二个 DLL 的 descriptor 落到名字串中间 → 该 DLL 的导入永不解析，IAT 里留着链接期写的 name RVA，第一次 `call WSAStartup` 就跳到 `.idata` 里 AV。现在先写全部 DLL 名，再连续写描述符数组（4 字节对齐）+ 20 字节 NULL 终止符。

### 跳转表

MSVC 密集 `switch` 会生成 `.rdata` 里的 32 位绝对偏移跳转表，早先受高基址（`0x1_4000_0000`）截断影响不可用。现在基址固定 `0x400000` 且 ADDR32 按 VA 重定位，理论上已可用；`t_json_kind`/base64 等 4-case switch 路径在各 native 用例中未再崩溃。仍保守：新增 C 侧密集 switch 先用 if 链，等专门探针覆盖后再放开。

### 当前 native 覆盖面（2026-12-10）

- 基线 native 套件 228 passed / 0 failed / 38 file(s)；本车道 `math.test.wang` 新增 3 个用例（`math_float_builtins`、`list_join_strings`、`math_int_builtins`），解释器与 `--native` 均通过。当前共享工作树里 native 未过的用例集中在 io 门面文件句柄往返（`io.test.wang`、`tests.test.wang::test_io_handle_roundtrip`、watch/seek），属 io 车道进行中工作，与 math/join/字符串拼接无关。
- `wang test crates\wang-core\stdlib\tests --native`：除 io 门面往返用例外，既有 stdlib 用例 0 failed。
- `math.*` 浮点内建与 `List<string>.join` 落地：native 产物与解释器逐字节一致；大字符串构造实测 640×360 级（691200 个字节对）：预热后稳态直拼 `"00"` ×691200（约 1.38 MB）native 约 124–168 ms，list+join 拼 1.32 MB hex 约 458–494 ms（debug CLI；冷启动首跑含进程/杀软开销会偏高），线性无 O(n²) 退化；同程序解释器 list+join 路径 16947 ms。
- 有界 `channel`（create/send/try_send/receive/try_receive/receive_or/close/closed/len/capacity）在 freestanding 段落地：每通道独立临界区 + 1 ms 轮询，不需要 CRT 条件变量。
- 原生任务在睡眠、通道阻塞及循环检查点协作取消。生成代码经清理分支释放局部所有权句柄，任务入口再释放捕获的 `Arc`；已取消的任务跳过业务函数，但仍清理捕获。`Join()` 等待任务结束并报告取消。
- `Reflect.FieldSet` 对已检查的具体 class 和字面字段名按声明槽及类型写入；接收者可为局部变量或返回具体 class 的表达式。动态字段名或擦除的接收者不在这个已证明的原生路径内。
- `fs.open_writer` / `Writer.write_chunk` / `Reader.read_chunk` 等把句柄包进类实例的封装，native 与解释器输出一致。
- `Net.*` 的 TCP/UDP、字节窗口、hex 和读超时在 Windows x64、Linux x86_64 musl 回环实测。其他目标见 `docs/cross-compilation.md` 7.4。
- `task.spawn` 多线程在 `examples/Coroutine.wang` native 下全部 worker 事件可达（交错顺序不保证）。
- **未绑定 `extern fn` 不再静默返 0**：native 编译在调用点显式报错 `extern function `<name>` is not bound by the host`（带函数名），extern 声明不会被编译成零返回桩；Rust 回归用例 `extern_unbound_fails_with_function_name` 锁定该行为。
- **`Task.Join()` 与解释器对齐**：等待任务完成后返回 `true`（被取消才返回 `false`），共享状态经通道在 join 后可见；`task.test.wang::launch_join_completes_and_state_visible` 双后端通过。
- **顶层 `var`/`let` 模块级全局落地**：native 为每个全局分配一个 8 字节可写槽位，在装载期（`main` / 测试入口之前）按解释器排序口径一次性求值 initializer 并落槽；可变全局跨函数持久，容器全局共享同一实例，不再在构建期拒绝（`cannot assign unknown variable`），也不再每次访问重建。`global.test.wang` 双后端通过；256 项查表 100 万次（debug 构建）native 4 ms vs 解释器 4274 ms，两端 `acc=127500000` 一致。初始化时机为装载期，禁止懒初始化。

### 内存与释放（2026-12-10 实测，`WANG_AOT_MEMSTATS=1`）

默认 freestanding Win64 PE 正常从 `main` 返回时，在 stderr 输出进程级 Wang free-list arena 统计。`alloc_n` 每次成功从该 arena 取得块都会计数，包括复用；不是当前存活数。统计不覆盖系统堆、栈、arena 虚拟内存预留大小或 VM 的 Rust 内部存储。`alloc_bytes` 在首次取块时含头、复用时计对齐载荷，不应作为精确存活或 RSS 字节数。`@NoAlloc` 的语言级范围见[效果契约](effects.md)。

探针：`while i < 200000 { let s = "x" + "{i}"; total += s.len(); }`，native 构建。

| 状态 | alloc_bytes | free_bytes | cur_bytes | peak_bytes |
|---|---|---|---|---|
| 加临时串回收前 | 67,200,336 | 224 | 67,200,112 | 67,200,336 |
| 加临时串回收后 | 48,000,336 | 44,800,224 | 3,200,112 | 3,200,336 |

做法：`FnState.temps` 记录"本次语句 lowering 自己分配出来的字符串"（字面量、插值结果、concat 结果）。字符串 `a + b` 一定会拷进新缓冲区，所以两个操作数里属于本次 lowering 的那些在 call 返回后即可 `wang_rt_free_str`；`s = s + rhs` 的 in-place 路径同样释放 rhs 临时值。来自变量的操作数是借用，绝不释放。

**借用串绑定拷贝（2026-12-10 修复 prometheus native 红点）**：解释器字符串不可变、按 Rc 共享；AOT 的 `WangStr` 是显式所有权。把一个借用句柄（全局槽位、字段、容器元素、参数别名）的 `string` 绑进局部 `var` 时，codegen 先按非破坏拼接（`wang_str_concat_imm`）拷一份私有缓冲区再入槽，避免后续 in-place 拼接在扩容时释放/覆写源所有者。参数别名仍走非破坏拼接保护，不拷贝；`FnState.borrowed` 跟踪被借用的局部变量，借用 lhs 的复合 `+=` 一律走非破坏路径。已知边界：跨 `if` 分支 / 循环回边的局部句柄 SSA 合并仍依赖 Cranelift 前端变量机制，长生命周期字符串的槽值回收仍是 `[partial]`（见下）。

剩余 3.2 MB 是"每个迭代把新串存进同一个局部变量、旧值无人回收"的部分——`let` 重绑定的槽值回收需要逃逸分析/ARC，此处为当时的 `[partial]` 记录。当前释放要求见 [P0 memory](../PLAN.md#2-基础契约)。

性能对照（Windows x64，debug CLI，同机同参）：

- 计算密集探针：native 96 ms vs 解释器 1,179 ms（约 12 倍）。
- `examples/tour.wang`：native 74–79 ms vs 解释器 75–98 ms——两者都被进程启动与容器/json/yaml 初始化主导，stdout 逐字节一致。

## 10. 后续

- `main(args: [string])`（任务入口参数装箱）；`Os.Args()` 已在 Windows x64 native 透传（`skip(1)`，见 `docs/os.md`），Linux/macOS freestanding 命令行捕获仍待接线；
- 类/字段/方法/容器；
- 字符串内存管理（当前 `WangStr` 由 C 运行时分配，长生命周期服务需要 arena 或引用计数）；
- 自动 GC 或所有权模型；
- 更多内置库；
- 原生函数级热插件与活跃帧安全；
- 更完整的交叉工具链探测与缓存键。
