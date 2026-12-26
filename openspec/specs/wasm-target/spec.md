# wasm-target — wasm32 解释器运行时、浏览器包与 C ABI

## Purpose

> 范围：`wang build --target wasm` 打包产物、wang-wasm C ABI 导出、内嵌运行时、bundle.json 模块集、浏览器 Host 桥接、浏览器不支持能力边界；JS SDK 与值映射的未落地项。
> 不含：解释器 Host 抽象（见 [`../interpreter/spec.md`](../interpreter/spec.md) R5）、原生 AOT（见 [`../build-profiles/spec.md`](../build-profiles/spec.md)）、网络能力细节（见 stdlib-network capability）。
> 实现：`crates/wang-core/src/wasm_bundle.rs`、`crates/wang-wasm/src/lib.rs`、`crates/wang-core/assets/wang_wasm.wasm`、`builtins.rs` 的 wasm32 cfg 分支。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-bundle-artifacts | 打包产物三件套与 bundle.json 模块集 | [implemented]（截至 2026-12-06 22:10 构建实测） |
| R2-cabi-exports | C ABI 导出函数与退出码 | [implemented]（截至 2026-12-06 22:10 构建实测） |
| R3-runtime-embed | 内嵌运行时与编译路线 | [implemented]（截至 2026-12-06 22:10 构建实测） |
| R4-browser-host | index.html 加载、Host 导入与编辑器回写 | [implemented]（截至 2026-12-06 22:10 构建实测） |
| R5-unsupported-boundary | 浏览器不支持能力的 cfg 错误边界 | [implemented]（现状边界，截至 2026-12-06） |
| R6-js-sdk-multi | JS 侧 SDK 稳定化、多入口/多包 | [planned] |
| R7-value-mapping-opt | JS ↔ Wang 值映射、体积与异常/日志桥接 | [planned] |

---

## Requirements

### Requirement: R1-bundle-artifacts — 打包产物三件套与 bundle.json 模块集 [implemented]（截至 2026-12-06 22:10 构建实测）

`wang build --target wasm`（`web` 同义）MUST 输出目录三件套：`index.html`、`wang_wasm.wasm`、`bundle.json`；`bundle.json` 结构为 `format: "wang-bundle/1"`、`entry`、`files: [{ name, source }]`，每个模块一条记录、源码内联。

#### Scenario: R1-bundle-artifacts 场景

- **WHEN** 在任一宿主处理 Windows 盘符、扩展路径或 UNC 格式的模块清单
- **THEN** 模块键按路径组件计算，使用正斜杠相对路径，外部模块不泄漏宿主盘符。
- **Given** `examples\Hello.wang`，**When** 执行上述构建，**Then** `bundle.json` 的 `entry` 为 `hello.wang`，`files[0].source` 为该文件全文；`index.html` 内联了同一份 bundle（转义 `</`）。
- **Given** 入口位于嵌套子目录、构建根为空（未发现 `wang.toml`），**When** 打包多模块工程，**Then** bundle 模块键为相对路径（如 `core/bmath.wang`），不含 `C:` 盘符与 `\\?\` 前缀；Node 按相对键装载全部模块成功。
- **Given** wasm bundle 导入了未链接包 `fs`，**When** 装载/类型检查，**Then** 立即报 `package import \`fs\` is not linked in this bundle` 并退出 `65`，无 CPU 满载挂起。

**R1-bundle-artifacts 约束与验证依据**

