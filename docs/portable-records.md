# 宿主可移植记录 V1

这是 `wang-embed` 的显式数据边界，不是运行时对象内存镜像、`.wanglib`、热更快照或 native ABI 布局。格式与平台字节序、字段偏移、类名和模块路径无关。当前在 Windows x64 真 DLL/C 宿主跨进程验证；没有宣称 Android、iOS、Web、Unity 或 BlackEngine 接入。

## 声明与演进

```wang
@WangRecord(id = "game.room", version = 2)
@WangReservedField(id = 2, wire = "bool")
class Room {
    @WangField(id = 1)
    health: int32;
    @WangField(id = 3)
    title: string;
}
```

只支持非泛型 `class` 的 bool、定宽有符号/无符号整数、有限 float32/float64 和 UTF-8 string。普通 `wang check` 验证该注解、ID 和字段类型（`E_RECORD_SCHEMA_INVALID`）。独立类可只标 `@WangRecord`；同时标 `@WangSchema` 时共享字段编号和墓碑，记录 ID、版本及热更判定仍各自独立。热更可继续使用 bytes/JSON 与 `@Default`；它们不是记录 V1 的格式或缺失字段规则。

- 写入已安装声明的实际版本和全部活动字段；不写墓碑。字段重排、改名和纯冷进程类名变更无需改变既有 wire 字节。
- 退役字段推荐用 `wire` 固定旧字段类型。只接受 `bool`、`int8/16/32/64`、`uint8/16/32/64`、`float32/64`、`string` 的准确拼写（如 `int64`，不是 `int`）。它只影响记录读取和演进检查，即使同一类另有热更 schema。为兼容旧声明，只写 `id` 仍允许读入所有合法的退役标量标记。
- 同版本读入必须恰好包含全部活动 ID。新读者可读老版本，只要所有现行活动 ID 存在且类型完全一致。只允许丢弃明确保留的退役 ID，并完全校验它的旧载荷；有 `wire` 的退役 ID 必须与其类型标记完全匹配，即使其他标记的载荷长度相同。
- 拒绝未来写者、零版本、缺失必填、未知 ID 或标记、非法尺寸、重复/无序 ID、同版本墓碑、非有限浮点、非法 UTF-8、截断或尾随字节。读入不调用业务初始化、构造或默认值钩子，不修改全局对象。
- 发布新记录写者前，用 Rust `wang_core::record::verify_evolution` 对照前一已发布声明：拒绝降级、复用或丢弃墓碑、删字段不留墓碑、保留 ID 换类型、给新退役 ID 固定错误的旧类型、改变或移除已固定的类型，以及未升版改变 wire 结构（包括把既有无类型墓碑改为有类型）。给较早的无类型墓碑添加类型时，应人工对照最初退役前的发布声明；最近的无类型声明不能证明它以前的类型。保留旧声明作为发布依据；字节本身不能证明不可信发布者的完整历史。新增字段可能使旧数据缺少必填，需由产品显式决定迁移，不能当作此版本自动支持。

### 发布前检查旧存档的声明兼容性

假设上版写者只保存了字段 1 和 3，新读者升版后增加字段 4（等级）。这可以通过发布演进检查，但旧存档没有字段 4，不能直接读入。发布前可用 Rust `wang_core::record::verify_read_compatibility(writer, reader, id)`，或在同一份库里已装载两个版本的 C 宿主中调用：

```c
int32_t status = wang_embed_record_preflight(old_engine, next_engine, "game.room", 9);
```

