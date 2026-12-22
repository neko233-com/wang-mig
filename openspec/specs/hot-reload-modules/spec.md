# hot-reload-modules — `hot var`、源码监听、`.wanglib` WBC 容器与热替换

## Purpose

> 范围：热更全局声明、VM 装载保留策略、`wang run -w` 源码轮询、重载后状态命运、`.wanglib` WBC 容器打包/装载/监听替换/失败保留、签名 WBC 更新与依赖闭包等未落地项。
> 不含：反射元数据（见 [`../annotations-reflection/spec.md`](../annotations-reflection/spec.md)）、VM 基础 API（见 [`../interpreter/spec.md`](../interpreter/spec.md) R1）、包注册表与 Git 拉取（见 [`../package-registry-git/spec.md`](../package-registry-git/spec.md)）。
> 实现：`crates/wang-core/src/interp.rs`、`interp/hybrid.rs`、`loader.rs`、`hybrid/{container,build,vm,update}.rs`、`wanglib/{target,watch}.rs`、`crates/wang-cli/src/main.rs`。
> 旧 `.wanglib` 源码归档（`WANGLIB\x01`）与 `WANGLIB\x02` 冷帧已从生产路径删除；`.wanglib` 仅为 `WANGWBC1` / `wanglib/1` / `wbc/1` WBC 容器。源码热更（`Vm::load`）与 WBC 热更（`HybridRegistry::load`）是两条独立装载路径，规则分别标注。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-hot-var | `hot var` 声明约束 | [implemented]（源码路径；WBC 路径要求同名同类型） |
| R2-preserve-load | `load(program, preserve_hot)` 保留策略 | [implemented]（源码路径；WBC 路径见 R6/R7） |
| R3-watch-loop-source | `-w` 内容轮询、重装与日志 | [implemented]（源码路径） |
| R4-state-fate | 重载后状态命运表 | [implemented]（源码路径；WBC 路径按 R6/R7） |
| R5-type-compat | hot 全局类型兼容校验 | [implemented]（源码路径；不兼容即拒绝+回滚） |
| R5b-schema-migrate | 字段级 schema 迁移（新增/删除/递归迁移/@Default） | [implemented]（源码路径单测 + 端到端实测；WBC 路径不做字段级迁移） |
| R6-wanglib-archive | `.wanglib` WBC 容器打包与装载 | [implemented]（WBC `WANGWBC1`；全语言 lowering 缺口见 wanglib-packaging R1） |
| R7-wanglib-hot-swap | `.wanglib` WBC 监听替换、代际改绑、失败回滚 | [implemented]（CLI/宿主/Embed 测试实测；拒绝时旧代继续服务） |
| R8-version-signature-closure | WBC 签名更新、防回滚与依赖闭包 | 签名更新 [partial]（`hybrid::update` API + `publisher-archives` 夹具）；依赖闭包/生产信任 [planned] |
| R9-module-incremental | 模块级增量热装卸 | [planned] |
| R10-aot-hot-reload | AOT / wasm 侧热更 | [planned] |
| R11-use-cases | 后端 / 客户端热修场景 API | [partial]（WBC `.wanglib` 替换机制可用，场景 API 未定义） |
| R14-plugin-capability-gating | 插件能力元数据与装载前校验 | [partial]（WBC section 9 `required_capabilities`、section 10 构建 profile 策略快照与 VM/Embed 安装前准入已落地；`wang-host` 路径式 C ABI `with_modules` 与 C 会话 ABI `wang_host_session_create_with_modules` 模块 allow-list 准入已落地；静态路径清单与宿主 `host_policy` 预安装检查已落地） |

---

## Requirements

### Requirement: R1-hot-var — `hot var` 声明约束 [implemented]（截至 2026-12-06 构建实测）

顶层热更状态 MUST 声明为 `hot var`；`hot` MUST 只与 `var` 组合，`hot let` MUST 报错：`` `hot` globals must be declared with `var` so their state can be restored ``。

- 依据：`crates/wang-core/src/ast.rs`（`GlobalDecl { mutable, hot }`）、`parser.rs`；探测命令：`target\debug\wang.exe check examples\Hello.wang`。
- 约束：非 hot 全局重载时不保留（见 R4）；hot 变量类型 MUST 前后兼容（见 R5）。
#### Scenario: R1-hot-var 场景
- **Given** `hot var ticks: i32 = 0;`，**When** `-w` 模式触发一次重载，**Then** `ticks` 旧值被保留（兼容时）；**Given** `hot let x = 1`，**Then** 诊断含 `hot`/`var` 错误文案。

### Requirement: R2-preserve-load — `load(program, preserve_hot)` 保留策略 [implemented]（截至 2026-12-06 构建实测）

`Vm::load(project, preserve_hot)` MUST 在 `preserve_hot = true` 时取出旧全局表中的 `hot` 旧值；经 R5/R5b 迁移成功则写入新工程，任一槽位不兼容则整体回滚旧工程/全局/函数/结构表并返回诊断；`false` 时全部按新工程初始化表达式重建。

- 依据：`crates/wang-core/src/interp.rs`（`preserved` 收集、`preserved_keys` 跳过初始化、失败回滚旧工程/全局/函数/结构表与 `reload_count`）
- 约束：hot 旧值跳过新初始化表达式；装载失败整体回滚，不留半更新 VM；`reload_count` 首次装载不计入。
#### Scenario: R2-preserve-load 场景
- **Given** 已运行一次的 VM，**When** `load(new_program, true)` 且 hot 全局兼容，**Then** 该全局保留旧值；非 hot 全局按新声明重建。

### Requirement: R3-watch-loop-source — `-w` 源码轮询、重装与日志

`wang run -w <src.wang>` MUST 约每 200 ms 比较已发现源码、清单和锁的内容。文件内容变化或已跟踪可选配置的增删须触发重建，只有 mtime 变化不触发。

每次尝试 MUST 重新加载并验证清单和锁，重新解析导入并授权。语法缓存只复用成功且字节相同的解析。只有本轮实际检查输入完全匹配时，MAY 复用同一进程仍存活的检查结果；否则 MUST 重新检查。不以轮询指纹证明缓存命中。

源码基准 MUST 来自实际用于检查的字节，不能用事后采样确认未检查的第二次编辑。通过验证才发布候选，VM 在主入口语句边界尝试安装。失败保留旧程序，成功重新进入 `main`；归档 watch、热状态迁移和持久原生缓存不变。

#### Scenario: 同时间戳的依赖编辑

- **WHEN** 第二个已导入文件的内容改变，但长度和 mtime 保持不变
- **THEN** watcher MUST 重新检查并发布与冷启动行为一致的程序。时间戳单独改变不发布，不以旧 AST 隐藏依赖变化。

#### Scenario: 编译期间又编辑初始或新导入的源码

- **WHEN** 初始构建或一次重建已读取某个源文件，而该文件又在 watcher 记录基准前变化
- **THEN** 下一次内容采样 MUST 将其与实际检查的旧字节比较，不会永久吞掉第二次编辑。

#### Scenario: Save the new ordinary local leaf after an import failed

- **WHEN** a checked local source is edited to import a single-component relative `.wang` leaf beside it in the canonical project, and the actual known path does not exist
- **THEN** the watch attempt MUST report the import error and retain the running program
- **AND** it MUST monitor the resolver-observed leaf for presence, without reading unvalidated source or replaying a discovery pass; a save of that leaf alone MUST retry ordinary validation before publishing a candidate
- **AND** outside paths, package lookups and undiscovered directory contents MUST NOT become presence probes

#### Scenario: 未选中的策略修改

- **WHEN** 只修改未选中的模块 profile，并且已解析的依赖图、源码、生效授权与锁不变
- **THEN** watcher SHALL 复用当前仍存活的已检查程序，照常发布已验证候选并按现有规则保留热状态。

#### Scenario: 已检查输入必须完全一致

- **WHEN** watcher 尝试复用已检查程序
- **THEN** 本轮 MUST 匹配有序模块图、源码字节与来源、导入别名、入口、选中的 profile、生效授权与裁剪集合及各已使用包的锁摘要。无效清单或锁、导入授权失败和语义错误不能用旧缓存掩盖。

#### Scenario: 依赖锁、源码或生效策略改变

- **WHEN** 任何已使用包的锁字节、源码、解析后的导入或生效策略改变，或本轮授权不通过
- **THEN** watcher MUST 重新检查或明确拒绝本轮，不能以旧程序检查结果放过本轮的错误；仍由 VM 原子安装通过验证的候选。

#### Scenario: A newly imported local sibling first saves invalid UTF-8

