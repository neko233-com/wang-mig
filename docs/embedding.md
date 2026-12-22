# 在 Rust 中嵌入 Wang

> 本文分两部分：**已实现**的嵌入 API（逐行对照 `crates/wang-core/src/`）与 Wasm 嵌入现状/规划（web bundle 三件套已产出，JS 侧封装与多目标优化仍为 `[planned]`）。
> 状态标签：`[implemented]` / `[partial]` / `[planned]`，每段标注源码依据。语义细节见 [`./language-reference.md`](./language-reference.md)，热更模型见 [`./hot-reload.md`](./hot-reload.md)。

## 1. 已实现的嵌入面 [implemented]

### 1.1 公开类型与函数

`wang_core` 在 `crates/wang-core/src/lib.rs` 中重新导出以下符号，嵌入方只依赖 `wang-core` 即可：

| 符号 | 来源 | 用途 |
|---|---|---|
| `build(path: &Path) -> Result<Build, Vec<Diagnostic>>` | `driver.rs` | 发现工程、装载模块、类型检查，一步拿到可运行程序 |
| `Build` | `driver.rs` | 构建产物：`program: Arc<CheckedProject>`、`files`、`root`、`name`、`single_file` |
| `check(modules, entry) -> Result<CheckedProject, Vec<Diagnostic>>` | `checker.rs` | 低层类型检查入口；通常直接用 `build()`，不需要手动调 |
| `CheckedProject` | `checker.rs` | 检查后的工程：模块、类型表、符号解析、函数/结构体/全局表、反射元数据 |
| `Vm<H: Host>` | `interp.rs` | 解释器实例，持有全局表、函数表、结构体表 |
| `Host` trait | `host.rs` | 宿主抽象：输出、时钟、输入、环境变量、`extern fn` 绑定 |
| `StdHost` | `host.rs` | 接真实 stdout/stderr、stdin、环境变量的宿主 |
| `BufferHost` | `host.rs` | 捕获输出到内存字符串的宿主，用于测试与服务端沙箱 |
| `Value` | `value.rs` | 运行时值：`Void` / `Bool` / `Int` / `UInt` / `Float` / `Str` / `Json` / `Array` / `List` / `Map` / `Set` / `Queue` / `Obj` |
| `Type` | `types.rs` | 静态类型 |
| `Diagnostic` | `source.rs` | 诊断（严重级别、消息、文件、位置、附注） |
| `render_diagnostics(&[Diagnostic]) -> String` | `source.rs` | 把诊断渲染成带行列号与箭头的文本 |

### 1.2 最小可运行示例

下面这段落在已实现子集内，API 签名与源码一致：

```rust
use std::path::Path;
use wang_core::{build, Vm, StdHost, Diagnostic};

fn main() -> Result<(), Vec<Diagnostic>> {
    // 1. 装载并检查工程（单文件模式或包目录都可）
    let b = build(Path::new("examples/Hello.wang"))?;

    // 2. 构造 VM，宿主接标准输出；args 作为 Os.Args() 传入脚本
    let mut vm = Vm::new(StdHost::with_args(vec![]));

    // 3. 加载程序。第二个参数 preserve_hot 见 1.3
    vm.load(b.program.clone(), false)?;

    // 4. 运行 main，返回 i32 退出码
    let code = vm.run()?;
    std::process::exit(code);
}
```

错误处理说明：`build` / `load` / `run` 失败时返回 `Vec<Diagnostic>`（不是单个错误）。嵌入方拿到后可用 `render_diagnostics` 渲染，或逐条读取 `Diagnostic.severity` / `message` / `file` / `span` / `notes` 接到自己的日志或编辑器：

```rust
match build(Path::new("examples/Hello.wang")) {
    Ok(b) => { /* ... */ }
    Err(diags) => {
        eprint!("{}", wang_core::render_diagnostics(&diags));
        return Err(diags);
    }
}
```

### 1.3 `load(program, preserve_hot)` 两个参数

`Vm::load` 签名（`interp.rs`）：

```rust
pub fn load(
    &mut self,
    project: Arc<CheckedProject>,
    preserve_hot: bool,
) -> Result<(), Vec<Diagnostic>>
```

- `program`：`Build.program` 的克隆（`Arc`，廉价共享）。
- `preserve_hot`：是否在重装时保留 `hot var` 全局的旧值。
  - `false`：全部全局按类型取默认值，再执行各自的初始化表达式。CLI 首次 `wang run` 用的就是 `false`。
  - `true`：旧工程中标记为 `hot` 的全局按字段名递归迁移到新 schema（标量按类型匹配，class 实例逐字段迁移，新字段取零值或 `@Default`）；兼容则保留旧值并跳过其初始化表达式，非 hot 全局一律重置。任一槽位类型不匹配时本次 `load` 整体回滚并返回诊断，旧工程继续服务。细节与边界见 [`./hot-reload.md`](./hot-reload.md)。

### 1.4 `reload_count`、退出码与单函数调用

- **`reload_count: u64`**（`interp.rs`，pub 字段）：VM 已完成的重装次数。首次 `load` 不计数；之后每次成功 `load`（且旧工程存在）加 1。可用于嵌入方判断脚本是否发生过热更。
- **`run() -> Result<i32, Vec<Diagnostic>>`**：定位入口模块的 `main`（`fn main()` 或 `fn main(args: [string])`），调用后把 `Value::Int` / `Value::UInt` 转成 i32 退出码返回；其余值返回 0。脚本返回非零退出码时，嵌入方可按自己的进程策略处理。
- **`run_function(module: usize, name: &str, args: Vec<Value>) -> Result<Value, Vec<Diagnostic>>`**：不跑 `main`，直接调用指定模块中的单函数，返回 `Value`。适合把 Wang 脚本当作引擎侧的可调用插件：引擎先 `load` 一次，之后每帧/每次事件用 `run_function` 驱动脚本逻辑。`module` 是 `CheckedProject.modules` 的下标，`name` 是函数名。

```rust
// 假设模块 0 中有 fn score() -> i32
let args = vec![];
let value = vm.run_function(0, "score", args)?;
```

