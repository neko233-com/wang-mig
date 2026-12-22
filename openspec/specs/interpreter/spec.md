# interpreter — VM 执行、值语义、错误模型与 Host 抽象

## Purpose

> 范围：`Vm` API、运行时值表示、作用域与 `self` 注入、运行期错误与调用栈、Host 注入点、退出码契约。
> 不含：类型检查（见 [`../type-system-generics/spec.md`](../type-system-generics/spec.md)）、热更保留策略（见 [`../hot-reload-modules/spec.md`](../hot-reload-modules/spec.md)）、AOT 对齐（见 [`../parity/spec.md`](../parity/spec.md)）。
> 实现：`crates/wang-core/src/interp.rs`、`value.rs`、`host.rs`。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-vm-api | `Vm` 构造、装载与执行入口 | [implemented] |
| R2-value-repr | 运行时值全量表示 | [implemented] |
| R3-scopes-self | 作用域链与 `self` 注入 | [implemented] |
| R4-error-model | `RuntimeError` 与调用栈 note | [implemented] |
| R5-host-abstraction | Host 抽象：StdHost / BufferHost | [implemented] |
| R6-exit-code | `main` 退出码契约 | [implemented] |
| R7-panic | `panic` / `assert` 失败行为 | [implemented] |
| R8-coroutine-args | `go` 基础并发与参数可拷贝限制 | [implemented]（基础，截至 2026-12-06 21:25） |
| R9-semantic-parity | 与 AOT 产物的语义一致 | [implemented]（有验收方式，截至 2026-12-06 构建实测） |

---

## Requirements

### Requirement: R1-vm-api — `Vm` 构造、装载与执行入口 [implemented]

库代码 MUST 能通过 `Vm::new(host)` 构造虚拟机，`vm.load(project, preserve_hot)` 装载已检查工程，`vm.run()` 执行入口 `main` 并返回 `i32` 退出码；`vm.run_function(module, name, args)` 可按模块与名字直接调用函数；`vm.reload_count` 记录进程内重装次数。

#### Scenario: R1-vm-api 场景
- **Given** 编译后的 `hello.wang` 工程，**When** `Vm::new(StdHost::with_args(args))` → `load(program, false)` → `run()`，**Then** 退出码 `0`，stdout 含 `hello wang, total = 10`。
- **Given** 空 VM 未 `load`，**When** 调用 `run()`，**Then** 返回 `no program loaded` 诊断。

**R1-vm-api 约束与验证依据**

- 依据：`crates/wang-core/src/interp.rs`（`Vm::new`、`Vm::load`、`Vm::run`、`Vm::run_function`、`reload_count: u64`）
- 约束：未装载程序时 `run` / `run_function` 返回诊断 `no program loaded`；`load` 初始化全局失败时回滚到旧工程状态并返回 `Vec<Diagnostic>`；`preserve_hot` 语义见 [`../hot-reload-modules/spec.md`](../hot-reload-modules/spec.md) R2/R4。

### Requirement: R2-value-repr — 运行时值全量表示 [implemented]

运行时值 MUST 为 `Value` 枚举，包含 `Record([u32; 4])`、`Int32x4`、`Void`、`Bool(bool)`、`Int(i64)`、`UInt(u64)`、`Float(f64)`、`Str(Rc<str>)`、`Json(Rc<RefCell<serde_json::Value>>)`、`Array`、`List`、`Map`、`Set`、`Queue`、`Obj(Rc<RefCell<Obj>>)`；容器内部为 `Rc<RefCell<..>>` 共享可变结构。`struct` 使用不可变 `Record`，按声明顺序保存字段位型；内部未用槽不计入数据布局。

#### Scenario: R2-value-repr 场景
- **Given** `let xs = [1, 2, 3];`，**When** 求值并 `Reflect.TypeOf(xs)`，**Then** 返回 `array`；`display()` 渲染为 `[1, 2, 3]`。
- **Given** `let doc = Json.Parse(r#"{"a":1}"#);`，**When** 求值，**Then** 持有 `Value::Json`，`type_name()` 为 `json`。

**R2-value-repr 约束与验证依据**

- 依据：`crates/wang-core/src/value.rs`（`Value`、`Obj { key, name, fields }`、`type_name`、`display`）
- 约束：`Value::Int` 运行期恒为 `i64` 位宽，位宽语义由检查期回绕保证（见 [`../type-system-generics/spec.md`](../type-system-generics/spec.md) R4）；`Map` 内部为 `Vec<(Value, Value)>` 保留插入序；`Queue` 内部为 `VecDeque`；类实例 `Obj` 以 `key` 关联类型定义。
- 约束：相等比较 `values_equal` 为结构化比较，深度上限 32，遇环返回 `false`；当前为引用计数，无循环回收（见 gc-memory capability）。 值结构当前只允许逐字段比较，不支持整体相等比较。