- **WHEN** an ordinary single-component relative `.wang` source beside its importer is read at its canonical path inside the root package but fails UTF-8 decoding
- **THEN** the watcher MUST retain the checked program and remember a content fingerprint of those exact rejected bytes, without a new syntax or semantic cache entry
- **AND** a repair to that dependency alone MUST trigger the usual checked retry, even when the size and timestamp match or the repair precedes the failed snapshot
- **AND** unchanged rejected bytes MUST NOT cause a retry loop, and this recovery MUST NOT add failed reads from external packages

### Requirement: Source watch supersedes an unconsumed offer

The source watcher MUST withdraw a pending offer when a tracked input's newly observed bytes differ from the known bytes of that offer.

#### Scenario: A newer source save is rejected before the VM takes the offer

- **WHEN** source watch has queued a checked replacement and later observes different complete bytes for the same tracked input
- **THEN** it withdraws the unconsumed offer under the mailbox lock before checking that observation
- **AND** if the changed bytes are first proven by a failed check's actual source or configuration reads, it withdraws the offer before reporting that rejection
- **AND** neither withdrawal nor rejection changes the installed program or its hot state; a later checked replacement can still install at a VM safe point

#### Scenario: Unavailable inputs and offers already taken

- **WHEN** a poll only says a path is unavailable, missing, unchanged, or lacks known old bytes
- **THEN** that poll alone does not withdraw the offer
- **AND** withdrawal neither augments the watched input graph nor revokes a candidate the VM already took; it does not speak for writes the watcher has not observed

### Requirement: Release startup ownership of watched programs

CLI source and archive launchers and the native plugin host MUST transfer their initial checked program to the VM without retaining a launch-only strong reference while it runs.

#### Scenario: A source watcher outlives the first program
- **WHEN** the source watcher records its baseline and the VM replaces the initial application
- **THEN** the watcher retains input fingerprints and paths but does not keep the initial checked program alive
- **AND** real active calls and jobs may retain their own references until they finish

#### Scenario: An offered program is not committed
- **WHEN** a checked library without an application entry is offered to the running source VM
- **THEN** the currently installed program remains available and the rejected program has no startup owner
- **AND** a later compatible application can still commit

#### Scenario: An archive is installed
- **WHEN** a checked archive is handed to the CLI runner or native plugin host
- **THEN** startup transfers the program without cloning it for the watch loop
- **AND** the archive observer still watches the bytes originally read, not a second disk sample

### Requirement: R4-state-fate — 重载后状态命运表 [implemented]（截至 2026-12-06 构建实测）

本项 MUST 遵守以下行为与支持边界：

| 状态类别 | 重载后命运 |
|---|---|
| `hot var` 全局 | 兼容时按 R5/R5b 迁移保留；不兼容拒绝本次热更并回滚（R5） |
| 普通 `let` / `var` 全局 | 不保留，按新工程初始化表达式重建 |
| 局部变量 / 活跃调用帧 | 不保留；重载在语句边界换装，无按帧保护（见 R9） |
| 函数 / 结构定义 | 整体替换为新工程函数表与结构表 |

- 依据：`crates/wang-core/src/interp.rs`（`load` 重建 `functions`/`structs`/`globals`、`reload_slot` 语句边界换装）、`main.rs`（重载前上一轮 `run` 已返回）
- 约束：引用计数即时释放旧对象的无环部分；旧对象成环时按 [`../gc-memory/spec.md`](../gc-memory/spec.md) R3 为设计内泄漏，不被收集器打断。
#### Scenario: R4-state-fate 场景
- **Given** 非 hot `var counter` 与 `hot var ticks`，**When** 两次重载间分别累加，**Then** `ticks` 保留，`counter` 每轮回到初始化值。

### Requirement: R5-type-compat — hot 全局类型兼容校验 [implemented]（2026-12-07 构建与端到端实测）

保留 hot 旧值前 MUST 比对新声明类型与旧值种类：布尔对布尔、整数按位宽回绕相等、`f32` 按 `f32` 精度、`f64` 恒匹配、string/json/Array/List/Map/Set/Queue/Obj 按种类匹配；其余不匹配。

- **不兼容裁决**：类型不兼容 MUST 拒绝本次热更，`Vm::load` 整体回滚到旧工程/旧全局/旧函数表/旧结构表/旧 `reload_count`，旧模块继续服务；诊断 MUST 命名冲突槽位（`<全局>.<字段>`）与 expected/found 类型，文案形如 `` `room.hp`: expected string, found int ``。
- 依据：`crates/wang-core/src/interp.rs`（`migrate_hot_value` 标量分支、`load` 回滚分支）
- 约束：不再静默回退默认值；标量改类型、字段改类型、类被删除/重命名均属拒绝情形。
#### Scenario: R5-type-compat 场景
- **Given** hot 旧值 `i32`、新声明仍 `i32`，**When** 重载，**Then** 保留；新声明改为 `string`，**Then** 装载被拒绝，旧值与旧代码继续运行，stderr 出现 `hot-swap rejected` 与类型诊断。

### Requirement: R5b-schema-migrate — 字段级 schema 迁移 [implemented]（源码 `Vm::load` 路径；2026-12-07 单测 + 端到端实测）

> 适用范围：本项规则适用于源码热更 / 源码 VM 的 `Vm::load(new, true)` 路径。`WANGWBC1` WBC 热更只按 `(module, name)` 与精确 `RegType` 复制 `hot` 全局，不做 class/容器字段级迁移；对 WBC 归档需要字段迁移时应走源码热更或冷启动。

`hot var` 持有 class 实例 / List / Map 时，未声明稳定字段 ID 时 MUST 按字段名递归迁移，而非整对象丢弃：

#### Scenario: R5b-schema-migrate 场景
- **Given** v1 `Room { hp: int; owner: string }`，**When** 换入 v2 `Room { hp: int; @Default(3) level: int }`，**Then** `hp` 旧值保留、`level=3`、`owner` 丢弃并打印 dropped field 行；**Given** v2 `hp: string`，**Then** 拒绝且 v1 继续服务。

**R5b-schema-migrate 约束与验证依据**

- **未标记的 class 实例**：按字段名匹配；同名兼容字段递归迁移；v2 新增字段取类型零值，或字段上 `@Default(<literal>)` 注解值（注解字面量与字段类型不匹配时拒绝）；v2 删除的字段丢弃，并打印一行 `` [wang] hot-swap: dropped field <name> ``；字段类型不兼容 → 拒绝 + 回滚 + 确切诊断；类在 v2 被删除或重命名 → 拒绝。
- **List / Array / Set / Queue**：元素按元素类型递归迁移；**Map**：键与值分别递归迁移；**Json / bytes**：复制内容，避免候选初始化失败后污染上一代。
- 迁移发生在装载阶段、新工程初始化表达式执行之前；被保留的字段跳过 v2 初始化表达式。

- 依据：`crates/wang-core/src/interp.rs`（`migrate_object`、`field_default`、`value_from_annotation`）、`crates/wang-core/tests/hotswap.rs`、`examples/hotpatch/V1.wang` / `V2.wang`
- 约束：新增 class 字段必须按声明递归构造。紧凑 `struct` 不允许作为全局变量或类字段，不属于该迁移路径。

### Requirement: Explicit default for a newly migrated ordinary enum field
VM preservation of an unmarked class instance MUST permit an added ordinary enum field to select one explicit `@Default(member = "Name")` from its checked candidate declaration. It MUST NOT evaluate an initializer, choose by raw integer, use implicit zero or change the compatibility rules for fields that already exist.

#### Scenario: New nested state under a retained alias
- **WHEN** a candidate adds a class whose enum field names an existing member in its single default annotation
- **THEN** migration MUST initialize that field using the member's exact checked code, preserving aliases and independence of distinct instances
- **AND** a later valid reload MUST retain the live member rather than applying the annotation again

#### Scenario: Missing or invalid member
- **WHEN** an added field lacks a valid single explicit member, names a variant absent from the exact enum, or applies the member clause to a non-enum field
- **THEN** VM migration MUST reject the candidate with E_HOT_SCHEMA_INCOMPATIBLE and the field path before publication, keeping the previous generation usable for retry

#### Scenario: A retained member is no longer compatible
- **WHEN** a previously installed value loses its enum owner, member name or encoding
- **THEN** migration MUST reject the candidate even if a valid default is present, and MUST NOT replace the live value

### Requirement: R5d-transaction — 嵌套状态隔离与整代提交

VM MUST 以入口角色或依赖模块路径，加声明名匹配热全局与 class；不能依据易变的模块序号转移状态。枚举值须核对前后类型、模块与成员名和编码，包括字段与容器项。迁移的同类型别名在新一代共享新副本。旧版本对象图不被候选初始化原地修改；仅提交后计入换装次数、输出字段删除日志。初始化期间到来的下一版只在事务外的后续语句边界处理。