- 方向是**已发布写者 → 候选读者**。先检查既有的发布演进规则，再按数字 ID 顺序检查新读者的每个必填字段。上例会指出第一个缺少的字段 ID 和名字；即使字段有热更 `@Default`，也不补值。改名、重排或按规则退役仍可通过。该检查比试读一份存档更严格，例如丢弃旧墓碑即使不影响某一份数据，也会拒绝。
- 两个引擎都必须存活、空闲、来自同一份库，可为同一个实例。按明确的 UTF-8 字节数传入 schema ID，不计结尾 NUL。空引擎指针或非零长度的空指针返回 `WANG_ERR_NULL`；非法名称、未装载、声明缺失或不兼容返回 `WANG_ERR_INVALID`。声明错误只向读者报告。不要在错误回调里重入，不可传入已销毁的引擎指针。
- 预检不运行 Wang 代码，不读取存档字节，不迁移、注册或修改对象，不切换程序。返回 `WANG_OK` 只代表这对声明兼容，不证明实际字节有效、来源可信或更早版本可读。每个仍要支持的写者版本都应单独检查；实际恢复仍必须调用 `wang_embed_record_import` 并检查返回值。若新增必填导致失败，应明确安排产品迁移，不能跳过读入校验。

### 显式补齐相邻版本的新增必填字段

例如存档 v1 的字段 1 是生命值，v2 将它改名并增加字段 4。若 v1 的值是 41，v2 模板中的值是 77，迁移结果的字段 1 仍为 41。只有新增的字段 4 从模板取值。模板是宿主明确选择的**完整 v2 记录**，可以用已初始化的独立模板全局调用 `wang_embed_record_export` 生成，不是热更默认值。

Rust 使用 `wang_core::record::migrate_adjacent(writer, reader, id, input, seed)`。C 入口 `wang_embed_record_migrate` 是新增符号，旧 ABI v1 动态库可能没有。两个引擎必须不同、来自同一份库且已装载对应声明。调用期间独占并保持存活，诊断回调不得重入。参数顺序和缓冲区规则见[公开头文件](../examples/embed/wang_embed.h)，[完整 C 示例](../tests/embed-record-migrate.c)展示两次分别授权的相邻迁移。

1. 每次只接受同一记录 ID 且版本严格为 N→N+1 的一次补值。原记录和模板都必须精确匹配各自声明的版本和全部活动字段。即使某份更早记录可直接读入，也不能冒充指定版本。没有新增字段时请用已有的预检和严格读入。
2. 先核对发布演进规则。按 ID 取旧值或新增值，只有已合法保留编号的退役字段可丢弃。输入各自和最终合成结果都受 1 MiB 限制。模板中未使用的旧字段也必须合法。
3. 先用空输出、容量 0 查询，再以相同输入写入独立缓冲。查询成功返回完整长度；缓冲过短返回 `WANG_ERR_INVALID` 并只更新 `needed`。其他失败不写输出或长度。宿主须提供有效的显式长度字节区间和对齐的长度槽；输出和长度槽不得互相覆盖，也不得覆盖输入或引擎。不能传任意地址、已销毁指针或并发修改中的对象。
4. 结果仍是普通 WNGR1 字节，需显式 `wang_embed_record_import` 后另行决定是否应用。迁移不运行 Wang 代码，不登记句柄、不切换状态、不写文件；语义错误可更新读者诊断。它不推断历史、不认证数据，也不自动跨版本或改变字段类型。

### Rust 宿主：一次提交完整的版本链

当 v2 只改名或退役，v3 才新增必填字段时，直接读入 v1 不会生成精确的 v2 字节，单步补值也不能用来改写 v1→v2。此时用 `wang_core::record::migrate_chain` 明列每一步。假设 `v1`、`v2`、`v3` 是已检查的三个工程，`save` 是 v1 原记录，`seed3` 是完整 v3 模板：

```rust
use wang_core::record::{migrate_chain, MigrationStep};

let steps = [
    MigrationStep::Reencode(&v2),
    MigrationStep::Fill { reader: &v3, seed: &seed3 },
];
let result = migrate_chain(&v1, "game.room", &save, &steps)?;
```