### Requirement: R3-scopes-self — 作用域链与 `self` 注入 [implemented]

函数/方法调用 MUST 建立作用域栈：方法调用时在栈底作用域注入 `self` 指向接收者；参数按声明顺序绑定到栈底作用域，缺参补 `Void`；块语句 MUST 推入独立作用域、退出时弹出。

- 依据：`crates/wang-core/src/interp.rs`（`call_method`：`scopes[0].insert("self", receiver)`，参数按索引绑定；`exec_block` 推/弹 scope）
- 约束：变量查找沿作用域链从内到外；未绑定名字报 `unknown variable \`<name>\``；赋值先沿链查找已有绑定，找不到报赋值诊断；方法 MUST NOT 声明显式 `self` 参数（见 language-core R7）。

#### Scenario: R3-scopes-self 场景
- **Given** `class A { n: int; fn get() -> int { return self.n; } }` 与 `new A { n: 7 }`，**When** 调用 `a.get()`，**Then** `self` 指向该对象并返回 `7`。
- **Given** 块内 `let k = 3;`，**When** 块外引用 `k`，**Then** 报 `unknown variable \`k\``。

### Requirement: R4-error-model — `RuntimeError` 与调用栈 note [implemented]

运行期错误 MUST 封装为 `RuntimeError { message, module, span, trace: Vec<TraceFrame> }`；诊断渲染 MUST 输出 `error: runtime error: <message>`，并为每个栈帧追加 `note: in \`<fn>\` at <path>:<line>:<col>`。

- 依据：`crates/wang-core/src/interp.rs`（`RuntimeError::new`、`diagnostic`、`TraceFrame`）、`source.rs`（诊断渲染）
- 约束：除零、未知函数/方法/全局/变量、下标越界、类型不匹配、`break`/`continue` 逃出函数体等均经 `RuntimeError` 抛出；栈帧在调用链上逐帧登记。

#### Scenario: R4-error-model 场景
- **Given** `main` 中调用 `Panic("boom")`，**When** 运行，**Then** stderr 含 `error: runtime error: boom` 与 `note: in \`main\` at` 位置行。
- **Given** 下标越界 `xs[99]`，**When** 运行，**Then** 诊断含越界 `RuntimeError` 而非 Rust panic 直接崩溃。

### Requirement: R5-host-abstraction — Host 抽象：StdHost / BufferHost [implemented]

VM MUST 只经 `Host` trait 接触外部世界：`print`、`eprint`、`now_ms`、`sleep_ms`、`read_line`、`args`、`env`、`call_extern`；`StdHost` 对接进程 stdout/stderr/stdin/环境变量；`BufferHost` 捕获输出到内存字符串，供测试与嵌入式场景使用。

#### Scenario: R5-host-abstraction 场景
- **Given** `BufferHost::new()` 装载 `Io.Println("hi")` 的程序，**When** `run()` 后 `take_out()`，**Then** 捕获字符串为 `hi\n`（`println` 换行），`err` 为空。
- **Given** `extern fn native_add(a: int, b: int) -> int` 未被 Host 绑定，**When** 调用，**Then** 报 `extern function \`native_add\` is not bound by the host`。

**R5-host-abstraction 约束与验证依据**

- 依据：`crates/wang-core/src/host.rs`（`Host` trait、`StdHost`、`BufferHost { out, err, args, env_vars, now_ms }`、`take_out/take_err`）
- 约束：`Host` 默认实现：`sleep_ms` 走线程睡眠，`read_line` 走 stdin，`args` 走进程参数，`env` 走环境变量，`call_extern` 拒绝未绑定的 extern 函数并报 `extern function \`<name>\` is not bound by the host`。
- 约束（BufferHost 限制）：`sleep_ms` 为空操作；`read_line` 恒返回 `None`；环境变量只取注入的 `env_vars`；`now_ms` 取固定字段值；fs/net 能力不在 Host trait 上，由内置函数按目标架构排除（见 [`../wasm-target/spec.md`](../wasm-target/spec.md) R5）。

### Requirement: R6-exit-code — `main` 退出码契约 [implemented]

`Vm::run()` MUST 以 `main` 返回值作为进程退出码：返回 `Int` / `UInt` 按位转 `i32`；返回其它类型退出码为 `0`；`main` 签名非法或缺失时返回诊断，CLI 以退出码 1 结束。