#### Scenario: 新增字段与拒绝条件
- **WHEN** 新增一个含嵌套 class 的字段
- **THEN** 按新声明递归采用合法的 `@Default` 或类型零值，不执行新 hot 初始式；越界默认值、无有效零值、循环默认、超过 32 层或一次新增超过 65536 个字段时拒绝并定位到槽位。

#### Scenario: 连续成功与失败
- **WHEN** 同一 VM 交替加载两个兼容版本至少 1000 轮，并在每轮插入字段冲突或修改候选容器后触发初始化错误
- **THEN** 失败不计入换装，旧版本仍可调用并看到原值；成功时延续之前已提交的计数，初始化副作用不重复。此项不保证撤销外部 I/O、共享句柄或宿主回调。

### Requirement: R5c-migration-matrix — 字段/标量迁移矩阵 [implemented]（2026-12-08 单测实测）

重载 MUST 逐槽检查迁移兼容性；任一槽位不兼容时整包回滚。

#### Scenario: R5c-migration-matrix 场景
- **Given** v1 `code: int32 = 7`、`price: float32 = 1.5`、字段 `owner`，**When** 换入 v3 `code: int64`、`price: float64`、新字段 `sku: string`，**Then** 拓宽值保留、`owner` 丢弃、`sku` 取零值；**Given** `int64 = 3_000_000_000` 收窄到 `int32`，**Then** 拒绝且旧值保留；**Given** `int` 改 `float64`，**Then** 跨种类拒绝。

**R5c-migration-matrix 约束与验证依据**

判定在装载阶段逐槽位进行；任一槽位不兼容即整体拒绝 + 回滚（R5），不做部分迁移。

| 旧 → 新 | 判定 | 处置 |
|---|---|---|
| `bool` → `bool` | 种类相同 | 保留 |
| 整型同宽度（`int`/`int8`…`int64`、对应 `uint`） | 旧值在目标宽度内往返 | 保留；收窄越界即拒绝 |
| 整型拓宽（如 `int32` → `int64`） | 旧值落在新宽度内 | 保留 |
| 整型收窄（如 `int64` → `int32`） | 值能经目标宽度 `wrap` 往返 | 保留；不能往返则拒绝 |
| 有符号 ↔ 无符号 | 不跨符号判定 | 拒绝 |
| `float32` → `float64` | 种类相同 | 保留 |
| `float64` → `float32` | 值能往返 `float32` | 保留；越界/精度丢失则拒绝 |
| `string` → `string` | 种类相同 | 保留 |
| 跨种类：`int`↔`float`、`int`↔`string`、`bool`↔其他 | 种类不同 | 拒绝 |
| `List`/`Array` 元素 | 元素递归兼容 | 保留；任一元素不兼容则拒绝 |
| `Map` 键/值 | 键值递归兼容 | 保留；键或值不兼容则拒绝 |
| `Set` / `Queue` | 元素递归兼容 | 复制；不匹配拒绝 |
| `Json` / `bytes` | 种类匹配 | 复制；不匹配拒绝 |
| class 实例 | 默认按字段名递归；标记的版本化 Schema 按 R5e–R5g | 保留；冲突字段拒绝 |
| 新增方法 | 整函数表替换 | 新版本可调用 |
| 删除方法 | 整函数表替换 | 新版本中该函数不存在；旧帧回卷后不再解析到它 |
| 业务函数整体改写（签名不变） | 整表替换 | 允许；调用方按新实现执行 |
| 包 `version` 大版本跃迁 | 当前仅作展示元数据 | 不参与兼容性门禁；schema 兼容才允许换装（版本门禁属 R8 planned） |

- 依据：`crates/wang-core/src/interp.rs`（`migrate_hot_value` 整型/浮点分支）、`crates/wang-core/tests/hotswap.rs::hotswap_migrates_v1_to_v3_schema` / `hotswap_rejects_narrowing_out_of_range` / `hotswap_rejects_int_to_float`

### Requirement: R5e-stable-field-ids — Explicit field identity declarations

Ordinary checking MUST validate `@WangSchema(id = "...", version = ...)` on a nongeneric class, `@WangField(id = ...)` on each field and repeatable class-level `@WangReservedField(id = ...)`. Marked classes support only bool, scalar integers and floats, string, bytes and JSON fields.

#### Scenario: Ordinary checking rejects an invalid declaration
- **WHEN** a declaration uses an unsupported field type, malformed, misplaced or duplicate annotations, duplicate schema or field IDs, overlapping active and reserved IDs, or field metadata without an opt-in class
- **THEN** ordinary checking MUST reject that declaration with `E_HOT_SCHEMA_INVALID`

#### Scenario: Ordinary checking accepts the stated ID bounds
- **WHEN** a schema ID is a project-unique string of 1–128 ASCII letters, digits, '.', '_' or '-', and version and field IDs are positive uint32 values
- **THEN** these values satisfy the basic ID and version requirements

### Requirement: R5f-stable-schema-preflight — Version and tombstone validation before initialization

A preserving VM load MUST compare marked declarations by logical module identity and class name, even without live instances. It MUST reject incompatible schema generations with `E_HOT_SCHEMA_INCOMPATIBLE` before evaluating candidate initializers. A cold load starts a fresh schema history.

#### Scenario: Reject incompatible schema version or shape changes
- **WHEN** a candidate removes or renames a marked class, changes its schema ID or the type of a retained field ID, toggles schema mode on an existing class, downgrades the version, or changes field names, active IDs or reservations without increasing the version
- **THEN** the VM MUST retain the previous project and values without evaluating candidate initializers, even if no instance exists
- **AND** changing only field declaration order MUST be allowed without a version bump

#### Scenario: Retire field IDs permanently for the installed schema
- **WHEN** a candidate removes an active ID without reserving it or removes or reuses a reserved ID from the installed declaration
- **THEN** the preserving load MUST be rejected before candidate initialization

### Requirement: R5g-stable-field-migration — Migrate hot values by stable ID

Opted-in hot objects MUST retain values by field ID and drop retired IDs. Only new IDs receive safe defaults. Reuse the existing transactional snapshot and aliases. Legacy classes keep name-based migration. This is not a persistence format, a package/ABI identity, a custom conversion hook or native machine-code replacement.

#### Scenario: Rename a retained field and retire another ID
- **WHEN** a new checked archive renames or reorders a retained field with the same ID, increases the version, tombstones a removed ID, and adds a new ID
- **THEN** the new field spelling reads the retained value, the old ID is dropped, and only the genuinely new ID receives a safe default

#### Scenario: A compatible candidate later fails during initialization
- **WHEN** initialization writes through aliases to renamed candidate fields and then fails
- **THEN** the previous project remains installed and its old values remain unchanged

### Requirement: R6-wanglib-archive — `.wanglib` WBC 容器打包与装载 [implemented]

`.wanglib` MUST 定位为 **`WANGWBC1` / `wanglib/1` / `wbc/1` WBC 程序容器**：保存 `wangmeta`、WBC 字节码、栈图与可选 `wbc-program/1` 程序段；不保存旧式源码归档 JSON 头或模块源码文本；构建时由检查后的 `CheckedProject` 降低为 WBC 并写入容器（`wang build-lib` / `wang build --mode lib`）；`wang run <file>.wanglib` 使用 `Lib2Image::decode` 校验魔数/ABI/target/摘要/镜像/程序/栈图/slab，再通过 `Vm::load_hybrid_module` 安装并调用入口导出。

#### Scenario: R6-wanglib-archive 场景
- **Given** 可完整降低的源工程（如 `examples/hotpatch`），**When** 执行 `wang build-lib` 生成 `.wanglib` 后 `wang run` 该归档，**Then** 首个 8 字节为 `WANGWBC1`，`Lib2Image::decode` 返回 `ArchiveTarget::Server`，stdout/退出码与直接 `wang run` 源码一致；不出现旧 `WANGLIB\x01` 安装提示。
- **Given** 旧 `WANGLIB\x01` / `WANGLIB\x02` 文件，**When** `wang run` / 宿主 / Embed 打开，**Then** 在安装前以 legacy 诊断拒绝。

**R6-wanglib-archive 约束与验证依据**

- 依据：`crates/wang-core/src/hybrid/container.rs`（`WBC_MAGIC = b"WANGWBC1"`、`WBC_PRODUCT = "wanglib/1"`、`WBC_RUNTIME = "wbc/1"`、`Lib2Image::encode/decode`）、`hybrid/build.rs::{build_lib2,build_wbc_executable}`、`wanglib/{target,watch}.rs`、`crates/wang-cli/src/main.rs`（`build-lib` → `cmd_build_lib_lib2`；`.wanglib` 后缀 → `cmd_run_lib` / `run_embedded`）
- 探测命令：
  ```
  target\debug\wang.exe build-lib examples\hotpatch -o <dir>\hotpatch.wanglib
  target\debug\wang.exe run <dir>\hotpatch.wanglib
  ```
  输出首行 `wanglib (wanglib/1 WBC program container, WANGWBC1; runtime wbc/1): wrote ...`，随后输出 `server room-42 generation=1`（见 `crates/wang-cli/tests/cli_tools.rs::build_lib_mode_writes_archive_and_manifest`）。