> 注意：`run_function` 调用宿主绑定的 `extern fn` 时先把所选声明的返回类型交给 `Host::call_extern_checked`。该方法默认转给 `Host::call_extern`，原有 Rust 宿主无需修改；默认宿主对未绑定的 extern 返回错误。替换已有程序时，候选初始化不能执行这类调用（`E_HOT_RELOAD_UNCOMMITTED_HOST_CALL`）。把引擎操作放到 `HotReload` 成功以后再调用；`LoadBytecode` 冷装载行为不变。

## 2. Host trait：嵌入引擎的关键扩展点 [implemented]

解释器不直接碰 stdout、文件、环境变量与线程睡眠，全部经由 `Host` trait（`host.rs`）。这是把 Wang 嵌入游戏引擎或服务端时最主要的定制位置。

### 2.1 trait 方法

| 方法 | 默认行为 | 嵌入方定制方式 |
|---|---|---|
| `print(&mut self, text: &str)` | 无默认实现，必须实现 | 接到引擎日志、控制台 UI 或内存缓冲 |
| `eprint(&mut self, text: &str)` | 无默认实现，必须实现 | 错误通道，同上 |
| `now_ms(&mut self) -> i64` | 无默认实现，必须实现 | 接引擎时钟；测试中可固定返回值 |
| `sleep_ms(&mut self, ms: u64)` | `std::thread::sleep` | 引擎内通常覆盖为帧等待或空操作，避免阻塞主线程 |
| `read_line(&mut self) -> Option<String>` | 读 stdin | 接入脚本输入通道；无输入环境返回 `None` |
| `args(&self) -> Vec<String>` | 读进程命令行参数 | 注入脚本启动参数 |
| `env(&self, key: &str) -> Option<String>` | 读进程环境变量 | 提供受控的键值表（服务端沙箱常用） |
| `call_extern(&mut self, name: &str, args: &[Value]) -> Result<Value, String>` | 拒绝未绑定的 extern | 把引擎原生函数暴露给 Wang 的 `extern fn` 声明 |
| `call_extern_checked(&mut self, name: &str, args: &[Value], result: &Type) -> Result<Value, String>` | 调用 `call_extern` | 需要类型检查的宿主可在这里接收当前声明的返回类型，不按函数名缓存类型 |

### 2.2 两个内置宿主

- **`StdHost`** [implemented]：`StdHost::new()` 接进程 stdout/stderr/stdin；`StdHost::with_args(Vec<String>)` 用显式参数覆盖 `Os.Args()`。CLI `wang run` 用的就是它。
- **`BufferHost`** [implemented]：`out` / `err` / `args` / `env_vars` / `now_ms` 均为 pub 字段；`take_out()` / `take_err()` 取出并清空捕获内容。`sleep_ms` 为空操作，`read_line` 返回 `None`。适合：
  - 自动化测试：跑脚本后断言 `buffer.out` 的内容；
  - 服务端沙箱：禁止真实文件/环境访问，输出进内存；
  - Wasm 运行时：宿主行为在 JS 侧镜像（见第 3 节）。

### 2.3 引擎接入示例思路 [implemented 机制，示例为使用方式]

游戏嵌入时典型做法是实现自己的 `Host`，而不是直接用 `StdHost`：

- `print` / `eprint` 转发到引擎日志系统，带上脚本模块与函数上下文；
- `fs.*` 相关能力在宿主侧映射到资源包/归档文件（Wang 的 fs 内置走 Rust 标准库，宿主隔离粒度见 `builtins.rs` 的 `fs_call`）；
- `call_extern` 注册引擎导出的原生函数（查询实体、播放音效、改 UI 等），Wang 侧用 `extern fn` 声明；
- `sleep_ms` 不阻塞主线程，按引擎帧调度实现。

## 3. 诊断接入编辑器 [implemented]

- `build` 失败时返回 `Vec<Diagnostic>`；每条诊断含 `severity`（`Error` / `Warning`）、`message`、`file: Option<Arc<SourceFile>>`、`span: Option<Span>`、`notes: Vec<String>`。
- `render_diagnostics(&diags)` 产出带文件路径、行列号、源码行与指向箭头的纯文本（格式见 `source.rs` 的 `Diagnostic::render`）。
- 编辑器/LSP 侧不需要走文本渲染：直接读 `file` + `span` 换算行列，把 `message` 与 `notes` 映射成语言服务器的 `Diagnostic`。当前仓库尚无 LSP（见 [`./roadmap.md`](./roadmap.md)）。

## 4. Wasm 嵌入现状与规划 [implemented]（截至 2026-12-06 22:10 构建实测）

> `--target wasm` 已产出自包含 web bundle；浏览器侧 JS 封装层与多目标优化仍为 `[planned]`。

**现状核对：**

- 产物打包 `[implemented]`：探测命令 `.\target\debug\wang.exe build examples\Hello.wang --target wasm -o <dir>`，实测输出 `wang wasm: wrote <dir> (bundle: 1 module(s), runtime: 1141 KB)`，退出码 0；产物三件套 `index.html`（页面入口）、`wang_wasm.wasm`（内嵌解释器运行时）、`bundle.json`（模块集清单：`format` / `entry` / `files`）。
- C ABI `[implemented]` 骨架：`crates/wang-wasm/src/lib.rs` 导出下列函数（`crate-type = ["cdylib", "rlib"]`，依赖 `wang-core` / `serde` / `serde_json`）。内部 `WasmHost` 把 `print` / `eprint` 经 wasm import `wang_host_print` 回调宿主，时钟经 `wang_host_now_ms`；VM 为 `thread_local` 单例；无文件系统，入口走 `driver::build_sources`（内存源码表）。