- 依据：`crates/wang-core/src/interp.rs`（`run`：参数个数校验、`Value::Int/UInt` 转码、其它 → `Ok(0)`）、`crates/wang-cli/src/main.rs`（`cmd_run`：非 0 码 `exit(code)`，错误 `exit(1)`）
- 约束：`main` 必须零参或一个 `[string]` 参数（见 language-core R13）；退出码负数由 `Int` 转 `i32` 表达；运行期错误不返回退出码，而是诊断 + CLI 退出码 1。

#### Scenario: R6-exit-code 场景
- **Given** `fn main() -> int { return 3; }`，**When** `wang run x.wang`，**Then** 进程退出码为 `3`。
- **Given** `fn main() { Io.Println("ok") }`，**When** 运行成功结束，**Then** 退出码 `0`。

### Requirement: R7-panic — `panic` / `assert` 失败行为 [implemented]

`Panic(msg)` MUST 立即抛出携带消息的 `RuntimeError`；`Assert(cond)` 条件为假时 MUST 抛出 `assertion failed`；`AssertEq(a, b)` 不等时 MUST 抛出结构化相等比较失败。

- 依据：`crates/wang-core/src/builtins.rs`（`panic`、`assert`、`assert_eq`）
- 约束：panic 消息按字符串参数渲染；断言失败同样走 R4 的诊断与调用栈渲染；VM 内捕获不到 panic 时由 CLI 打印诊断并退出 1。

#### Scenario: R7-panic 场景
- **Given** `fn main() { Panic("boom") }`，**When** 运行，**Then** stderr 含 `runtime error: boom`，退出码非 0。
- **Given** `Assert(1 == 2)`，**When** 运行，**Then** 诊断含 `assertion failed`。

### Requirement: R8-coroutine-args — `wang func` 基础并发与参数可拷贝限制 [implemented]（基础，M:N 任务池，无取消；截至 2026-12-07 构建实测）

`wang func f(args)` 语句已可解析并执行：派生任务提交到可增长 M:N 工作池，在独立 `Vm` 实例上运行，主流程在 `run` 结束时汇合全部任务；`Task.Join` 阻塞时按需扩容。无结构化生命周期、无任务返回值回收。派生参数 MUST 先经 `SendValue` 转为可拷贝标量或数组。

#### Scenario: R8-coroutine-args 场景
- **Given** `examples\Coroutine.wang`（两个 `wang func worker(...)`），**When** 执行 `wang run examples\Coroutine.wang`，**Then** 依次输出 `main start`、`main spawned 2 coroutines`、两个 worker 交替 tick 与 `done`、`main end`，退出码 `0`；`wang func work(x)` 传 `Map`（源码推断，未逐条验证）时报错指明参数必须是可拷贝标量或数组。

**R8-coroutine-args 约束与验证依据**

- 依据：`crates/wang-core/src/interp.rs`（`spawn_coroutine`、`join_coroutines`、`SendValue::from_value`）、`scheduler.rs`；探测命令 `target\debug\wang.exe run examples\Coroutine.wang`
- 约束：跨任务传值经 `SendValue` 拷贝，仅覆盖 Void/Bool/Int/UInt/Float/Str/Array/List 嵌套；Map/Set/Queue/Obj/Json 不可跨任务传递（此限制基于源码核对，未逐条实机验证）。wasm32 下 `wang func` 使用单线程 FIFO 协作队列，不再是“不可用”；线程内为独立 Vm，不共享主流程全局可变状态。

### Requirement: R9-semantic-parity — 与 AOT 产物的语义一致 [implemented]（有验收方式，截至 2026-12-06 构建实测）

同一 `.wang` 在解释器与严格原生产物下的确定性 stdout MUST 逐字节一致，退出码 MUST 一致。类型回绕、字符串插值、容器顺序和动态值行为以解释器为准。不支持的特性明确拒绝，见[差分验收](../parity/spec.md)。

#### Scenario: R9-semantic-parity 场景
- **Given** `examples\Hello.wang`、`examples\Class.wang`、`examples\Tour.wang`，**When** 分别以解释器与 AOT 产物运行并 diff，**Then** 三次 stdout 逐字节相等、退出码均为 `0`（本机实测 MATCH）；`examples\Coroutine.wang` 两端均可跑通，行序随调度变化。

**R9-semantic-parity 约束与验证依据**