- 约束 1：`.wanglib` ABI 字段是 WyABI 版本（当前 1）；旧 `--format` 选择已移除且作为未知参数拒绝（`build_lib2_format.rs::format_flag_is_rejected_everywhere`）。
- 约束 2：`build-lib` 对 `android` / `ios` 目标要求严格完整 WBC 降低（`ExecutionContract::require_strict_wbc`），不完整时失败且不写出归档/sidecar；`server` 目标可产出带 `wbc_complete=false` 的容器并在 sidecar 报告 `aot_only`/`skipped`，不得把其宣称为完整 WBC 执行。
- 约束 3：首次装载（`load_hybrid_module`）建立 `HybridRegistry` 方法槽与 `bind`；不读取源码段重做类型检查，不执行旧 `build_sources_with_links` 源码归档路径。

### Requirement: R7-wanglib-hot-swap — `.wanglib` WBC 监听替换、代际改绑、失败回滚 [implemented]

`wang run <file>.wanglib --watch` MUST 以 `WbcArchiveWatch` 约每 200ms 轮询归档内容，对完整字节计算 SHA-256 并以实际交给 `Lib2Image::decode` 的字节为观测依据。mtime 单独变化不得重复入槽；不同字节即使同样长度与时间戳，也应重新校验。AOT `WANG_PLUGIN` 宿主（`wang_host_run_watch`）与 CLI 共用同一内容观察；宿主/嵌入/CLI 对 `WANGLIB` 魔数在安装前拒绝。校验成功的新镜像发布到 `WbcReloadSlot`，VM 在 WBC 安全点消费并调用 `HybridRegistry::load`（首次 `bind`、后续 `rebind`，代际严格递增），随后 `run_hybrid_main_watch` 重新进入入口导出；失败分两层处理：

#### Scenario: R7-wanglib-hot-swap 场景
- **Given** watch 模式运行中的 WBC `.wanglib`（含 `hot var`），**When** 被校验通过的新 `WANGWBC1` 镜像覆盖，**Then** 方法槽改绑到新代、旧代库在无在途帧后回收、进程 PID 不变，兼容 `hot var` 按同名同类型保留。
- **Given** 覆盖为损坏字节、旧 `WANGLIB` 魔数或候选初始化失败，**When** watch/VM 处理，**Then** 出现 `[wanglib] WBC reload rejected: <reason>` 或 `[wang] WBC hot-swap rejected: <diagnostic>`，旧代继续服务且不重启进程。

#### Scenario: CLI and native plugin watch distinguish archive contents from metadata
- **WHEN** either watcher observes an identical image after a touch or a temporary missing-file interval
- **THEN** it MUST NOT enqueue a replacement or restart the live entry
- **AND WHEN** a different image replaces it with the same length and modification time
- **THEN** the watcher MUST decode and validate that image and allow compatible code to take effect with hot state intact

**R7-wanglib-hot-swap 约束与验证依据**

- watcher 解码/校验失败：`WbcArchiveWatch::poll` 返回错误且不更新已观测指纹，CLI 打印 `[wanglib] WBC reload rejected: <message>`，原生宿主打印 `[wang-host] WBC reload rejected: <message>`，不发布候选。
- VM 装载失败：`HybridRegistry::prepare_load` 在提交方法表前完成解码/导入解析/全局初始化；失败不改变当前 `libs`/方法表/全局存储，`run_hybrid_main_watch` 打印 `[wang] WBC hot-swap rejected: <load_error>` 并继续旧代循环（不重启进程、不回滚旧入口）。
- 提交时方法表 rebind 失败会恢复已改绑槽位快照；旧代库归档仅在 inflight 归零后由 `drain_archived` 回收，句柄表跨 reload 不清空。

装载语义 MUST 为整代替换：

- 旧代方法实现整体归档并停止作为新调用目标；新代方法表绑定新 WBC 方法实现，导出名映射重建到当前代。
- 新代全局存储按新入口初始化表达式建立；旧代 `hot var` 仅在同 `module`、同 `name`、同 `RegType` 时复制到新代；非 hot 全局不保留。
- WBC 路径不做源码 VM 的 class/字段级 schema 迁移，也不按类型不兼容拒绝全局迁移（不匹配时采用新代初始化值）；需要字段迁移或严格热 schema 时走源码 `Vm::load` 路径。
- 旧模块独有导出不得在新代继续可调用（导出映射重建）；旧代仅对既有在途帧/旧方法句柄可用。

- 依据：`crates/wang-cli/src/main.rs`（`cmd_run_lib` watch 循环）、`wang-core/src/wanglib/watch.rs`、`hybrid/vm.rs::{HybridRegistry::load,prepare_load,install_prepared,copy_hot_from,drain_archived}`、`interp.rs::{reload_hybrid_module,run_hybrid_main_watch}`、`interp/hybrid.rs`、`crates/wang-host/src/lib.rs`（`wang_host_run_watch`）
- 回归证据：`crates/wang-core/src/interp/hybrid.rs::hybrid_watch_reloads_and_restarts_main_preserving_hot_globals`、`main_vm_loads_calls_and_reloads_hybrid_module`；`crates/wang-cli/tests/watch_archive.rs`（内容观测、拒绝保留旧代、失败初始化恢复、恢复已安装镜像）；`crates/wang-host/tests/wbc_watch.rs`（`watch_reloads_validated_wbc_replacement_and_stops_when_main_exits`、legacy 拒绝）；`crates/wang-embed/tests/embed_test.rs` 与 `d07_client_archive.rs`。
- 约束：半写入窗口由打包侧 `.tmp`+rename 规避；拒绝后 watcher 继续监控，下次可装载新版仍可换装。

### Requirement: R8-version-signature-closure — WBC 签名更新、防回滚与依赖闭包 [签名更新 partial；依赖闭包 planned]

下载型 WBC 热更 MUST 支持宿主侧签名鉴权、严格 WBC 完整性与防降级 admission；当前实现位于 `wang_core::hybrid::update`，生产信任提供者/受保护会话已落地，设备/商店验收另计。

- 依据：`crates/wang-core/src/hybrid/update.rs`（`HotUpdateHost`、`HotUpdateFacts`、`admit_wbc_update`、`admit_and_commit`、`RollbackStore` / `FileRollbackStore`、`HotUpdateError`）、`update::signed`（`UpdateSigningPolicy`、`transcript`、`verify_envelope`、`seal_payload`、`open_payload`，feature `publisher-archives`，Ed25519 + AES-256-GCM，域 `WANG.wbc-hot-update.v1\0`）、`hybrid/vm.rs::HybridRegistry::load_signed_update`
- 已实现 [partial]：封套鉴权覆盖 product/channel/target/`security_epoch`/`wbc_abi`/完整 payload；`admit_wbc_update` 拒绝零/倒退 epoch（`E_UPDATE_ROLLBACK`）、目标不匹配（`E_UPDATE_TARGET`）、ABI 不匹配（`E_UPDATE_ABI`）、native slab/FullAot/非完整 WBC（`E_UPDATE_NATIVE_FORBIDDEN` / `E_WBC_INCOMPLETE`）以及 iOS 非纯解释策略（`E_APPLE_W_X`）；`load_signed_update` 在预检/装载失败或 rollback store 提交失败时保持旧代与旧 epoch，且不提前推进 epoch。
- 约束：`FileRollbackStore` 是本地原子单行存储，安全目录保护由宿主负责；生产公钥分发/轮换、多发布者/密钥撤销、下载与持久更新编排已由 `TrustProvider`/`ProtectedUpdateSession` 覆盖；本机/模拟器/Kiri 验收即可，物理设备与平台商店验收非门禁；不得把 feature 内夹具宣称为完整发布体系。
- 未实现 [planned]：WBC 容器内 `signature` section、依赖闭包哈希比对、版本协商与模块链接结构校验；旧源码归档的 `links`/header 校验已随格式删除。

#### Scenario: R8-version-signature-closure 场景
- **Given** 已由可信公钥验签的 WBC 更新封套，**When** 装载更高 epoch、匹配目标/ABI 且严格完整 WBC 的载荷，**Then** 先完成容器/装载预检，再提交 security epoch 并改绑到新代；**Given** 较低 epoch、篡改、错误受众/目标或含 native slab，**Then** 拒绝且旧代与旧 epoch 保持可用。

### Requirement: R9-module-incremental — 模块级增量热装卸 [planned]