- 依据：`crates/wang-core/src/wasm_bundle.rs`（`build_wasm` 写 `bundle.json`/`wang_wasm.wasm`/`index.html`；`make_bundle` 组装 entry 与 files；`bundle_root`/`common_parent`/`relative_module_key` 归一化模块键）、`crates/wang-core/src/source.rs`（`plain_path` 复用 `display_path` 的 `\\?\` / UNC 剥离）、`crates/wang-cli/src/main.rs`（`"wasm" | "web" => wasm_bundle::build_wasm`）
- 探测命令：`target\debug\wang.exe build examples\Hello.wang --target wasm -o <dir>` → 输出 `wang wasm: wrote <dir> (bundle: 1 module(s), runtime: 926 KB)`，目录含三件套。
- 约束：`-o` 缺省 `build/wasm`；bundle 内源码为 UTF-8 文本，无字节码缓存；多模块工程每个模块进 `files` 列表。
- 模块键归一化：`files[].name` 与 `entry` MUST 是相对项目根（或本地模块最长公共父目录）的 posix 逻辑路径，**不得**含盘符、不得含 `\\?\` 设备前缀；UNC 路径 `\\server\share` 保留其语义；`<wang-stdlib>/...` 内置包标签原样保留；落在 root 之外的依赖回退为文件名。反序列化后运行时按同一相对键可取回对应模块。
- 未链接包：深导入图引用了未注册/未链接的包（如 wasm 图里 `import fs`）时，loader/checker 阶段 MUST 立即干净报错并退出码 `65`，不得进入执行期重试或 CPU 挂起。

### Requirement: R2-cabi-exports — C ABI 导出函数与退出码 [implemented]

wang-wasm 运行时 MUST 导出 `wang_alloc(len) -> *mut u8`、`wang_free(ptr, len)`、`wang_run(ptr, len) -> i32`（单文件源码）、`wang_run_bundle(ptr, len) -> i32`（一次性 bundle）、`wang_load_bundle(ptr, len) -> i32`（装载且不运行）、`wang_run_loaded() -> i32`（运行已装载 bundle）、`wang_unload()`（释放当前 VM）与 `wang_abi_version() -> u32`（当前 `2`）。

#### Scenario: R2-cabi-exports 场景
- **Given** 页面 JS 经 `wang_alloc` 写入 bundle JSON、调用 `wang_run_bundle`，**When** 执行成功，**Then** 返回 `0`；bundle 非法时返回 `65` 并经 stderr 导入打印诊断。
- **Given** 宿主调用 `wang_load_bundle` 一次，**When** 随后多次调用 `wang_run_loaded`，**Then** 每次入口调用共享同一个 VM 的 Wang 全局状态；加载另一个 bundle 会冷初始化并替换旧项目。
- **Given** 当前 VM 尚未装载 bundle，**When** 调用 `wang_run_loaded`，**Then** 返回运行错误并报告 `no Wang bundle is loaded`；调用 `wang_unload` 后同样进入未装载状态。

**R2-cabi-exports 约束与验证依据**

- 依据：`crates/wang-wasm/src/lib.rs`（一次性与持久会话 C ABI；`wang_abi_version` 返回常量 `2`）
- 探测命令：`cargo test -p wang-wasm loaded_bundle_keeps_vm_state_between_frame_calls`。
- 约束：退出码 `0` 运行成功；`65` 为源码/ bundle 解析或类型检查失败；`1` 为运行期诊断；`70` 为空指针入参。`wang_run` 接收 UTF-8 源码，`wang_run_bundle` 接收 bundle JSON 字符串。

### Requirement: R3-runtime-embed — 内嵌运行时与编译路线 [implemented]（截至 2026-12-06 22:10 构建实测）

Wasm 产物 MUST 内嵌编译到 wasm32 的 Wang 解释器运行时。

#### Scenario: R3-runtime-embed 场景
- **Given** 未设置 `WANG_WASM_RUNTIME` 且无外部 wasm 文件，**When** 打包，**Then** 使用内嵌副本写出 `wang_wasm.wasm`；设置 `WANG_WASM_RUNTIME` 指向另一 wasm 时覆盖内嵌副本。

**R3-runtime-embed 约束与验证依据**

编译路线已冻结为路线 A：解释器（`Vm` + `CheckedProject`）编译到 wasm32，运行时内嵌在产物中；`build_wasm` 优先取外部运行时，缺省回退到 `assets/wang_wasm.wasm` 内嵌副本，用户机器无需 Rust 工具链。

- 依据：`crates/wang-core/src/wasm_bundle.rs`（`EMBEDDED_RUNTIME: include_bytes!("../assets/wang_wasm.wasm")`；`locate_runtime` 依次查 `WANG_WASM_RUNTIME` 环境变量、可执行文件同目录 `wang_wasm.wasm`、`target/wasm32-unknown-unknown/release/wang_wasm.wasm`）
- 探测命令：`target\debug\wang.exe build examples\Hello.wang --target wasm -o <dir>` 后查看 `<dir>\wang_wasm.wasm` 大小（本机约 926 KB / 948910 字节）。
- 约束：Wasm `[experimental]` 复用解释器，不通过原生代码生成后端。wasm32 下不依赖 OS 线程；调度与网络边界见 R5。

### Requirement: R4-browser-host — index.html 加载、Host 导入与编辑器回写 [implemented]（截至 2026-12-06 22:10 构建实测）

产物页面 MUST 通过 `fetch('wang_wasm.wasm')` 实例化运行时，导入 `env.wang_host_print(ptr, len, is_err)` 与 `env.wang_host_now_ms()`；bundle 内联进页面，编辑器初始值取自 entry 模块源码，Run 时把编辑器当前源码回写到 entry 再整体执行 bundle。

#### Scenario: R4-browser-host 场景
- **Given** 构建出的三件套目录，**When** 经 HTTP 打开页面并按 Run，**Then** 运行时加载 `wang_wasm.wasm`，entry 源码在编辑器中可读，输出回显到右侧面板，退出状态显示 `exit <code>`。

**R4-browser-host 约束与验证依据**

- 依据：`crates/wang-core/src/wasm_bundle.rs`（`INDEX_HTML` 模板：`__WANG_BUNDLE__`/`__WANG_ENTRY__`/`__WANG_SOURCE__`/`__WANG_VERSION__` 占位替换；JS 段 `load`/`run`、`wang_alloc`/`wang_run_bundle`/`wang_free` 调用）、`crates/wang-wasm/src/lib.rs`（`WasmHost`：print/eprint 经导入、`now_ms` 取 `wang_host_now_ms`、`read_line` 返回 `None`、`args`/`env` 为空）
- 探测命令：`python -m http.server -d <dir>` 后打开 `http://localhost:8000`（页面提示 `file://` 被浏览器阻止，必须经 HTTP 提供目录）。
- 约束：页面 stdout/stderr 经 `wang_host_print` 解码 UTF-8 回显；页面不提供 stdin、环境变量与命令行参数。