- 依据：`crates/wang-core/src/interp.rs`、`crates/wang-aot/src/lib.rs`。对照 `wang run examples/Tour.wang` 与 `wang build-bin examples/Tour.wang --backend native -o build/aot` 生成的本机可执行文件，不能用 VM 包替代。
- 约束：解释器当前的已知缺口（无循环 GC、协程无结构化生命周期）不得被 AOT 复制，需在对齐清单中单独标注；`go` 协程输出行序受调度影响，不纳入逐字节 diff；时序相关输出（`Time.NowMs`、随机数）排除在对比外。

### Requirement: R10-windows-consumer-embed — Limited BlackEngine Windows player ABI evidence

The repository MUST supply an opt-in Windows x64 probe that reads the requested BlackEngine checkout and uses only the published Embed ABI to run the archive's real base-player entries. It MUST not change the consumer checkout or rely on generated C++ or compiler-private layouts. This evidence does not cover actual BlackEngine packaging, project gameplay, graphics or successful state migration.

#### Scenario: An independent host consumes the real Windows base-player entry
- **WHEN** the current Wang CLI builds the real `src/windows_player.wang` into a `WANGWBC1` WBC archive and an independently compiled Windows host loads it with the matching Embed DLL
- **THEN** the host verifies opaque class calls and lifetime, integer transitions, float presentation time, and a bounded geometry sequence
- **AND** rejection of a damaged archive does not stop the installed code from updating its existing class state

#### Scenario: A real staged Demo3D frame uses the existing ABI

- **WHEN** an opt-in Windows probe stages the pinned Demo3D gameplay template through the consumer's gameplay-only stage
- **THEN** the host checks and copies exactly 68 values, verifies independent instances, deterministic input outcomes and reset, and does not retain VM storage pointers
- **AND** any timing of that copy is reported separately from rendering and full-frame performance

### Requirement: R11-windows-consumer-hidden-wgl — Actual presentation boundary readback

A Windows x64 opt-in consuming probe MUST compile the consumer's unmodified WGL emitter and shaders, supply actual Wang geometry and poses using the existing Embed ABI, and verify rendered pixels before claiming this presentation boundary works. The probe MUST keep the surface hidden and use no renderer fallback, consumer checkout writes, installers or deployment. This does not assert actual player packaging, visible interaction, an authored gameplay scene or other backends.

#### Scenario: Real gameplay controls pixels on a hidden Windows surface

- **WHEN** the Windows base scene and staged Demo3D poses are consumed by the unchanged BlackEngine WGL adapter on a hardware pixel format
- **THEN** the framebuffer contains non-clear pixels, changes with actual program-driven orbit and returns byte-for-byte to baseline after the gameplay reset
- **AND** the HWND is hidden throughout the probe

### Requirement: R12-windows-consumer-cooked-player — Independent cooked-player executable evidence

An opt-in Windows x64 consuming probe MUST package its own gameplay WBC archive (`WANGWBC1`) and actual scene/texture resources into a standalone native host EXE built against the existing Wang Embed ABI. It MUST exercise the unmodified BlackEngine WGL and keyboard emitters on a hidden surface. Only the EXE and matching Wang DLL may be required in the execution directory; the proof does not cover the production installer, updater, visible interaction, save migration or other render backends.

#### Scenario: A hidden cooked player runs on its own embedded resources

- **WHEN** the host starts with only its EXE and DLL and receives right, pick-up and reset messages on its own HWND
- **THEN** the cooked mesh, material and real project poses render to GPU pixels, movement and pick-up change the readback, and reset matches the initial BGRA bytes
- **AND** the bounded acceptance process exits successfully without generating Wang C++ or editing the consumer checkout

### Requirement: R13-windows-consumer-d3d12-readback — Hardware D3D12 for the same cooked player

The optional Windows x64 D3D12 consuming probe MUST use the original BlackEngine HLSL and presentation emitters with the same cooked scene, texture and checked Embed gameplay as the WGL probe. It MUST compile with the installed SDK, remain hidden, and reject unavailable D3D12 rather than falling back to WGL or software. Neither change to the release package nor device-loss recovery is implied.

#### Scenario: The independent cooked player draws through local D3D12 hardware

- **WHEN** the player opens its embedded shaders and cooked resources in an independent hidden process and receives the existing right, pick-up and reset inputs
- **THEN** its D3D12 readback must change with the two input outcomes and reset to its own original BGRA bytes
- **AND** no visible presentation or bytewise agreement between render backends is claimed

### Requirement: R14-windows-consumer-sprite-batch — Real Demo2D sprite-batch acceptance