| 导出函数 | 状态 | 职责 |
|---|---|---|
| `wang_alloc(len: usize) -> *mut u8` | `[implemented]` 骨架 | 在线性内存中分配字节段，供宿主写入源码/JSON |
| `wang_free(ptr, len)` | `[implemented]` 骨架 | 释放 `wang_alloc` 分配的段 |
| `wang_run(ptr: *const u8, len: usize) -> i32` | `[implemented]` 骨架 | 接收 UTF-8 源码字节段，检查并运行，返回退出码（诊断经回调输出） |
| `wang_run_bundle(ptr: *const u8, len: usize) -> i32` | `[implemented]` 骨架 | 接收 bundle JSON 字节段：`{"entry": "...", "files": [{"name": "...", "source": "..."}]}`，按多文件工程运行 |
| `wang_abi_version() -> u32` | `[implemented]` | ABI 版本号，当前为 1 |
| `wang_call(...)` 单函数调用 | `[planned]` | 调用已加载工程中的函数；参数与返回值经 JSON 交换 |
| `wang_compile(...)` 句柄复用 | `[planned]` | 编译与运行分离，返回可复用句柄 |

内存与字符串传递方案：

- 已落地路径：源码 / bundle JSON 由宿主写入 `wang_alloc` 段，以指针 + 长度传入；退出码为 i32；诊断经宿主回调输出。
- 待补 [planned]：返回字符串/JSON 写回线性内存的通道；值映射以 JSON 为边界——Wang 原始类型 ↔ JSON 标量，容器 ↔ JSON 数组/对象，`json` 值 ↔ 透传 JSON；`Obj` 序列化为字段对象。产物内 `index.html` 为基础加载页；完整 JS 封装层（实例句柄、单函数调用、输出缓冲取回）与浏览器内逐值一致验证待补。

Wasm 目标的编译路线、产物结构与不支持清单见 [`./wasm.md`](./wasm.md)。

## 5. 嵌入能力 × 状态一览