目标契约：重载 SHALL 按模块粒度替换符号表，而非全量重解析 + VM 整体重装；需要模块 id、符号表版本、活跃帧保护与两阶段切换，验收为“只重载改动模块，其它模块活跃帧与状态不失效”。

- 依据：`crates/wang-core/src/loader.rs`（一次性装载全部模块）、`interp.rs::load`（整体替换函数/结构表）、`hybrid/vm.rs::HybridRegistry::load`（整代 WBC 改绑）
- 约束：`.wanglib` WBC 整代改绑已实现（R7），旧代库归档至在途帧退出；当前源码轮询与 WBC 替换仍以整工程/整代为单位，按单 module 粒度的增量换入与符号级活跃帧保护尚未实现，设计稿在 changes 冻结。
#### Scenario: R9-module-incremental 场景（目标）
- **Given** 模块 `a.wang`/`b.wang`，**When** 仅改 `a.wang` 触发重载，**Then** `b` 已解析定义与存活对象不被重建；当前两者随全量重装刷新。

### Requirement: R10-aot-hot-reload — AOT / wasm 侧热更 [planned]

目标契约：AOT 产物与 wasm 包 SHALL 具备进程内热更（AOT 原生代码替换、wasm 模块实例替换），复用同一套 `hot var` 保留语义。

- 依据：`crates/wang-aot/src/lib.rs`、`crates/wang-host/src/lib.rs`（原生入口与插件 VM）、`crates/wang-wasm/src/lib.rs`（单实例 VM）。
- 约束：桌面原生程序可选的 [VM 插件宿主](../aot-plugin-host/spec.md)负责 `WANGWBC1` `.wanglib` 整代替换；这不是原生机器码替换，也不代表 [Wasm 实例替换](../wasm-target/spec.md)已实现。
#### Scenario: R10-aot-hot-reload 场景（目标）
- **Given** 运行中的原生可执行文件，**When** 请求替换编译进主程序的机器码，**Then** 目标是在不重启时保留热状态；当前该路径仍需重启，与替换 `.wanglib` 区分。

### Requirement: R11-use-cases — 后端 / 客户端热修场景 API [partial]

目标契约：热更模型 SHALL 支撑后端战斗逻辑热修、配置热更、客户端 UI 脚本刷新；可变状态 MUST 显式声明 `hot var`；提供补丁包、版本回执、回滚等场景化 API。

- 依据：`interp.rs`（hot 保留链路）、`main.rs`（源码 watch 与 `.wanglib` watch 循环）
- 约束：当前只在解释器进程内生效；补丁包格式、版本回执与回滚协议尚未定义。
#### Scenario: R11-use-cases 场景（目标）
- **Given** 运行中的后端服务把数值配置声明为 `hot var`，**When** 配置脚本重载，**Then** 配置值保留并按新逻辑重读；战斗函数定义替换为新版本。

### Requirement: R12-reload-concurrency — 换装并发安全 [implemented 于单解释线程模型]（2026-12-08 并发压测实测）

本项 MUST 遵守以下行为与支持边界：

- **边界生效**：只有可重启的 `Vm::run` 根入口语句边界取 watcher 候选；嵌套和命名宿主调用返回原代结果，不在半条表达式中切换。详见 R12b。
- **任务快照隔离**：调度器提交 job 时捕获其 VM 的 `CheckedProject`；原生在飞 job 用旧模块号与旧代码。新入口派发的任务使用新版本；继续在旧工作 VM 内派发的任务共享旧版本，不由时钟决定。
- **原子装载**：待装载程序存于互斥槽；`Vm::load` 同步完成——成功才整体替换 project/globals/functions/structs，失败整体回滚；装载失败只走 `eprint` 诊断，不 panic 终止进程。
- 约束：VM 为单解释线程，没有 OS 线程共享同一 VM。不会跨代迁移可挂起帧或自动重建宿主资源；外部调用程序仍负责在安全时点装载。
#### Scenario: R12-reload-concurrency 场景
- **Given** N 个 job 持续调用插件业务函数，**When** 换装 v1 → v2 且随后覆盖一个不兼容包，**Then** 在飞旧 job 完成旧快照、新 job 跑 v2，无 panic/无失败 job，不兼容包被拒绝后 v2 继续服务。证据：`tests/hotswap-concurrent.ps1`、`crates/wang-core/tests/hotswap.rs`。

### Requirement: R12b-hot-publication-boundary — Restartable entry and committed worker admission

A VM MUST consume asynchronous reloads only at a restartable `Vm::run` entry statement with no nested call active. A named host call MUST finish with its originally installed program and leave watcher work pending. A preserving load MUST reject uncommitted worker admission before creating scheduler jobs or task handles.

#### Scenario: An in-flight host request and worker straddle a successful reload
- **WHEN** the watcher publishes while a nested root request is active and a worker holds the old checked project
- **THEN** the nested request finishes in the old module, the restartable entry can publish the compatible candidate afterward, and the old worker retains the original checked module mapping
- **AND** a job started by the new entry captures the new program

#### Scenario: A named host call gets a watcher publication
- **WHEN** a host is executing a named function and the watcher offers a compatible program
- **THEN** the host receives the old call's result, not reload control flow, and the candidate remains pending for a restartable entry

#### Scenario: A provisional initializer launches a worker
- **WHEN** an initializer attempts to submit any Wang task or detached statement during a preserving replacement
- **THEN** the load MUST return `E_HOT_RELOAD_UNCOMMITTED_TASK` before admission and leave the old project and live state installed
- **AND** a later successful committed entry can start work normally

The guard does not roll back arbitrary synchronous external side effects or switch resumable frames between programs.

### Requirement: R12c-committed-host-call — Committed host callback admission

The VM MUST reject attempts to dispatch a checked host-bound `extern fn` via `Host::call_extern` while executing a provisional preserving replacement. It MUST return `E_HOT_RELOAD_UNCOMMITTED_HOST_CALL` before invoking the host, without publishing candidate state. This requirement does not apply to DLL dispatch or other external operations and does not imply general I/O rollback.

#### Scenario: A preserving initializer attempts a registered host callback
- **WHEN** a provisional preserving initializer reaches a registered `extern fn`, including through nested checked module calls
- **THEN** the load rejects before executing the callback, and the installed project, globals and reload count remain unchanged

#### Scenario: A replacement declares a callback but does not invoke it until after installation
- **WHEN** a compatible replacement merely declares a callback, has an untaken callback branch, or preserves a hot global without evaluating its new initializer
- **THEN** those non-executed calls do not block installation
- **AND** a callback in an explicit committed entry is still invoked normally

#### Scenario: A cold load runs a host callback in a global initializer
- **WHEN** the host explicitly cold loads or first loads a program with no previous installation
- **THEN** ordinary host callback dispatch remains available

### Requirement: R12d-committed-file-effects — Gate file and process builtins during hot initialization

During preserving hot initialization of an installed VM, dispatching `Sys.Fs*`, `Sys.Os*`, `Sys.Exec`, `Io.ReadBytes`, `Io.WriteBytes` or `Fs.*` except `ReadToString`, `Exists`, `ListDir`, `Cwd` and `Canonicalize` MUST fail with `E_HOT_RELOAD_UNCOMMITTED_IO`. The VM MUST check resolved builtins after argument evaluation but before dispatch or lazy registry setup. Imports and existing permissions are unchanged. This is not general I/O rollback.

#### Scenario: A package wrapper reaches the gate
- **WHEN** a staged initializer calls a standard package via an alias and reaches a guarded builtin
- **THEN** its runtime diagnostic MUST identify the canonical builtin and its checked source span
- **AND** the installation MUST fail without exposing the operation or replacing the installed program, live hot state, module policy or reload count

#### Scenario: The first error belongs to an argument
- **WHEN** an argument fails before a guarded builtin is reached
- **THEN** the original argument failure MUST take precedence over this admission rule

#### Scenario: Rejected replacement followed by a valid replacement
- **WHEN** a compatible program reads an ordinary file through `Fs.ReadToString`, skips an untaken write branch and retains a hot global without rerunning its initializer
- **THEN** it MUST be able to commit and use its permitted writes afterwards
- **AND** cold loading, including a preserving first installation with no old program, MUST retain normal builtin behavior

#### Scenario: An embedded host installs a candidate that would inspect shared file state
- **WHEN** a previously loaded engine receives a checked archive whose initializer calls even a read-like `Sys.Fs` operation
- **THEN** hot loading MUST reject it before entering the shared file registry and keep the old code callable
- **AND** a compatible archive that makes this call only after commitment MUST remain usable

### Requirement: R13-service-drill — 常驻服务动态切业务插件实测 [implemented 于解释器 VM + AOT 宿主路径]（2026-12-08 端到端实测）