An opt-in Windows x64 consuming probe MUST stage the consumer's pinned Demo2D template, read real bounded sprite tuples over the existing Embed ABI, and draw them with the unmodified sprite shader and official atlas in a hidden hardware WGL process. It MUST NOT derive a claim from synthetic sprite tuples or edit the consumer checkout. The evidence does not require 2D D3D12, other templates, particle/duo APIs, visible presentation or throughput claims.

#### Scenario: Actual Demo2D input changes the sprite sequence and rendered pixels

- **WHEN** a hidden player built with the real template receives right, left and reset input through the stock keyboard mapping
- **THEN** the host verifies and copies each 8-value tuple, observes signed facing and fractional opacity, and reads back changed WGL pixels
- **AND** resetting restores the original batch and all initial BGRA bytes

### Requirement: R15-windows-consumer-canvas-particles — Real pinned Demo2D Canvas emitter

The optional Windows x64 Canvas test MUST run the consumer's production Wang emitter and use the existing Embed API for real draw rows. It MUST project them into the existing WGL draw packet and use the unchanged stock shaders, renderer and real sprite background. It MUST keep the window hidden and not modify the consumer. This evidence does not claim World particles, other backends, hot resource updates, native ABI changes or installed player compatibility.

#### Scenario: Real emitter outputs an initial burst, overlap and expiration

- **WHEN** the actual staged Demo2D emitter advances its stock default configuration to ticks 8, 32 and 56
- **THEN** live counts and deterministic hashes match the original Windows acceptance reference, and BGRA shows visible localized particles with the configured tint
- **AND** re-creating the emitter reproduces the first batch and readback and clearing the overlay restores the unchanged sprite backdrop

### Requirement: R16-windows-consumer-pinned-snapshot — Portable state for a pinned Demo3D session

The opt-in Windows probe MUST use the existing record/schema and Embed call APIs to move explicitly selected Demo3D state between independent processes, with checked full source identities and a fresh owned session. It MUST distinguish its WNGR record from BES1, preserve binary64 values, and not mutate an incumbent on record or domain rejection. It is not a general gameplay snapshot format or production migration.

#### Scenario: A real game continues across independent Windows processes

- **WHEN** the pinned game advances, exports its typed snapshot and another Windows process restores a new session
- **THEN** its subsequent real frames match the writer's binary64 lanes and releasing the DTO does not invalidate the restored session
- **AND** truncated, future-version, different project/revision and domain-invalid records do not affect the independent incumbent's live state

### Requirement: R17-windows-consumer-demo3d-handoff — Isolated checked gameplay handoff

The serial Windows Demo3D host MUST keep its live engine and session while preparing a separate candidate with existing Embed APIs. It MUST publish only after validating restored data and an actual frame. Handles MUST remain engine-local. This proof is limited to the trusted pinned scratch program and does not cover production deployment or same-VM hot replacement.

#### Scenario: A new archive executes changed gameplay without losing a live game

- **WHEN** the running v1 template rejects a malformed archive, a different-schema archive and a structurally valid candidate restoring the wrong x position
- **THEN** the old engine and live session still supply the correct checkpoint and next frame
- **AND** a compatible v2 begins at identical gameplay state and its revised orbit behavior matches the corresponding independent real v1 control at binary64 lane precision

### Requirement: R18-windows-consumer-d3d12-sprites — Pinned Demo2D hardware sprite readback

The optional Windows D3D12 sprite probe MUST consume the pinned project's actual sprite tuples and official atlas through the existing Embed ABI, using the unchanged stock HLSL and D3D12 adapters on local hardware. It MUST remain hidden and MUST NOT fall back to software or WGL.

#### Scenario: Actual keyboard movement changes and restores the D3D12 sprite frame

- **WHEN** the pinned Demo2D game receives right, left and reset events on its hidden window
- **THEN** validated real sprite tuples include signed facing and fractional alpha, and the stock D3D12 readback changes with gameplay
- **AND** reset reproduces the original tuple values and the original D3D12 BGRA bytes; neither visible presentation nor cross-renderer equality is claimed

### Requirement: R19-windows-consumer-d3d12-canvas — Pinned hardware Canvas particle readback

The optional Windows D3D12 Canvas probe MUST use real rows from the pinned Demo2D production emitter and original shader and hardware adapter. It MUST use the existing Embed ABI and remain hidden without a WGL or software fallback.

#### Scenario: Stock D3D12 particle overlay draws and clears on the real sprite layer

- **WHEN** the actual staged Canvas emitter advances to ticks 8, 32 and 56 using its default validation configuration
- **THEN** the live counts and hashes match the original Windows reference, and hidden D3D12 pixels obey the tint and initial position bounds
- **AND** reproducing the first burst matches its previous rows and BGRA, while an empty overlay restores all background bytes