| 能力 | 状态 | 源码依据 | 备注 |
|---|---|---|---|
| `build()` 装载 + 类型检查 | `[implemented]` | `driver.rs` `build` | 返回 `Vec<Diagnostic>` |
| `Vm::load` / `run` / `run_function` | `[implemented]` | `interp.rs` | 退出码 i32；`run_function` 调单函数 |
| `reload_count` 计数 | `[implemented]` | `interp.rs` | 仅重装计数，首载不增 |
| `Host` trait 抽象 | `[implemented]` | `host.rs` | 输出/时钟/输入/环境/extern 全隔离 |
| `StdHost` | `[implemented]` | `host.rs` | 真实标准 IO |
| `BufferHost` 捕获输出 | `[implemented]` | `host.rs` | 测试/沙箱/Wasm 候选宿主 |
| 诊断结构与文本渲染 | `[implemented]` | `source.rs` | 编辑器可直接消费 `span` |
| `extern fn` 宿主绑定 | `[implemented]` | `host.rs` `call_extern` | 默认拒绝，需宿主实现 |
| 自定义 Host 接入引擎日志/资源包 | `[implemented]` 机制 | `host.rs` | 具体引擎适配由嵌入方实现 |
| AOT 原生产物（命令行） | `[partial]` | `crates/wang-aot` | `wang build <file>.wang -o dist` 通过 Cranelift 生成可执行文件，不提供源代码导出或嵌入 ABI。旧游戏宿主见[迁移说明](aot.md#consumers)。 |
| 解释器编入 wasm32 | `[implemented]`（MVP 产物） | `wasm_bundle.rs` 打包已出三件套；浏览器内逐值一致待验 | 见 [`./wasm.md`](./wasm.md) |
| wasm C ABI 导出（`wang_run` / `wang_run_bundle` / `wang_alloc` / `wang_free` / `wang_abi_version`） | `[implemented]` 骨架 | `wang-wasm/src/lib.rs`；已随产物打包，浏览器内运行验证待补 | 内存与字符串方案见第 4 节 |
| `wang_call` / `wang_compile` 导出 | `[planned]` | 单函数调用与句柄复用未实现 | 见第 4 节 |
| 引擎原生函数批量注册表 | `[planned]` | 目前仅逐个 `call_extern` 分派 | 后续随引擎运行时落地 |

## 6. 稳定 C ABI 嵌入层（`wang-embed`）

如果宿主需要在进程退出后保存浅层标量记录，使用[独立的便携记录 V1](./portable-records.md)，不要持久化本引擎句柄或将热更快照当作存档。

> 代码：`crates/wang-embed/`（`cdylib` + `staticlib` + `rlib`）。面向 Unity / 原生宿主 / 移动 App 的稳定边界；协议标识由 `wang_embed_abi_version()` 返回，当前为 **2**。1.0 前只保留这一份最终 C 布局，不提供旧版本协商或兼容入口。头文件与 C# 包装样例见 [`../examples/embed/`](../examples/embed/)。
> 状态标签：`[implemented]` / `[partial]` / `[planned]`。Rust 侧嵌入 API 仍见第 1–3 节；本节只描述跨语言 C ABI。

### 6.1 设计约束

- **引擎状态相互隔离**：全局表、函数表、宿主注册表、输出缓冲、错误回调和值表全部挂在各自的 `WangEngine*` 上；同一份已加载的库只共享不回绕的值句柄编号分配，不共享值。一份解释器实例非线程安全，宿主仍应按线程绑定，不能在回调中重入同一引擎。core 的 channel / task / logger 注册表不属于引擎实例状态。
- **domain reload**：`wang_embed_shutdown` 彻底释放实例；之后经 `wang_embed_init` 新建的实例看不到旧实例的全局、热变量与函数（测试 `domain_reload_drops_old_state`）。
- **字符串边界**：`WangValue.s_len` 是 UTF-8 字节数，零长度表示空串，其间可以含零字节。返回字符串由引擎持有，须在同一引擎下一次调用或销毁前复制。回调中的诊断与实参仅在回调期间借用。记录 API 的名称一律使用显式长度。旧源码、名称、键和 `sandbox_root` 入参在非空指针配零长度时按 C 字符串读，`allowed_modules` 的每个元素也须以 NUL 结尾。
- **错误传播**：编译 / 运行 / 绑定失败返回结构化错误码；诊断经 `WangErrorCb` 回调给出 `code / module / path / message` 字段。同输入同诊断，确定性可复现；不靠 panic 冒泡跨边界。
- **值映射**：标量与字符串直接走 `WangValue`；容器（array/list/map/set/queue）与 class 实例经不透明句柄 `wang_value_handle_t` 跨边界（引擎注册表持有克隆，宿主用完必须 `wang_embed_value_release`）。当前实现把顶层 JSON 也标为 `OBJ` 并登记不透明结果，不提供 JSON 内部布局；嵌套 JSON 不能显式 retain。函数引用不支持直接映射。
- **运行时资源不是 class。** `Task`、`CancellationToken`、`Channel<T>` 不交给 C 宿主。直接参数或返回签名在进入函数前拒绝；从 `any` 或容器取出的实际资源也不能读取、迭代交付或登记句柄（状态 6）。失败不移动迭代位置，父对象的其他普通字段仍可读。宿主回调收到这类实参或声明这类返回值时，在派发前报运行时错误。

**C 宿主直接创建唯一运行时。** 宿主加载与头文件配套的库，使用以下入口；如果动态查找时找不到符号，不自动降级。协议标识只用于构建/部署诊断，不是初始化协商参数；它与 `WANGWBC1` / `wanglib/1` 的 WyABI、WNGR1 记录版本彼此独立。

```c
WangConfig cfg = {0};
WangEngine *engine = NULL;
int32_t status = wang_embed_init(&cfg, &engine);
if (status == WANG_OK) {
    /* 使用 engine。 */
    wang_embed_shutdown(engine);
}
```

配置或输出指针为空返回 1；无效策略返回 2，且不调用配置中的回调、不创建实例，也不写入输出槽。须使用自然对齐的有效配置和独立可写输出槽，不用已有引擎的唯一引用接收新实例。详见[独立 C 宿主](../tests/embed-checked-abi.c)。

**`wang_embed_call` 入参。** 传入实际声明的参数个数；`args == NULL` 时 `argc` 必须为 0。已可解码的标量按以下通道传递，不做跨通道隐式转换。原先依赖错误参数个数、错误标签或超宽整数的宿主应修正调用端，无需更新 ABI 布局或版本。

| Wang 参数 | WangValue | 规则 |
|---|---|---|
| 有符号整数（含 `int`、`rune`） | `WANG_KIND_INT` / `i` | 值须落在声明宽度内；`int` 为 64 位，`rune` 为 32 位。 |
| 无符号整数（含 `uint`、`byte`） | `WANG_KIND_UINT` / `u` | 同样检查宽度；`uint` 为 64 位，`byte` 为 8 位。 |
| 浮点 | `WANG_KIND_FLOAT` / `f` | `float32` 先舍入到单精度，保留正负零和显式无穷／NaN；有限输入舍入成无穷时拒绝。`float64` 不窄化。 |
| `bool` | `WANG_KIND_BOOL` / `i` | 零为假，非零为真。 |
| `string` | `WANG_KIND_STR` / `s`、`s_len` | 长度按 UTF-8 字节计算；非零长度要求非空指针。 |

入参数量、标量标签或范围不匹配时返回 `WANG_ERR_INVALID`，不进入 Wang 函数体或目标原生回调，不写结果槽，也不替换最近的结果句柄。原有不支持的签名、不可解码的值和失效句柄仍沿用对应错误；`any` 及容器不增加类型转换。宿主仍须保证传入的所有指针和缓冲区有效。

**宿主回调入参。** `extern fn` 走宿主值接口而非具名库的原始 C 签名。传给 C 回调前须完成所有实参的转换；任一值只能映射为 `Unsupported` 时，嵌入宿主返回运行时错误，不调用该回调。原有 `ARRAY` / `OBJ` 借用分类不是 `Unsupported`，也不交付内部指针或子令牌。

**宿主回调返回值。** `WangHostFn` 的非零状态优先，VM 不解码该次返回值。返回 `WANG_OK` 时，按本次实际调用的 `extern fn` 声明使用上表的布尔、整数、浮点和字符串通道；无返回值时保持 `WANG_KIND_VOID`。例如，同一个注册名在两个模块分别声明返回 `uint8` 与 `int16`，必须分别返回 `WANG_KIND_UINT` 与 `WANG_KIND_INT` 且值不能越界。宿主可直接回显本次借入的字符串实参。其他返回的字符串存储也必须保持可读，直至 VM 按长度复制完毕，不能指向已离开的回调栈帧。

回调已执行后发现状态失败、标量标签不符或值越界时，`wang_embed_call` 返回 `WANG_ERR_RUNTIME`，通过既有诊断回调报告原因，不继续执行调用后的 Wang 语句，不写入调用方的结果槽，不替换最近的结果句柄。已执行过的 Wang 语句及宿主副作用不回滚。此规则不扩展容器或其他返回类型，也不改变外部 DLL 调用规则。

**嵌套容器与实例。** `wang_embed_value_get_index`、`wang_embed_value_get_key` 和 `wang_embed_value_next` 只读出边界值。看到 `ARRAY` 或 `OBJ` 时，不能把 `WangValue.u` 或 `wang_embed_result_handle` 当作这个子项的句柄。需要继续读取时，用下表中的 `retain` 接口显式持有。它们是可选增量导出，旧构建可能没有；请核对符号或部署配套版本。调用约定与其他 C 导出相同，不要求修改既有调用方。

| 函数 | 选择方式 |
|---|---|
| `wang_embed_value_retain_index(engine, parent, index, out)` | 从 array、list、set 或 queue 按从零开始的序号选择。 |
| `wang_embed_value_retain_key(engine, parent, key, key_len, out)` | 从 map 按字符串键或从类实例按字段名选择。与 `get_key` 一样，正长度按 UTF-8 字节计，可含零字节；非空指针加零长度表示以 NUL 结尾的字符串，`NULL, 0` 表示空键。 |

例如，Wang 返回装有角色的列表后，先取顶层结果句柄，再用 `retain_index` 取得某个角色的句柄，用 `retain_key` 取得其背包列表。每次成功都通过 `wang_value_handle_t* out` 交付一个新句柄，引用当时选中的同一个容器或实例，不复制整棵树。通过其他别名修改它可见；父槽改指别处、父句柄释放或同一子项的另一句柄释放，不会转移或撤销这份引用。每个句柄都要在原引擎上分别释放。操作不改变最近一次调用的结果句柄。

找不到目标或父类型不支持该查询时返回 `WANG_ERR_INVALID`；选中标量、JSON 等非容器或非实例子项时返回 `WANG_ERR_UNSUPPORTED_VALUE`。正长度的键要求非空指针，输出槽须有效、对齐，与键及引擎存储互不重叠。失败不写输出槽，不登记新句柄。这不是跨引擎传输或热更迁移机制。

已释放、来自另一引擎或所属引擎已销毁的值句柄，传给存活引擎时都会被拒绝（`WANG_ERR_STALE_HANDLE`，`value_kind` 例外，返回 Void）；那次拒绝不修改输出或已有值。不得将数字句柄持久化、跨进程/库实例使用，也不得将已销毁的 `WangEngine*` 指针传给任何 API。同一个引擎内已有的程序/热重载策略不因本规则变化。

Windows 独立 C/DLL 复现：`cargo build --locked --offline -p wang-embed`，随后在 MSVC 开发者 pwsh 运行 `pwsh -NoProfile -File ./tests/embed-handle-abi.ps1`。Linux 侧用系统 cc 编译并运行同一批可移植 C fixture：`./tests/embed-c-fixture-linux.sh`（`embed-handle-abi` / `embed-scalar-abi` / `embed-string-abi`）。

原生 C 引擎仍由同一个拥有者线程串行调用。回调期间，同线程再次进入已有原生帧的引擎会在解引用前拒绝：状态接口返回 `WANG_ERR_BLOCKING`，不写输出也不回调诊断；值类型/最近结果查询仍用 Void/0 表示不可用；关闭与替换诊断回调的 void 接口不做任何操作，须等外层调用返回再试。双引擎记录接口在读任一引擎前保留双方的所有者；同一引擎的只读预检仍可正常使用。这不是跨线程锁，也不验证已销毁或无效的裸指针。

热更成功不会撤销宿主已经保有的值句柄：仍可读、保留子项、局部写入标量或按原规则释放。保留子项继承原对象所属的已检查程序代；旧代句柄不能作为新代 Wang 函数的参数（包括 `any`），也不能用句柄写入另一代容器，返回 `WANG_ERR_INVALID`，没有改写对象或调用函数。这与 `WANG_ERR_STALE_HANDLE` 不同。第一次装载前创建的容器没有程序归属，须装载后创建新的参数用容器。通过 `WangValue` 按值传递标量仍可跨代；失败的候选不改变现役代，旧代对象的生存不再需要保留其已检查程序。需要迁移名义对象可用显式记录读写，而不是把旧句柄送进新代码。

### 6.2 ABI 函数表

| 函数 | 入参 | 返回 | 状态 |
|---|---|---|---|
| `wang_embed_abi_version()` | — | `uint32` 当前协议标识 | `[implemented]` |
| `wang_embed_init(cfg, out)` | `const WangConfig*`、`WangEngine**` | 状态码，成功时交付一个须关闭的独立实例 | `[implemented]` 唯一 C 初始化入口 |
| `wang_embed_shutdown(engine)` | `WangEngine*` | void；彻底释放，可再次 init | `[implemented]` |
| `wang_embed_eval(engine, src, src_len, out)` | 源码字节段；`WangValue* out`（可空） | `int32` 状态码；`out` 接 `main` 返回值 | `[implemented]` |
| `wang_embed_load_bytecode(engine, buf, len)` | `WANGWBC1`（`wanglib/1`）WBC 镜像字节段；旧 `WANGLIB` 魔数在安装前拒绝 | `int32` 状态码 | `[implemented]` |
| `wang_embed_call(engine, module, module_len, func, func_len, args, argc, out)` | 模块名（可空 = 入口模块）、函数名、参数数组；`args` 可空当 `argc == 0` | `int32` 状态码；`out` 接返回值 | `[implemented]` |
| `wang_embed_register_host_fn(engine, name, name_len, fn, user)` | `extern fn` 名、`WangHostFn` 回调、`user` 指针 | `int32` 状态码 | `[implemented]` |
| `wang_embed_hot_reload(engine, buf, len)` | 新 `WANGWBC1` 镜像（整代替换；同镜像同代重复提交为 no-op） | `int32` 状态码；失败保留旧程序、热状态与旧代 | `[implemented]` |
| `wang_embed_set_error_cb(engine, cb, user)` | 诊断回调、`user` 指针 | void | `[implemented]` |

模块选择优先匹配归档相对路径（可使用 `/` 或 `\`，支持开头的 `./`，`.wang` 可省略）。空值使用入口模块；没有精确匹配时，未限定的短名仅在全归档唯一时有效。如果多个模块同名，使用完整相对路径。歧义返回 `WANG_ERR_NO_FUNCTION`，错误回调列出候选路径，不执行任何函数、不写入结果。

### 6.3 错误码

| 码 | 名称 | 含义 |
|---|---|---|
| 0 | `WANG_OK` | 成功 |
| 1 | `WANG_ERR_NULL` | 必需指针为空 |
| 2 | `WANG_ERR_INVALID` | 配置或参数布局非法（如非 UTF-8 字符串） |
| 3 | `WANG_ERR_COMPILE` | 解析 / 类型检查失败 |
| 4 | `WANG_ERR_RUNTIME` | 执行期错误；含 WBC 装载/初始化失败与热更拒绝回滚 |
| 5 | `WANG_ERR_NO_FUNCTION` | 模块不存在、模块短名有歧义或函数不存在 |
| 6 | `WANG_ERR_UNSUPPORTED_VALUE` | 跨边界值或签名不支持（例如函数引用、内联 Option/Result 签名） |
| 7 | `WANG_ERR_BLOCKING` | 单线程模式下拒绝阻塞宿主线程的调用（预留） |
| 8 | `WANG_ERR_UNKNOWN` | 其他内部失败（包括值句柄的编号耗尽） |
| 9 | `WANG_ERR_STALE_HANDLE` | 给存活引擎传了已释放的值句柄、另一个引擎的值句柄或旧引擎遗留的值句柄 |

`wang_embed_eval` 与 `wang_embed_load_bytecode` 冷装载时，源码检查失败、归档不是 `WANGWBC1` 魔数（含旧 `WANGLIB` 魔数）的拒绝返回 `Compile` 3。已经通过魔数检查但 WBC 解码/ABI/target/摘要/镜像/初始化失败（如 `DigestMismatch`、装载预检失败）或执行期失败，入口与诊断回调报告 `Runtime` 4；已经开始求值的源码全局初始化式若失败同样报告 4。失败时不改写 `eval` 的输出槽，旧程序、全局状态和已持有的值句柄仍可用。宿主回调已发生的外部效果不会撤销。应用在 Wang 内处理 `Result.Error` 并正常返回可跨界标量，不产生运行期诊断。这不改变热更、资源签名拒绝或 `main` 执行失败的处理。WBC capability admission 拒绝（`allow_ffi` / `allow_native_pointer` 关闭，非空 `allowed_modules` 未包含 `required_capabilities` 某项，或归档 section 10 profile 策略不允许某项）在安装前返回 `Compile` 3，并保留旧镜像与旧状态。

### 6.4 `WangConfig` 字段

| 字段 | 类型 | 含义 | 状态 |
|---|---|---|---|
| `sandbox_root` / `sandbox_root_len` | 字符串段 | 沙箱根目录；空 = 未配置 | `[implemented]`：非空时 FS 内建相对该根解析；逐级 canonicalize 后拒绝根内 symlink/junction 指向根外的逃逸（`SandboxViolation`），Linux/macOS/Windows 行为一致 |
| `allowed_modules` / `allowed_count` | 字符串数组 | 非空名单启用受限内置包导入；零计数保持普通装载 | 名单最多 1024 条，逐项按精确、区分大小写的内置包注册名校验；无效名单在建立引擎前返回 `WANG_ERR_INVALID`，不修改 `out`；源码编译/装载阶段与 WBC 归档安装前均按该名单准入：WBC 通过 `admit_wbc_capabilities` 要求 `Lib2Image.required_capabilities` 的每项都在非空名单内，并同时按归档 section 10 构建 profile 策略快照校验，拒绝返回 `Compile` 3 并保留旧镜像。剩余边界：携带所选 profile 名（section 11，用于 profile 名诊断）与静态路径清单（section 12，安装前按 `allowed_paths` 预检）；`wang-host` 路径式 C ABI 的 `wang_host_run_with_modules` / `wang_host_run_watch_with_modules` 与 C 会话 ABI `wang_host_session_create_with_modules` 已提供模块 allow-list 预安装准入（拒绝返回 3，无效名单返回 1），未传名单的 `wang_host_run[_watch]` 与默认 `wang_host_session_create` 保持不限制 |
| `allowed_paths` / `allowed_path_count` | 字符串数组 | 非空名单约束 `Fs.*` 内建可访问的相对虚拟路径；空名单 = 不附加路径限制 | `[implemented]`：路径须相对根、拒绝绝对路径与 `..` 逃逸，且命中名单（目录前缀可放行其子路径）；未命中返回 `Runtime` 诊断，不打开目标文件。WBC 容器在 section 12 记录可静态判定的 `Fs` 路径清单，Embed 在安装前按 `allowed_paths` 预检并拒绝越界候选；动态路径仍按每次 `Fs.*` 调用经解析器校验（含初始化式阶段） |
| `allow_ffi` | `int32` | 精确值 `1` 才开放 `extern fn` 注册与派发；其余值（含 0）在注册和派发两处拒绝 | `[implemented]`：除注册/派发外，源码 load 准入阶段拒绝声明 `Ffi` 能力的候选；WBC `install_archive` 在安装前检查 `required_capabilities` 是否含 `Ffi`，拒绝返回 `Compile` 3 并保留旧镜像；注册/派发处仍拒绝。WBC `extern fn` 声明在 `install_archive` 安装时绑定到 `EmbedHost` 回调，`register_host_fn` 刷新绑定；未绑定的 extern 调用返回运行时错误 |
| `allow_native_pointer` | `int32` | 精确值 `1` 开放 `Ptr.*` / `Lib.*` 原生指针与动态库能力；其余值关闭 | `[implemented]`：源码 load 准入阶段按 `NativePointer` 令牌拒绝，派发处（`Ptr.*` / `Lib.*`）再按 `E_MODULE_DENIED` 拒绝；WBC `install_archive` 在安装前检查 `required_capabilities` 是否含 `NativePointer`，拒绝返回 `Compile` 3 并保留旧镜像 |
| `single_thread` | `int32` | 非 0 = WebGL / 单线程模式 | `[partial]`：host 阻塞调用（`Time.SleepMs`）降级为非阻塞并记录违规；OS 线程协程池 gating 仍在 core 侧 |
| `error_cb` / `error_user` | 回调 + 上下文 | 诊断通道 | `[implemented]` |

能力开关只在精确值 `1` 时开启；`0` 与任何其它取值都视为关闭。Rust 侧 `WangConfig` 默认开放 FFI 与原生指针，便于进程内便捷构造；跨 C 宿主构造时必须显式置位。

源码路径（`eval` / 源码 load）检查实际包边和传递依赖：受限输入中的内置包必须对应本运行时当前嵌入的原始源码，不凭目录名、临时编号或别名认定来源；外部包、歧义导入与不能核验的包内相对依赖在这一模式下拒绝。受限源码必须提供实际入口源码和主程序引用的相对文件；入口或文件找不到时，不回退到隐式内置包。未经授权的候选以编译错误拒绝，未执行其初始化或回调，不改调用者的输出槽或旧实例状态。此名单不控制内置宿主命名空间、注册的 C 回调、原生 DLL 或文件路径；不是沙箱。

宿主提供的模块名单只在构造时生效；`WANGWBC1` 归档通过 section 9 `required_capabilities` 携带所需 capability 集合（模块根与 `Ffi` / `NativePointer`，由构建期 `required ∪ referenced` 排序去重生成），并通过可选 section 10 `policy` 携带 `Lib2Image.policy: Option<ModulePolicy>` JSON 快照（`build.allowed_modules` 为 `Some` 时写出排序 allow 与排序裁剪 deny，显式空 profile 通过 `profiles.default` 保留，非法 JSON 以 `Lib2Error::InvalidPolicy` 拒绝）。`load_archive` / `hot_reload` 在解码 `Lib2Image` 后先执行 `admit_wbc_capabilities`：按 `allow_ffi` / `allow_native_pointer`、非空 `allowed_modules` 与归档内 profile 策略（`effective_allow(None)`）校验，拒绝返回 `Compile` 3 且保留旧程序、状态、名单与旧镜像（见 [wbc-full-runtime-target](wbc-full-runtime-target.md)）。现状与剩余缺口：容器携带所选 profile 名（section 11，归档策略拒绝时给出 `module <X> not allowed by profile <Y>` 诊断）与静态路径清单（section 12，Embed 安装前按 `allowed_paths` 预检）；`wang-host` 路径式 C ABI 的 `with_modules` 入口与 C 会话 ABI `wang_host_session_create_with_modules` 已按 `required_capabilities` 执行模块 allow-list 预安装准入，未传名单的默认入口保持不限制。WBC 归档中的 `extern fn` 声明在 `install_archive` 安装时绑定到 `EmbedHost` 回调，`register_host_fn` 刷新绑定，未绑定的调用返回运行时错误。热更失败时保留旧程序、状态与名单；源码求值不重置名单，需要全新名单请新建引擎。

**能力开关。** `allow_ffi` 在注册（`register_host_fn`）、派发（`call_extern_checked`）两处强制拒绝，并在源码 load 准入阶段拒绝声明 `Ffi` 能力的候选；WBC 归档则在安装前按 `required_capabilities` 是否含 `Ffi` 拒绝。`allow_native_pointer` 在源码 load 准入阶段按 `NativePointer` 令牌拒绝，WBC 归档安装前按 `required_capabilities` 是否含 `NativePointer` 拒绝，派发处（`Ptr.*` / `Lib.*`）以 `E_MODULE_DENIED` 拒绝；`allowed_paths` 在每个 `Fs.*` 内建打开/写入/列目录前解析并校验路径，逐级 canonicalize 拒绝根内 symlink/junction 逃逸。剩余边界：WBC 容器记录所需 capability 集合、section 10 profile 策略快照、section 11 所选 profile 名与 section 12 静态路径清单，Embed 安装前按 `allowed_paths` 预检静态路径；动态路径仍在每次 `Fs.*` 调用时校验；宿主 manifest 的 profile 策略可通过 `wang-host::HostPolicy` / `wang_host_run_with_policy` / `wang_host_session_create_with_policy` 作为 `host_policy` 传入并在安装前复核；`wang-host` 路径式 C ABI 的 `with_modules` 入口与 C 会话 ABI `wang_host_session_create_with_modules` 已提供模块 allow-list 准入，未传名单的默认入口保持不限制；宿主 `allowed_modules` 在 WBC 路径按 required capability 名单匹配，与归档内 profile 策略分别独立强制，不替代源码路径的完整 profile 策略。

### 6.5 单线程 / WebGL 语义

- `single_thread = 1` 时：`sleep_ms` 不再阻塞宿主线程，降级为空操作并在引擎侧记录一条违规；`read_line` 返回空；不读取进程环境变量。
- 含 channel 的小程序在宿主模拟测试中跑通，事件顺序确定（测试 `single_thread_runs_channel_program_and_degrades_sleep`）。
- **未落地** `[planned]`：wasm32 协作调度队列（`go` / `Task.Launch` 在浏览器单线程下的 FIFO 排空）；真 Unity WebGL 构建产物与 JS 宿主桥接 `[blocked]`，需要 wasm 目标链路补齐后实测。
- 低分配：1000 次重复 `call` 后存活堆槽位与工作集不线性增长（测试 `repeated_calls_do_not_leak_heap`，实测数据见发布报告）。

### 6.6 Unity 接入步骤

1. 按目标平台 `cargo build -p wang-embed --release`，原生库放入 `Assets/Plugins/<平台>/`。
2. 引入 `examples/embed/WangEmbed.cs`；启动时 `Create(singleThread: false)`，每脚本上下文一个实例，不跨线程共享。
3. 业务代码用 `wang build-lib` 打成 `WANGWBC1` `.wanglib`，经 `LoadBytecode`（冷装载）/ `HotReload`（整代替换）加载；失败自动保留旧版。归档必须完整降低 WBC（`build_lib2_format.rs` 的完整 lowering 约束），旧 `WANGLIB` 源码归档被拒绝。
4. 引擎能力（实体查询、音效、UI）经 `RegisterHostFn` 绑定到 Wang `extern fn`。
5. 场景退出 `Dispose()`；需要重置全局状态时销毁实例再新建（domain reload）。

**C# 宿主与回调。** `examples/embed/WangEmbed.cs` 的 `Create` 直接调用最终 `wang_embed_init`；`AbiVersion` 仅用于诊断。`RegisterHostFn` 按原名精确匹配，区分大小写，不做 Unicode 归一化。空名、含 NUL、含未配对代理项或空函数委托在有效实例上返回 `Invalid`。其他注册失败也不撤销原绑定。显式调用 `SetErrorCallback(null)` 可清除诊断回调。

注册成功后，包装器仅保留该名称的当前委托；诊断回调单独保留一个。场景替换后，已被替换的目标若无其他强引用即可回收。使用同一个拥有者线程串行调用，回调不得重入同一引擎；等调用和回调返回后再替换或 `Dispose`。`Handle` 仅供借用，不能经裸指针抢改回调或销毁引擎，借用期间须保持包装器存活。关闭原生实例后才清除剩余委托。这不是线程安全承诺，也不是 Unity、IL2CPP 或跨平台签收。

.NET 包装器持有原生同步帧期间，从同一实例的回调再次调用 `Eval`、`Call`、`LoadBytecode`、`HotReload` 或记录导入/导出会在进入原生前返回 `Blocking`。此时 `TryDispose()` 返回 `false`；`Dispose()` 拒绝并抛出 `InvalidOperationException`，不销毁引擎或撤销已持有的值句柄。回调返回后可正常重试。同一帧内的值句柄操作、回调注册及借用 `Handle` 也会在进入原生前抛出 `InvalidOperationException`；仍可读取回调已经传入的值并写回结果。不要将异常传播出回调，也不要通过之前取得的裸指针绕过这一规则。这不改变原生 C ABI、归档检查或线程归属。

### 6.7 嵌入能力 × 状态（wang-embed 层）

| 能力 | 状态 | 依据 | 备注 |
|---|---|---|---|
| 句柄化多实例、实例间隔离 | `[implemented]` | `engine.rs`；测试 `two_instances_are_isolated` | 句柄非线程安全 |
| domain reload（shutdown + init 重置） | `[implemented]` | 测试 `domain_reload_drops_old_state` | 旧全局 / 函数不可见 |
| 结构化错误回调、确定性诊断 | `[implemented]` | `abi.rs` `WangError`；测试 `error_callback_receives_compile_and_runtime_diagnostics` | 同输入同诊断 |
| 宿主函数注册与回调 | `[implemented]` | `host.rs` `call_extern`；测试 `host_function_registered_and_called` | 逐个名字绑定 |
| WBC 归档加载与整代替换回滚 | `[implemented]` | `WangEngine::load_archive` / `hot_reload`（C：`wang_embed_load_bytecode` / `wang_embed_hot_reload`）→ `Vm::load_hybrid_module` / `reload_hybrid_module`（`HybridRegistry` 方法槽代际改绑）；测试 `embed_test::wbc_archive_loads_calls_exports_and_hot_reloads`、`hot_reload_swaps_and_rolls_back_on_failure`、`d07_client_archive` | 仅接受 `WANGWBC1`；旧 `WANGLIB` 魔数在安装前以 `Compile` 拒绝；兼容 `hot var` 同名同类型保留；失败保留旧代与旧状态 |
| WBC 归档 capability 元数据与安装前准入 | `[implemented]` | `Lib2Image.required_capabilities`（section 9）、`Lib2Image.policy`（section 10 构建 profile 策略快照）、`Lib2Image.selected_profile`（section 11）与 `Lib2Image.static_paths`（section 12）；`WangEngine::install_archive` 的 `admit_wbc_capabilities` 与 `admit_static_paths`；测试 `embed_test::wbc_capability_metadata_enforces_host_allow_list_before_install`、`wbc_archive_profile_policy_snapshot_is_enforced_by_embed`、`wbc_memory_lifecycle::vm_hybrid_load_enforces_wbc_capability_policy`、`wbc_archive_profile_policy_snapshot_is_enforced_before_load` | 拒绝返回 `Compile` 3 并保留旧镜像；含 section 11 所选 profile 名与 profile 名诊断、section 12 静态路径清单与 `allowed_paths` 预检 |
| WBC extern 回调绑定 / 宿主策略入参 | `[implemented]` / `[partial]` | WBC `extern fn` 声明以 `MethodFlags::NATIVE` 进入镜像，`install_archive` 绑定 `EmbedHost` 回调、`register_host_fn` 刷新绑定，未绑定调用返回运行时错误（测试 `embed_test::wbc_extern_callback_binds_and_dispatches`、`wbc_memory_lifecycle::wbc_extern_call_lowers_to_call_native_and_dispatches_registered_native`）；`wang-host` 路径式 C ABI 的 `with_modules` 入口与 C 会话 ABI `wang_host_session_create_with_modules` 已按 `required_capabilities` 执行模块 allow-list 预安装准入（拒绝 3，无效名单 1），未传名单的默认入口保持不限制（测试 `wang-host/tests/wbc_modules.rs`，4 项） | 仍缺静态路径清单与宿主 profile 策略预安装（profile 名诊断已落地）；不得把源码路径的完整 profile 策略结果外推到 WBC 归档 |
| 单线程阻塞降级 | `[partial]` | `EmbedHost::sleep_ms` 降级 + `blocked` 记录 | 协程线程池 gating 待 core |
| 容器 / 实例值跨边界 | `[implemented]` | `values_abi.rs` + `wang_embed_value_*` 导出；测试 list/map/obj 往返、句柄回传 Wang、1e4 释放不泄漏 | 句柄引擎本地；宿主必须释放；陈旧句柄返 `WANG_ERR_STALE_HANDLE` |
| FS 沙箱路径 capability | `[implemented]` | `EmbedHost::resolve_path`、`fs_symlink_escape.rs`、`policy_paths_pointer.rs` | 根内符号链接/junction 逃逸在打开前拒绝 |
| WebGL wasm 宿主桥接 | `[blocked]` | 依赖 wasm 目标链路 | 需浏览器内逐值一致验证 |

## Reproducible VM random stream

Rust hosts can use `Vm::with_random_seed(host, NonZeroU64::new(seed).unwrap())` when a replay has a recorded nonzero seed. This sets the exact starting state for the current VM's shared `Random.Int`, `Random.Float` and `Math.Random` stream (xorshift64 shifts 13, 7, 17). The default constructor keeps its existing seed policy. `Random.Int(min, max)` still returns `min` without consuming a draw when `max <= min`.

The seed does not control host clock values, timers, worker VM random streams, native AOT, external I/O or scheduling. `Time.NowMs` continues to use the host clock. A failed preserving VM load restores the original stream even if its initializer drew from it; successful preserving loads continue from the current state, including any draws made by successful initializers.

### Bounded scalar frame replay

Rust hosts can pass a stream of explicit inputs to
`wang_core::interp::deterministic_replay::replay_scalar_frames`. Select a
checked, ordinary `@Deterministic` function with signature
`fn step(state: int32, time: int32, random: int32) -> int32`. Each frame
supplies the two input values and the expected next state; only the previous
matching scalar state is carried to the next frame. The caller declares a
prefix of at most 10,000 frames. The first differing result includes a
zero-based frame index, expected value and actual value. Traps carry the
source diagnostic and index. Neither a rejected function nor an oversized
prefix consumes input; divergence, trap and successful completion never pull
extra rows.

This executes verified, acyclic scalar registers directly, not an ordinary
Wang entry point. Calls, loops, project initializers, clocks, random draws
and host operations are not allowed in the replay boundary. This does not
provide general game-state replay, scheduler or I/O replay, rollback, or
native AOT support.