- 长跑服务进程的业务体位于插件；压测客户端持续发请求，中途换装 v1 → v2，再覆盖不兼容 bad 包。验收 MUST 满足：
  - 切换期间最终失败请求数为 0（客户端对瞬时边界可做一次幂等重试）；
  - 换装后业务返回值/标签变为新版本；hot var 计数延续而非重置；
  - 进程 PID 不变；不兼容包被拒绝后旧版本继续应答，bad 包不产生任何响应。
- 证据脚本：`tests/hotswap-server.ps1`（TCP 回环服务，3 并发 runspace 客户端；统计 total/ok/fail/v1/v2/bad/other）；fixture `examples/hotpatch/SrvV1.wang` / `SrvV2.wang` / `SrvBad.wang`。
- 约束：服务端为顺序 accept 循环；监听句柄用 `hot var listener: int` 保留，避免换装重启 `main` 后重绑同一端口；连接句柄本身不迁移。

#### Scenario: 在服务中换装不兼容插件

- **WHEN** 在服务中换装不兼容插件
- **THEN** 旧业务继续服务。

### Requirement: R14-plugin-capability-gating — WBC 能力元数据与装载前校验 [partial]

旧源码归档 header 的 `required` / `policy` 字段与 `LibPackage::check_capabilities` 已随 `WANGLIB\x01` 格式物理删除。当前 `WANGWBC1` 容器以可选 section 9 `capabilities` 承载 `Lib2Image.required_capabilities`：`hybrid::build::build_lib2_inner` 从 `project.required_capabilities() ∪ referenced_capabilities()` 收集（含模块根与 `Ffi` / `NativePointer`），排序去重写出；`encode` / `decode` 校验名称非空、唯一且数量 ≤ 4096，非法载荷以 `Lib2Error::InvalidCapabilities` 拒绝。可选 section 10 `policy` 承载 `Lib2Image.policy: Option<ModulePolicy>` JSON 快照：`build_lib2_inner` 在 `build.allowed_modules` 为 `Some` 时写出排序 allow 与排序裁剪 deny（显式空 profile 通过 `profiles.default` 保留），非法 JSON 以 `Lib2Error::InvalidPolicy` 拒绝。

已落地准入：`Vm::load_hybrid_module` / `reload_hybrid_module` / watch 热更用 `check_wbc_capabilities` 同时校验宿主 `allowed_modules`（设置时）与归档内 profile 策略（非默认快照按 `effective_allow(None)`），越界以 `E_MODULE_DENIED`（无 profile 名时文案 `exceeds the archive profile policy`，有 section 11 所选 profile 名时文案 `module <X> not allowed by profile <Y>`）在装载前拒绝；`wang-embed::WangEngine::install_archive` 解码 `Lib2Image` 后以 `admit_wbc_capabilities` 按 `allow_ffi` / `allow_native_pointer`、非空 `host.allowed_modules` 与归档内 profile 策略校验，拒绝返回 `Compile` 3 且保留旧镜像。目标契约（已落地）：pack sidecar 记录策略快照、`module_profile` 与 `static_paths`；宿主 manifest 策略通过 `HostPolicy` / `wang_host_run_with_policy` / `wang_host_session_create_with_policy` 预安装检查；按 profile 名诊断 `module <X> not allowed by profile <Y>` 通过 section 11/宿主 profile 落地；拒绝时旧代继续服务，并复用 R5/R7 的拒绝/回滚路径。

- 依据（现状）：`hybrid/container.rs`（section 9 `SECTION_CAPABILITIES` / section 10 `SECTION_POLICY` / section 11 `SECTION_PROFILE` 与 `InvalidCapabilities` / `InvalidPolicy` / `InvalidProfile`）、`hybrid/build.rs`（写出 `required_capabilities`、`policy` 快照与 `selected_profile`）、`interp.rs::check_wbc_capabilities`、`wang-embed/src/engine.rs::admit_wbc_capabilities`；测试 `wbc_memory_lifecycle::vm_hybrid_load_enforces_wbc_capability_policy`、`wbc_memory_lifecycle::wbc_extern_call_lowers_to_call_native_and_dispatches_registered_native`、`wbc_memory_lifecycle::wbc_archive_profile_policy_snapshot_is_enforced_before_load`、`embed_test::wbc_capability_metadata_enforces_host_allow_list_before_install`、`embed_test::wbc_extern_callback_binds_and_dispatches`、`embed_test::wbc_archive_profile_policy_snapshot_is_enforced_by_embed`、`wang-host/tests/wbc_modules.rs`（4 项）与 `container.rs` capability/policy 编解码正反例
- 现状与剩余缺口：容器在 section 11 携带所选 profile 名（归档策略拒绝时给出 `module <X> not allowed by profile <Y>` 诊断），在 section 12 携带静态路径清单（宿主 `allowed_paths` 安装前预检）；`wang-host` 路径式 C ABI 的 `with_modules` 入口与 C 会话 ABI `wang_host_session_create_with_modules` 已提供模块 allow-list 预安装准入，未传名单的默认入口保持不限制；WBC extern 宿主回调在安装时绑定 `EmbedHost` 回调并由 `register_host_fn` 刷新，未绑定调用返回运行时错误；归档策略拒绝诊断已带 section 11 profile 名
- 约束：构建期 `--profile` 检查只能保证被检查工程不引用禁用模块（见 [`../module-gating/spec.md`](../module-gating/spec.md) M7/M10）；归档 section 10 快照按 `effective_allow(None)` 强制，section 11 记录所选 profile 名并用于 `module <X> not allowed by profile <Y>` 诊断；MUST NOT 宣称 `.wanglib` 能按宿主 manifest 的完整 profile 策略复核。

#### Scenario: R14-plugin-capability-gating 场景（部分成立）
- **Given** 归档声明需要 `gpu` capability、宿主 `allowed_modules` 仅允许 `core`（或归档 section 10 策略不允许 `gpu`），**When** 装载或热更，**Then** VM/Embed 在安装前以 `E_MODULE_DENIED` / `Compile` 3 拒绝，旧模块继续服务；归档策略拒绝时按 section 11 所选 profile 名给出 `module <X> not allowed by profile <Y>` 诊断；静态路径清单（section 12）与宿主 `HostPolicy` 已落地。

### Requirement: Restartable VM publication validates the application entry before installation

The VM MUST resolve a checked application entry in its entry module and require zero arguments or one `[string]` argument before installing a pending generation on a restartable `main` frame. Direct library installation for named hosted calls MUST NOT require an application entry.

#### Scenario: An approved library or an incompatible entry is offered to a running application
- **WHEN** a checked pending project has no entry-module `main`, a different single parameter type, or more than one parameter
- **THEN** the VM rejects it before candidate initialization, policy changes, state migration or a commit notice, resumes the previous statement, and leaves the installed generation and reload count unchanged
- **AND** source publication reports `E_HOT_RELOAD_ENTRY` with the entry problem

#### Scenario: A valid application follows a rejected offer
- **WHEN** a subsequent offer passes the entry and existing installation checks
- **THEN** the same VM restarts with the new entry, receives the host arguments when requested, preserves compatible hot values, and increments the reload count once
- **AND** the slot and VM retain no obsolete project ownership after replacement or rejection and the last active frame exits, absent independent owners

#### Scenario: Named hosted calls do not require a main routine
- **WHEN** an embedder explicitly loads or reloads a library with only named functions
- **THEN** the VM can execute those functions without requiring `main`, while `run` reports a missing entry

### Requirement: Source watch uses the lock observed during validation

A source-watch session MUST baseline each consumed `wang.lock` against the exact bytes validated during that attempt, or the actual not-found observation, before retrying. A prior poll or later disk read MUST NOT replace this evidence. Lock validation failure or a package never reached MUST NOT be treated as a validated absence. Manifest sampling and the authorization boundary of loader failures remain unchanged.

#### Scenario: First build or newly imported package changes its lock before publication
- **WHEN** a root or newly reached dependency lock changes, appears or disappears between a checked build and recording its baseline
- **THEN** the next poll notices the edit, even for an equal-length same-mtime replacement
- **AND** a retry validates the current lock and either rejects it or agrees with a cold build

#### Scenario: Previously observed content is restored before recording a baseline
- **WHEN** the pre-attempt poll sees A, validation consumes B and the lock returns to A before the baseline is captured
- **THEN** the next poll compares A against B and triggers another attempt

#### Scenario: Type checking fails after the loader has validated a dependency
- **WHEN** the loader succeeded but checking failed, and a consumed lock changed before the failed attempt was recorded
- **THEN** the failed baseline retains the loader observation without promoting a checked generation, while an unchanged rejected input does not spin

#### Scenario: A Windows cached package has more than one path spelling
- **WHEN** the package cache spelling differs from the canonical root used for lock validation
- **THEN** the source watch registers the same canonical lock path that was validated, without another dependency resolution

### Requirement: Preserve the identity of compatible hot collection views