- 每次指定同一记录 ID 的 1–32 个相邻升版步骤。没有新增必填 ID 时用 `Reencode`；有新增时只能用 `Fill`。保留字段始终按编号取上版的值，不按名字或模板覆盖。每一步都校验全部字段，包括将被删除的旧值和模板中不会采用的值。
- 链上见过的字段类型可穿过无类型墓碑：例如 v1 的 2 号是 bool，v2 只保留编号，v3 可以固定为 bool，不能改成同宽的 int8。如果从 v2 才开始，无法证明 2 号原类型，链拒绝新增该类型约束。起始声明已固定的类型必须一直保留。此额外检查不改变既有的两版预检或单步补值接口。
- 每份输入、模板、中间和最终记录均不得超过 1 MiB 或 1024 个活动字段。若中间一版超限，即使下一版会删字段也不能跳过。只有全链成功才返回最终 WNGR1 字节；步骤错误按 1 起算，失败不交出中间结果、不运行代码、不发布对象。宿主另行决定是否读入或保存。
- 本入口不改变 C ABI，也不提供 CLI 命令、自动版本发现、任意类型转换或存档认证。调用者仍须保存并核实历史声明。独立预期与拒绝用例见 [Rust 测试](../crates/wang-core/tests/f4_portable_records.rs)。

## Wire V1

多字节整数全用 little-endian；无 padding。总长至多 1 MiB，字段数至多 1024。schema ID 为 1–128 字节 ASCII 字母、数字、点、下划线或连字符。

| 顺序 | 内容 |
|---|---|
| 1 | `57 4E 47 52 01`（WNGR + wire 版本 1） |
| 2 | `u8` schema ID 字节数，随后该 ID |
| 3 | `u32` 写者 schema 版本，`u16` 活动字段数 |
| 4 | 每项：`u32` 正字段 ID、`u8` 类型标记、`u32` 载荷长度、载荷；ID 严格递增 |

标记 1 = bool（1 字节 0/1）；2–5 = 二补码 int8/16/32/64；6–9 = uint8/16/32/64；10/11 = IEEE 754 float32/float64 位串（保留负零）；12 = UTF-8 字节（允许空串和内嵌 NUL，不写终止符）。同一合规状态重复编码字节一致，不做隐式类型转换。

## .NET 宿主边界

`WangEngineInstance.ExportRecord(module, global, out byte[])` 使用同一空闲引擎
查询大小并复制当前已初始化的记录全局。模块为空或 null 时使用入口模块。
名称使用严格、显式长度的 UTF-8，记录最多 1 MiB。成功后的字节归托管调用
者所有，销毁写者引擎后仍可使用；失败不交出部分缓冲，也不会自动重试。

在新引擎装载目标声明后，`ImportRecord(schema, bytes, out handle)` 按显式
schema 读入独立对象，不覆盖读者当前的全局。保持字节内容不变直到调用返回；
成功的句柄属于读者引擎，用完显式 `Release`，再释放引擎。两个方法直接调用
已有的 C 接口，不自动迁移记录、不写文件，也不是热更或对象图快照。

Windows x64 的正常验证入口见
[托管写者/读者样例](../tests/embed-dotnet-portable-record/Program.cs)。
它针对同版本标量记录及独立引擎，不涵盖进程间文件持久性、Unity 或移动端。

## C 宿主边界

1. 从当前工程调用 `wang_embed_record_export`。传入确切经检查的模块路径（空表示入口）及已初始化的记录全局名。先用空输出、容量 0 询问所需长度，再提供宿主缓冲；缓冲过小返回 `WANG_ERR_INVALID` 和所需长度，但不会写入部分记录。
2. 宿主自行写文件、同步或加签。没有跨进程日志、原子文件覆盖、包签名或认证承诺。
3. 装载目标工程后调用 `wang_embed_record_import`，显式传预期 schema ID。完整校验后返回新对象的本引擎句柄；失败时不创建句柄、不覆盖输出槽或全局值。
4. 应用层可通过现有 `wang_embed_call` 把句柄交给明确的 Wang 恢复函数，再用 `wang_embed_value_release` 释放宿主引用。记录不会自动恢复对象别名图或一批全局。