### Requirement: R5-unsupported-boundary — 浏览器不支持能力的 cfg 错误边界 [implemented]（现状边界，截至 2026-12-07）

浏览器运行时 MUST 显式拒绝未提供的网络、WebSocket 和文件系统能力。

#### Scenario: R5-unsupported-boundary 场景
- **Given** wasm32 产物中调用 `Fs.ReadToString(...)`，**When** 执行，**Then** 运行期诊断含 `fs.<op> is not available in the WebAssembly runtime`；实现浏览器适配后 SHALL 改为经 JS 导入的存储通道。
- **Given** wasm32 产物中执行 `wang func worker(...); Time.SleepMs(...)`，**When** 运行，**Then** 任务在单线程 FIFO 队列中执行，不得创建线程或阻塞页面；`Thread.Id()` 为 `0`、并行度为 `1`。

**R5-unsupported-boundary 约束与验证依据**

wasm32 构建中，网络 / WebSocket / 文件系统内置函数被 cfg 分支替换为运行期诊断，不提供静默降级：`net.*`/`ws.*` 报 `` `<name>` is not available in the WebAssembly runtime ``；`fs.*` 报 `` `fs.<op>` is not available in the WebAssembly runtime ``。`wang func` 不再报错，改为单线程 FIFO 延迟任务，由 `Time.SleepMs` / `Thread.YieldNow()` / 退出排空；`Thread.Id()` 返回 `0`，`Thread.AvailableParallelism()` 返回 `1`。

- 依据：`crates/wang-core/src/builtins.rs`（`#[cfg(target_arch = "wasm32")]` 的 `net_call`/`fs_call` 桩）、`crates/wang-core/src/interp.rs`（`WebCoroutine` / `drain_coroutines`）
- 探测命令：`wang build examples/Coroutine.wang --target wasm -o build/wasm-coroutine` 后跑 `node tests/wasm_coroutine_smoke.mjs build/wasm-coroutine`
- 约束：浏览器替代通道（Fetch / WebSocket / IndexedDB / 定时器）尚未接线；`Time.SleepMs` 在 wasm Host 中不得依赖线程；`Os.Getenv`/`Os.Args` 取空注入值，语义对齐 [`../interpreter/spec.md`](../interpreter/spec.md) R5。

### Requirement: R6-js-sdk-multi — JS 侧 SDK 稳定化、多入口/多包 [planned]

目标契约：JS 侧 SHALL 提供稳定 SDK（命名空间、类型声明、初始化/调用/读取输出的封装），支持多入口与多包 bundle 加载，而非单页 playground 内联脚本。

- 依据：`crates/wang-wasm/src/lib.rs`（当前导出为裸 C ABI，无 JS 封装层）、`wasm_bundle.rs`（当前只生成单 entry 页面）
- 约束：当前 `bundle.json` 只描述一个 entry 模块集；多包加载、版本协商、运行时复用策略在设计稿冻结。

#### Scenario: R6-js-sdk-multi 场景（目标）
- **Given** 独立引入 wang wasm 包的 Web 工程，**When** 经 SDK 初始化并加载一个 bundle，**Then** 可按命名调用 Wang 入口并取得结构化返回值；当前页面脚本仅供本地 playground。

### Requirement: R7-value-mapping-opt — JS ↔ Wang 值映射、体积与异常/日志桥接 [planned]

目标契约：完善 JS ↔ Wang 值映射表（Void/Bool/Int/UInt/Float/Str/Array/List/Map/Set/Queue/Json/Obj 的双向转换）、线性内存字符串往返、运行时异常与日志的结构化桥接，并给出运行时体积优化方案。

- 依据：`crates/wang-core/src/value.rs`（`Value` 全量）、`crates/wang-wasm/src/lib.rs`（当前跨边界只传 UTF-8 源码或 bundle JSON）
- 约束：当前跨边界不暴露 Wang 值句柄；Int/UInt 超出 JS 安全整数范围的策略待定；容器与对象跨边界 SHALL 按值快照；异常/trap 当前只回显文本，无分级错误码与日志通道。

#### Scenario: R7-value-mapping-opt 场景（目标）
- **Given** Wang 返回 `Map<string, i32>` 或 `Obj`，**When** 经绑定返回 JS，**Then** JS 侧得到对应原生容器或字段对象；当前只能经字符串/JSON 间接读取。