When a hot graph contains an array or mutable List, Map or Set and read-only views of that same collection, VM migration MUST retain a single detached backing store for matching source and destination storage kinds and type arguments. ReadOnlyList over an array MUST keep the array backing. The result MUST NOT depend on traversal order or merge distinct source objects. This does not grant mutation through a read-only contract.

#### Scenario: Mutable owner and multiple views survive a safe point
- **WHEN** a new generation mutates a retained collection through its mutable owner
- **THEN** all matching retained read-only views observe that mutation; a separate equal-valued collection and the original generation do not.

#### Scenario: A view occurs before its mutable owner
- **WHEN** a class field stores a read-only collection view before the corresponding mutable field in declaration order
- **THEN** migration preserves their shared storage just as with the reverse declaration order.

#### Scenario: A candidate cannot reuse an incompatible copy or publish a partial mutation
- **WHEN** a retained element fails conversion through the destination view or initialization fails after mutating a staged collection
- **THEN** the installed program, old object identities, contents and reload count remain unchanged; a compatible retry can still commit.

### Requirement: Locate the first rejected hot global in checked order

When retained globals cannot migrate, a VM hot swap MUST identify the first incompatible retained global in the candidate's checked initialization order. The existing capability, entry and marked-schema checks MUST retain precedence. The migration diagnostic MUST carry `E_HOT_SCHEMA_INCOMPATIBLE`, the candidate's source file and that global's declaration span. The safe-point rejection summary for this code SHALL append the available path, line and column, not a copy of the source line.

#### Scenario: Several modules declare incompatible globals with the same name
- **WHEN** a candidate's dependencies and their importer each have multiple incompatible retained globals
- **THEN** the first conflict follows the checked dependency and declaration order, not a hash traversal or lexical sort, and the diagnostic points into the candidate module rather than the old project.

#### Scenario: The host receives the rejection and retries
- **WHEN** a checked candidate is rejected through the embedding API
- **THEN** the existing callback receives the offending path and location through the usual diagnostic channels, no initializer runs, the old program and hot state keep serving, and a subsequent compatible update can commit.

#### Scenario: A schema declaration is already incompatible
- **WHEN** marked-schema preflight fails and retained values would also be incompatible
- **THEN** preflight remains the first error; no value migration or candidate initialization is attempted.

### Requirement: Match checked archive packages across synthetic folder moves

During a preserving VM swap, a synthetic path MUST NOT suffice to match moved package state. Require a unique one-to-one checked entry binding, identical relative entry and file paths, identical internal file edges and identical source bytes in both checked trees. Apply one correspondence to hot globals, marked schemas and migrated class and enum owners. This does not establish repository provenance or a persistent package ID.

#### Scenario: Independent packages trade writer-assigned folders

- **WHEN** two independent entry imports change order or local aliases and their unchanged trees trade archive folders
- **THEN** each same-named retained global, class and enum follows its original package import key and relative file, not the local alias, module number or prior occupant of the path

#### Scenario: A genuine local file occupies a former package folder

- **WHEN** a newly imported local file displaces a directly bound package to another free folder
- **THEN** the new file receives its own initial value, the proven moved package retains its own state, and subsequent in-place edits with unchanged bindings still use normal hot compatibility checks

#### Scenario: Checked ownership is not sufficient

- **WHEN** a moved tree changes a file, gains two root owners, suffers an alias collision or depends on a relocated indirect importer whose apparent path did not change
- **THEN** affected hot state without a proven match MUST cause `E_HOT_SCHEMA_INCOMPATIBLE` before candidate initialization; the previous generation, hot values and reload count stay intact
- **AND** a subsequent compatible swap can commit without restarting the VM

### Requirement: Direct ordinary enum payloads of retained VM handles

The VM MUST compare direct ordinary enum handle payloads by paired module, enum name and complete member-to-code mapping, not graph-local key equality. It MUST preserve the handle kind and never promote weak observers for this check.

#### Scenario: One checked owner receives a different module number

- **WHEN** an otherwise compatible hot reload retains an Rc, Arc or Weak directly carrying an ordinary enum and the old and new declarations have the same paired owner, name and complete codebook
- **THEN** module numbering and declaration order alone do not prevent reuse of the same backing allocation or observer, including an expired weak observer
- **AND** the retained initializer remains skipped

#### Scenario: Equal graph-local keys do not establish identity

- **WHEN** the paired owner or enum name differs, a member is added, removed or renamed, or any code changes, even for an unobserved member
- **THEN** the checked handle comparison fails, preserving the existing E_HOT_SCHEMA_INCOMPATIBLE path before candidate initialization
- **AND** neither the old value nor the liveness of an observer can override the mismatch

This rule does not remap classes, payload-bearing enums or nominal arguments nested inside another payload.

### Requirement: Stable physical identity for direct VM class handles

Retaining a direct Rc or Weak class payload MUST require the original runtime key, paired owner and a proven unmodified readonly scalar layout. The VM MUST NOT rekey the object, split its aliases or promote a weak observer.

#### Scenario: Unrelated imports move

- **WHEN** the class keeps its key and paired owner and both declarations are concrete nongeneric classes with the same field names, physical order, checked types and identity field mappings
- **AND** every field is readonly bool, signed or unsigned integer, or string, with matching actual names, tags and integer ranges on the sole inner object
- **THEN** multiple retained clones of the same outer Rc share their original allocation and original object, without applying defaults or rerunning their initializers

#### Scenario: Live and expired observers

- **WHEN** a retained weak observer has the same checked class proof
- **THEN** an expired observer stays expired, and a live observer requires the same control block as a directly retained, type-matched hot Rc global
- **AND** the order of those candidate declarations does not affect the decision

#### Scenario: A class cannot be carried by cloning a handle

- **WHEN** a different module reuses a key, the key moves, the declared or physical layout is unproved, an inner object has another independent strong alias, or a live observer lacks its matching retained root
- **THEN** preserving that handle MUST fail with `E_HOT_SCHEMA_INCOMPATIBLE` before candidate initialization and direct the caller to load cold
- **AND** ordinary bare-object migration, nonclass handle rules and cold loading remain independent

### Requirement: Fallible retained snapshot reads

A preserving VM load MUST refuse an unavailable mutable-state snapshot read with `E_HOT_SCHEMA_INCOMPATIBLE` and its state path during preparation. Failure MUST NOT publish the candidate or count as a reload.

#### Scenario: Snapshot of retained storage
- **WHEN** an exclusive borrow prevents reading a retained ordinary class, bytes, JSON, array, list, set, queue or map needed by migration
- **THEN** the first such conflict in migration order rejects before candidate initialization, retaining the installed program and values
- **AND** the host may release the borrow and offer the candidate again

#### Scenario: A diagnostic needs the name of an unavailable object
- **WHEN** a mismatched or erased slot needs a diagnostic and its ordinary class name cannot be read
- **THEN** the VM uses a non-borrowing class label without losing the original refusal or state path

#### Scenario: Compatible storage has shared readers
- **WHEN** a host holds only shared reads of otherwise compatible snapshot storage
- **THEN** preserving migration may commit, old readers observe old contents and retained matching aliases share the new copy

### Requirement: Publication between empty while conditions

The restartable VM entry MUST check for a pending replacement before reevaluating a checked empty-body while condition, after cancellation has been checked. It MUST NOT interrupt the previous condition.

#### Scenario: A finite request completes and the loop repeats
- **WHEN** a checked root while condition completes with true, its body has no executable statements, and the next condition would be evaluated
- **THEN** after the cancellation check the VM attempts the same publication as at an ordinary root statement boundary
- **AND** a compatible replacement restarts the entry with the completed request's hot state; rejection leaves the old loop ready for the next request

#### Scenario: No additional statement boundary is due
- **WHEN** the while statement is first entered, its condition returns false, or its body is nonempty
- **THEN** the VM retains its existing publication points without an extra attempt

#### Scenario: The loop is not in the restartable root
- **WHEN** a named host call, nested request or initializer iterates an empty while body
- **THEN** this loop MUST NOT consume a queued replacement

### Requirement: Checked in-memory hot service generations

An opt-in VM service session MUST install only its own fresh, compatible, checked source generation at an idle boundary.

#### Scenario: Intake is closed over caller-trusted input
- **WHEN** a host supplies one UTF-8 manifest and 1–1024 named UTF-8 source files
- **THEN** their combined byte count including names is at most 16 MiB and each canonical relative slash-separated .wang name is at most 1024 bytes
- **AND** checks reject missing, duplicate, unreachable or escaping files, ambiguous aliases, package imports, dependencies, hooks, profiles and external bindings without fetching or resolving any outside source