无需修改现有 `WangValue`、`WangConfig`、ABI 版本号或 Cranelift 内建指令；这些接口是增量导出。较旧的 ABI v1 动态库可能没有预检符号，使用前需匹配头文件和宿主库，不能只比较 ABI 版本号。

## 复现

```powershell
cargo build --locked --offline -p wang-cli -p wang-embed
pwsh -NoProfile -File ./tests/embed-record-abi.ps1
cargo test --locked --offline -p wang-core --test f4_portable_records
cargo test --locked --offline -p wang-embed --test embed_test failed_record_import_leaves_the_registry_unmodified
```

C 探针进程独立启动、写文件后退出，再由新进程读取。测试固定独立字节预期，覆盖旧→旧、旧→新、新→新、拒绝新→旧、等长退役标记替换在固定类型读者中被拒绝（旧无类型读者仍可读）、拒绝依靠热默认补字段以及失败保持原全局和输出槽；Rust 宿主测试另直接核对失败不登记句柄。

### 在新进程中验证逐版恢复

[独立 C 宿主](../tests/embed-record-persist.c)只使用头文件中的公开接口。用同一份 Windows x64 MSVC 的 `wang_embed.dll` 和导入库，每次启动都用 `wang_embed_init` 创建唯一运行时，再从内置源码安装各版声明。三个进程依次退出，传递的只有文件：

1. `write` 在新目录创建 v1 原件和已有内容的 v3 目标，分别对照独立小端字节。它们与下一进程的初始全局值不同。
2. `migrate` 先确认跳版、降级、退役类型不符，以及第二步模板中未采用的非法 UTF-8 都会遭拒。拒绝不写迁移输出和长度槽，原件、既有目标、活引擎的全局和已有结果句柄不变。再分别调用 1→2 和 2→3，v2 只在宿主局部缓冲中；两个结果都逐字节核对后，才把最终 v3 写到同目录新文件并替换目标。
3. `read` 在新的 v1 和 v3 引擎中分别恢复原件和目标。另用只保留 1、3 号字段并固定其余墓碑的 v4 直接读 v1。导入时不改变全局，显式调用 `apply` 后释放导入句柄，重新导出核对字节和原有句柄。拒绝未来版本、缺少必填、错误 schema、错误退役类型、截断和附加未知 ID，随后正常恢复。

在仓库根的 MSVC 开发者 pwsh 中，以已有且匹配的 `$dll` 绝对路径为输入。为每次命令设置独立进程树期限，非零退出即停。保留每次原始输出、模块和文件摘要，尤其是替换前的目标摘要。

```powershell
$PSNativeCommandUseErrorActionPreference = $true
$ErrorActionPreference = 'Stop'
$work = Join-Path $PWD.Path "target/record-persist/$([guid]::NewGuid().ToString('N'))"
$null = New-Item -ItemType Directory -Path $work
Copy-Item -LiteralPath $dll -Destination (Join-Path $work 'wang_embed.dll')
$exe = Join-Path $work 'record-persist.exe'
$case = Join-Path $work 'data'
cl.exe /nologo /std:c11 /utf-8 /W4 /WX /O2 /TC /Iexamples/embed tests/embed-record-persist.c "/Fo$work/persist.obj" "/Fe$exe" /link "$dll.lib"
foreach ($step in 'write', 'migrate', 'read') {
    & $exe $step $case
    Get-FileHash -LiteralPath "$case/original.wngr", "$case/slot.wngr"
}
```

以下是独立预期，不是运行结果。宿主还检查 v2 局部结果 53 字节和 v4 重编码结果 40 字节。

| 阶段 / 文件 | 字节数 | SHA-256 |
|---|---:|---|
| 所有阶段 `original.wngr` | 50 | `32495C5320FC0C920F299F8DF88ADF2F21BF4C1D0269A7B732EEBA256E4A8752` |
| `write` 后及迁移被拒时 `slot.wngr` | 62 | `3480F5B0FC9B39E297F0AA94D0FFACACB626B72F8D255C9B0F20E57B0D06F1E3` |
| 迁移成功及读取后 `slot.wngr` | 66 | `49926CCB68B66C276859C36B0F51CC9903AE6CFCA72C6AE342409CD49BDD9BBD` |