#### Scenario: A stable service changes implementation
- **WHEN** a replacement preserves the package namespace, version, entry and all installed service IDs and exact scalar signatures
- **THEN** dispatch follows the checked declaration of each local wsym1 ID on the new graph even if names or module numbers changed
- **AND** prepared candidates neither initialize nor call anything, and the current service may process more calls until commit
- **AND** only scalar globals with no initializer or direct non-interpolated literals are eligible, and successful commit preserves the latest value of each prior hot slot

#### Scenario: An offer cannot replace this generation
- **WHEN** a single-use proposal is foreign or stale, the policy would widen, a service or hot slot would lose its matching contract, or VM installation fails
- **THEN** there is no successful commit receipt, and the current code, policy, generation and state stay installed
- **AND** matching revision digests or sequence numbers never authorize publication

#### Scenario: Retirement does not keep a session alive
- **WHEN** an installed call returns and replacement commits, or the owner drops its session
- **THEN** a pending proposal retains neither the previous checked program nor the host
- **AND** a proposal for the previous generation can no longer commit

### Requirement: Owner-trusted scalar preview worker

The opt-in Wang stdio worker MUST exchange versioned bounded frames and publish only a compatible generation from its own checked pending proposal.

#### Scenario: A local owner opens a preview

- **WHEN** a local owner starts a plain Wang executable with hot-session --trusted-stdio and supplies one bounded frame containing the manifest and virtual source files
- **THEN** the worker checks exactly those bytes with no package acquisition, external binding, or capability
- **AND** it admits only checked bool/int64 scalar declarations and simple operations, ordinary exact direct calls, and void results; all callable bodies, including uncalled functions and untaken branches, must pass
- **AND** the worker does not expose ambient host input, output, arguments or environment to the program

#### Scenario: Prepare leaves the active worker untouched

- **WHEN** the owner prepares a compatible replacement and performs another call before commit
- **THEN** the worker reports only one local proposal ticket and the call still uses the installed generation
- **AND** a matching commit consumes that proposal and reports the new generation and stable service IDs only after successful installation
- **AND** a rejected or discarded proposal does not change the installed code or state, and a consumed or wrong ticket does not authorize publication

#### Scenario: Protocol input is exact and bounded

- **WHEN** a request has a wrong version, excess records, an incomplete or oversized frame, or an invalid JSON shape
- **THEN** the worker emits one machine-readable refusal and exits without dispatching that frame or a following one
- **AND** a correctly framed operation with a wrong scalar channel or incompatible candidate stays recoverable and cannot report a previous value as success
- **AND** quit or clean EOF drops the worker and any pending proposal without background processes

### Requirement: Terminal native VM worker ownership

A native VM owner MUST allow its accepted worker graph to complete before closing its queue and joining the OS workers it created.

#### Scenario: Descendants are admitted until the owner is quiescent

- **WHEN** an idle owning VM is consumed at its terminal boundary with accepted ordinary work still live
- **THEN** existing work can launch and join legal descendants and deliver their terminal outcomes before the queue disconnects
- **AND** the existing timer idle barrier is preserved and actual OS worker handles, including grown workers, are joined after releasing the pool lock
- **AND** the terminal receipt distinguishes joined workers and joined panics from an idle VM that did not create a worker pool

#### Scenario: Attached execution has no close authority

- **WHEN** an attached VM or a worker shares the original scheduler
- **THEN** it MUST NOT close the owner's queue, wait on itself, or report successful owner retirement
- **AND** dropping a VM without opting into terminal completion does not implicitly join worker threads

These guarantees concern only this VM's worker pool and its existing owned
idle services. They do not attest external server, DLL/FFI, callback or
caller-thread TLS quiescence, change reload publication, or authorize module unload.

### Requirement: Owned Rust native-plugin archive completion

An explicitly opted-in Rust native-plugin runner MUST report only its own completed watcher and Wang worker boundaries.

#### Scenario: Scoped initial installation fails

- **WHEN** the explicitly owned archive runner cold-installs a checked native-plugin archive
- **THEN** direct or indirect Wang worker admission during its initialization is refused before creating its job or timer, with a diagnostic to move the operation to main
- **AND** the original cold-load failure remains primary and no watcher has been started by that load
- **AND** legacy C archive entries and unrelated VM cold initialization are not switched to this role

#### Scenario: The owned archive runner returns

- **WHEN** a valid once run finishes, or a watched run has finished and its owner has stopped and joined that watcher
- **THEN** the idle VM is consumed and its own accepted workers are joined before reporting its completion
- **AND** watcher startup or terminal errors do not mask an already reported primary failure
- **AND** this result does not authorize releasing a containing DLL or attest external services or caller-thread state

### Requirement: Pinned Rust request generations

An opt-in Rust service MUST pin each admitted stable-symbol request to one checked generation until the request is consumed or dropped.

#### Scenario: Publish while a checked call is in flight

- **WHEN** a valid replacement is committed while an old owned request is executing
- **THEN** future requests resolve the same stable symbol in the newly published checked graph, without replacing the old request's executing VM
- **AND** each request uses its own caller-thread VM and returns a copied scalar result with the generation that produced it
- **AND** a weak retirement receipt can observe release of the old checked graph without prolonging it

#### Scenario: Reject an incompatible or uncertified offer

- **WHEN** checked source changes a prior service signature or package identity, widens capabilities, or an offer belongs to another publisher or older generation
- **THEN** the attempted operation does not publish or revoke existing requests

#### Scenario: Restrict the stateless request role

- **WHEN** the host opts into the in-memory stateless request service
- **THEN** checked input cannot declare globals, launch Wang workers, call externs, or reach any builtin other than the exact zero-argument int64 Time.NowMs
- **AND** that operation uses only the request's explicit virtual clock when allowed by both the manifest and the checked role
- **AND** the serial session, trusted stdio and native archive/C ABI behavior are unchanged

This receipt concerns the checked graph only. It does not authorize DLL
unload or imply cross-request writable state, native execution,
arbitrary caller quiescence or preemption.

### Requirement: Staged Rust request configuration

The opt-in configured Rust host MUST publish checked code and a validated read-only configuration together for future admissions.

#### Scenario: In-flight request retains the selected pair

- **WHEN** the owning host commits a compatible code and configuration pair while a prior request is active
- **THEN** that request keeps its original checked graph and copied configuration scalars
- **AND** a later request uses both new inputs, with no inherited live VM or record object

#### Scenario: Fixed typed binding and refusal

- **WHEN** a candidate is prepared for the already bound stable symbol
- **THEN** the host MUST independently validate the code, exact WNGR1 record and complete checked configuration schema, and bind only bool or int64 values via the fixed numeric IDs and parameter slots
- **AND** malformed data, incompatible declarations, a changed binding contract or a stale source proposal cannot publish
- **AND** field renaming or reordering does not rebind a numeric ID or infer a memory layout

This role neither migrates data nor fills missing fields, exposes the
record class to Wang request code, or changes the stateless, archive or
C host paths. No request can write back to its configuration.

### Requirement: Retain an already installed watched archive

The CLI archive watcher MUST preserve a running generation when the next consumed offer has exactly its installed archive bytes.

#### Scenario: Restore the live image after rejecting a replacement

- **WHEN** a different archive is refused and the CLI later observes the exact previously installed bytes
- **THEN** the VM consumes the offer at its normal safe point without reevaluating globals, restarting the entry, incrementing its reload count, or emitting an installation notice
- **AND** a distinct compatible archive can still install later

#### Scenario: Same live image supersedes queued work

- **WHEN** an observation of the live bytes replaces a pending unconsumed candidate
- **THEN** the slot honors that latest offer, and the VM checks it against the image actually installed at consumption
- **AND** if a different image was already committed, the old bytes follow normal replacement checks instead of a no-op

The installed digest is separate from the observer baseline. Initial
load or replacement records it only on successful installation; a
successful non-observed installation clears it. This is not authenticity,
ABI or native plugin unloading metadata.

### Requirement: Supersede an obsolete queued archive offer

After refusing a complete changed archive, the CLI watcher MUST remove any different unconsumed archive offer before reporting the refusal.

#### Scenario: A newer complete archive is refused

- **WHEN** the watcher's normal read produces different bytes, the supported archive envelope parses in full, and its existing ABI, deployment, link, source or capability validation refuses it
- **THEN** a different archive offer still in the mailbox is removed before the refusal diagnostic
- **AND** the active generation and its hot values remain installed, a VM-owned offer is not revoked, and a later compatible archive can still commit

#### Scenario: Missing or incomplete evidence

- **WHEN** the archive is unavailable, the read fails, the bytes are unchanged, or the existing envelope parser cannot establish a complete supported image
- **THEN** the observation cannot withdraw the pending archive offer
- **AND** existing diagnostics and duplicate suppression are unchanged

This rule applies to the CLI interpreter's archive watcher. It does not change source watchers, native-plugin adapters, archive admission, the wire format or installed-image identity.