这是可信宿主对固定升级线路的显式编排，不是一个新的 C 链式调用。失败可以报告诊断。文件写入和替换策略属于这个宿主，不证明断电持久性、并发替换回滚、外部记录来源认证或热重载。

### 实测：Windows x64 进程间恢复与显式迁移

C 宿主来源 `e6eacf14cd64ee57fbd4ac0c98d50ea5f6634142`，DLL 来源 `e5cff8da261f0782c28ab84284a44fd5fa6df17c`，分别固定宿主和库，不是同一源码树。两者头文件相同，`record.rs` 均为 Git blob `2be3360eb375eddc014d3550262ce7a882d814cc`。编译前发现旧核对脚本固定了资源守卫之前的三个源码标识；对照实际改动后只同步了 `engine.rs`、`ffi.rs` 和 `values.rs` 的标识，不修改输入、拒绝条件或预期字节。复用本次资源守卫的 DLL、导入库和构建依赖清单，没有为本项另编 Rust。

MSVC 14.44.35207 / Windows SDK 10.0.26100.0 按上面的 C11 参数编译一次。`dumpbin /imports:wang_embed.dll` 核出 11 个实际导入：仅用 `init` 初始化，另有 `eval`、`call`、`result_handle`、`value_get_key`、`value_release`、`shutdown` 和四个 `record_` 接口（`export`、`migrate`、`preflight`、`import`），以上省略 `wang_embed_` 前缀。

| 阶段 | 本次 PID | 实测文件：原件 / 目标 | stdout SHA-256（含 CRLF） |
|---|---:|---|---|
| `write` | 122204 | 50 / 62 字节，均符合独立预期 | `4B0A03C1B2E7386FB3E10FF3529CF872D383EA4FFB8D0791208468423E453F3C` |
| `migrate` | 103200 | 50 / 66 字节；拒绝时仍为 50 / 62 字节 | `977CEB907D1DC4F4A3B53DB89CEEC265ADC48129AC0186466CEA2CF3CB446868` |
| `read` | 83496 | 50 / 66 字节，均未改写 | `59A67DA4C2F410C7815707E680E198EAA36712CB0C8218BF61B2B32FA43AEB18` |

各进程退出后分别留存两份文件，逐字节和 SHA-256 均与上表预期一致。失败现场由宿主在同一进程内检查，不把写完后的快照当作拒绝路径的证据。第二步模板非法时，第一步已经产出了正确的 53 字节，但目标仍是原有内容，暂存文件不存在；成功时 1 号字段保留 41，3 号保留“猫”、NUL 和感叹号，4 号从 v2 继承 7（不是 v3 的 99），5 号按 v3 新 ID 取 9（不是同名旧字段的 41）。v4 直接读取后重编码为 40 字节。

- 本次 `record-persist.exe` SHA-256：`62352E4D3B55AD0C1BF8BF46CEC310AB3F67C9C54D043590C0F03D6DD00509C1`。
- `wang_embed.dll`：`99806A305119700578884C5799802BEE97C20196DFED7BBFA4D8E574E160D514`；`wang_embed.dll.lib`：`136B8F2C5A667BA5A49CEBEE586BFF891CC8BD404EBF196A5E01E99BB9774CBD`。
- 五个 Win32 Job 均在首条指令执行前纳管，编译限 60 秒，其余各 15 秒。全部根进程退出码 0，双流 EOF，stderr 为空。三个宿主和导入检查自然清空；仅编译组在 EOF 后等 8 秒仍有已确认组内的 `vctip`，由所属 Job 回收。最后每组活动进程数均为 0。该组总收据 SHA-256：`A42C8351CBA78FB58B2C7FDB64059482642C0462BD36027C49F3C689AB1C0BF3`。
