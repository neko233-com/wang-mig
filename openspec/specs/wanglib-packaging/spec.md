# wanglib-packaging — 自包含二进制、原生二进制与 `.wanglib` WBC 热更包交付形态

## Purpose

> 范围：三种交付物（`build-bin --backend vm` 自包含运行时包 / 原生二进制 / `.wanglib` WBC 容器）、构建入口命令、容器结构、装载与整模块接管、校验边界与热更约束。
> 不含：AOT 代码生成细节（见 [`../build-profiles/spec.md`](../build-profiles/spec.md)）、进程内热更规则（见 [`../hot-reload-modules/spec.md`](../hot-reload-modules/spec.md)）、包依赖解析（见 [`../package-registry-git/spec.md`](../package-registry-git/spec.md)）。
> 实现：`crates/wang-core/src/hybrid/{container,build,vm,execution,update}.rs`、`crates/wang-core/src/wanglib/{target,watch}.rs`、`crates/wang-cli/src/{bundle.rs,main.rs}`（`BuildBin`/`BuildLib`/`Build`、`cmd_build_bin`、`run_embedded`、`cmd_build_lib_lib2`、`cmd_run_lib`）。
> 旧 `WANGLIB\x01` 源码归档、`WANGLIB\x02` 冷帧、`--format` 选择与旧源码归档执行链已从 core/CLI/host/embed 生产路径删除；生产链只接受 `WANGWBC1`（`wanglib/1`，运行时 `wbc/1`）。旧导出命令见[退役规范](../native-source-export-retirement/spec.md)。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| Portable single-file entry paths | 裸文件名入口相对路径打包 | [implemented] |
| R1-delivery-forms | 自包含二进制、原生二进制与 `.wanglib` 三种交付形态 | [implemented]（WBC 打包 + 装载；全语言 lowering 与移动端/签名证据缺口见 [`docs/wbc-full-runtime-target.md`](../../../docs/wbc-full-runtime-target.md)） |
| R2-cli-entry | `build-bin` / `build-lib` / `build` 命令关系 | [implemented] |
| R3-package-layout | `.wanglib` WBC 容器结构 | [implemented] |
| R4-load-takeover | 运行中整工程/整模块替换与失败保留 | [implemented]（源码 watch 走 `Vm::load`；WBC watch 走 `HybridRegistry` 代际改绑） |
| R5-validation | 容器魔数 / 版本 / ABI / 目标 / 摘要 / 镜像校验；签名与防回滚 | 基础校验 [implemented]；签名 WBC 更新 API [partial]（feature `publisher-archives` 下的有限 SDK 夹具；生产信任提供者与受保护会话已落地（`TrustProvider` / `ProtectedUpdateSession`）；本机/模拟器/Kiri 验收即可，物理设备另计）；字段布局兼容 [planned] |
| R6-hot-constraints | 热更包内存边界与 AOT 侧热更 | [planned] |
| R7-build-bin | 自包含二进制 trailer、内嵌 WBC 装载、运行时选择与性能边界 | [implemented] |
| R8-bundle-staging | 独占暂存文件与原子替换 | [implemented] |

---

## Requirements

### Requirement: Portable single-file entry paths
Packaging a bare filename MUST use its working directory as the project root when no manifest is present.

#### Scenario: Sibling import from a bare entry
- **WHEN** a user runs `wang build-lib main.wang` beside an imported `state.wang`
- **THEN** module paths in the WBC metadata are logical root-relative names without host path prefixes.

### Requirement: R1-delivery-forms — 自包含二进制、原生二进制与 `.wanglib` 三种交付形态 [implemented]

构建工具 MUST 明确区分自包含 VM、原生程序与 WBC 热更包。

#### Scenario: R1-delivery-forms 场景
- **Given** 源工程，**When** 执行 `wang build-lib <path> -o <dir>`，**Then** stdout 输出 `wanglib (wanglib/1 WBC program container, WANGWBC1; runtime wbc/1): wrote <path> (<n> module(s), <k> KB)` 及 lowered/aot-only/skipped 统计，并写出 `WANGWBC1` 容器与 `.pack.json` sidecar。
- **Given** 上述 `.wanglib`，**When** 执行 `wang run <dir>.wanglib`，**Then** CLI 通过 WBC 运行时解码并调用已降低的 `main` 导出，stdout 输出程序结果，退出码保持；不打印旧源码归档的安装提示。

**R1-delivery-forms 约束与验证依据**

构建产物分三种形态：`build-bin --backend vm` 自包含二进制（当前 `wang` 运行时副本 + 内嵌 `WANGWBC1` 可执行镜像 + `WANGBIN\x01` trailer，启动时由 WBC 运行时解释执行）；原生二进制（经 `build` / `build-bin --backend native` 由 Cranelift 生成独立可执行文件）；`.wanglib` 包——**WBC 程序容器**（`WANGWBC1`，非源码归档、非原生静态库），由 WBC 运行时装载与热替换。

- 依据：`crates/wang-core/src/hybrid/container.rs`、`hybrid/build.rs`、`hybrid/execution.rs`、`crates/wang-cli/src/main.rs::{cmd_build_lib_lib2,cmd_run_lib,run_embedded}`、`crates/wang-cli/src/bundle.rs`
- 约束 1：`.wanglib` 内保存 WBC 字节码、`wangmeta` 类型/布局元数据、栈图、可选 `wbc-program/1` 程序段、可选 section 9 `required_capabilities` 与可选 section 10 构建 profile 策略快照（`Lib2Image.policy`）；`build-lib` 不写入源码段。诊断源码段即使存在也不参与执行；旧源码归档格式不再被接受。
- 约束 2：三种形态输入均为同一 `CheckedProject`，产物差异在检查后的降低/打包阶段，不在类型检查阶段。WBC lowering 尚未覆盖全部语言特性；不得把存在 `aot_only` / `skipped` 的 server 容器表述为完整可移植执行，移动 release 目标要求严格完整 WBC（见 R2/R3）。
- 约束 3：`build-bin --backend vm` MUST NOT 调用原生编译器；其执行性能是 WBC/VM 级别，MUST NOT 表述为 AOT 性能。该模式只接受完整 lowering（`report.aot_only.is_empty()`），否则以 `E_WBC_INCOMPLETE` 非零退出。
- 约束 4：热更下载包禁止携带 native slab；`admit_wbc_update` / signed 更新拒绝 `native_slab_present` 或 `hot_update_native_allowed` 的载荷。首发容器结构上保留可选 native slab（section 7），但当前 `build-lib` 不生成 native slab。

### Requirement: R2-cli-entry — `build-bin` / `build-lib` / `build` 命令关系 [implemented]

构建可执行程序时，`build` 与 `build-bin` 默认 MUST 使用 Cranelift；原生失败必须非零退出，不得回退到 VM。只有 `build-bin --backend vm` 或 `build-bin --vm` 显式选择内嵌 WBC 执行器。`build-lib` 与 `build --mode lib` 产出 WBC 容器，不是源码归档，也不是原生库。

#### Scenario: 默认及显式原生程序
- **WHEN** 分别执行 `wang build examples/Hello.wang` 和 `wang build-bin examples/Hello.wang --backend native`
- **THEN** 成功时各自的 `wang.pack.json` 记录 `target=bin-aot`；原生工具链或代码生成失败不产生 VM 包。

#### Scenario: 显式 VM 包
- **WHEN** 执行 `wang build-bin examples/Hello.wang --backend vm -o out`
- **THEN** 无须原生工具链即可生成自包含程序，清单记录 `target=bin`，包内嵌 `WANGWBC1` 负载并运行输出 `hello wang, total = 10`。

#### Scenario: WBC 容器
- **WHEN** 执行 `wang build-lib pkg -o out/app.wanglib`
- **THEN** 在 `out/app.wanglib` 产出 `WANGWBC1` 容器，首个 8 字节为 `WANGWBC1`，可由 `Lib2Image::decode` 解码并带 target 元数据。

#### Scenario: 命令发现
- **WHEN** 执行 `wang --help`
- **THEN** 子命令列表包含 `run / check / build-bin / build-lib / build / test / task / new / get / add / clean / version`。

#### Scenario: 拒绝已退役入口和冲突的后端参数
- **WHEN** 请求 `build-cpp`、`build --emit-cpp`、`build-bin --backend auto`、已移除的 `--format`，或将 `--vm` 与任何 `--backend` 合用
- **THEN** 命令非零退出，不生成构建产物；旧名称不是兼容别名。

**R2-cli-entry 约束与验证依据**

- 依据：`main.rs::Command`（`BuildBin`、`BuildLib`、`Build`）、`cmd_build_bin_inner`、`cmd_build_inner`、`cmd_build_lib` / `cmd_build_lib_lib2`；`build-profiles` R2/R3 与 `native-source-export-retirement`。
- 约束 1：`build-bin` 只接受 `native` 和 `vm` 两个后端名。仅显式 VM 模式会在运行时副本尾部追加 WBC 归档，默认复制当前运行的 `wang`，可用 `--runtime <PATH>` 指定运行时。原生模式拒绝该参数，VM 包拒绝 `--target`。产物 MUST 在仓库外独立运行，不依赖源码目录。
- 约束 2：`build --target native` 是默认目标。仅显式 `build --target wasm` 或 `build --target web` 走实验性 `wasm_bundle`，产出 `index.html`、`wang_wasm.wasm` 与 `bundle.json`。
- 约束 3：`build-lib` 默认输出 `build/<name>.wanglib`；`-o` 给目录时按包名补全扩展名，给 `.wanglib` 文件时直接采用。`build --mode lib` 使用默认目标或显式原生目标时写入 `ArchiveTarget::Server` 容器，并把所选 native target 记入 sidecar 的 `native_target` / `target_layout`；拒绝 `wasm` 目标与未知目标。
- 约束 4：`build-bin --mode lib` MUST 显式失败并提示 `build-lib`。Windows x64 MSVC 本机原生构建默认或 `--mode server` 链接控制台子系统，`--mode app` 链接 GUI 子系统；两者不改变 Wang 入口，也不附加窗口宿主。
- 约束 5：`build-lib --target` 只接受 `server` / `android` / `ios`（大小写不敏感，`ArchiveTarget::parse_library_option`）；未知值、`app` 与编译三元组一律拒绝。`android` / `ios` 构建在写出文件前调用 `ExecutionContract::for_wbc_build(...).require_strict_wbc()`，不完整 lowering 无任何输出。

### Requirement: R7-build-bin — 自包含二进制 trailer 与内嵌 WBC 装载 [implemented]

`build-bin --backend vm` 产物 MUST 为合法宿主可执行文件；在文件尾部追加 payload、8 字节小端 payload 长度、16 字节 magic。magic 为 `WANGBIN\x01`（9 字节）后补 7 个零字节，总计 16 字节。运行时启动时 MUST 先检查自身尾部：magic 与长度合法则校验 payload 以 `WANGWBC1` 开头并装载内嵌 WBC 程序，把剩余命令行参数交给 `Os.Args()`，不再进入 CLI 解析；无 trailer 时保持普通 CLI 行为；magic 命中但长度非法 MUST 报错退出，不得静默回退到 CLI；payload 非 `WANGWBC1`（含旧 `WANGLIB` 魔数）MUST 报错退出。

#### Scenario: R7-build-bin 场景
- **Given** 构建出的 `hello.exe`，**When** 复制到仓库外目录执行，**Then** 输出 `hello wang, total = 10`，退出码 `0`。

**R7-build-bin 约束与验证依据**

- 依据：`bundle.rs::write_bundle` / `embedded_payload`；`main.rs::run_embedded` / `run_wbc_payload`；`hybrid::build::build_wbc_executable`
- 约束 1：写入 MUST 先写临时文件再 rename，失败不得留下半成品覆盖旧产物。
- 约束 2：trailer 校验 MUST 同时验证 magic 与长度不越界；损坏 payload 或 WBC 摘要/镜像校验失败报错退出，不得静默执行空程序。
- 约束 3：内嵌程序 MUST 支持多模块工程与 `import`；`build-bin --backend vm` 使用 `build_wbc_executable` 生成带 `main` 导出的完整 WBC 镜像，不完整 lowering 构建期拒绝。
- 约束 4：当前 payload 固定；运行中替换内嵌程序属 [planned]，外部 `.wanglib` 热更仍按 R4/R5 的装载语义。

### Requirement: R3-package-layout — `.wanglib` WBC 容器结构 [implemented]

`.wanglib` 文件 MUST 为 `WANGWBC1` 线格式：前 8 字节固定 magic `WANGWBC1`，随后是小端 `u32` WyABI 版本（当前 `WY_ABI_VERSION = 1`）、长度前缀 UTF-8 target 标签（`app` / `server` / `android` / `ios`），然后是一组带独立 ID、长度、SHA-256 与 payload 的 section，文件末尾为整个 body 的 32 字节 SHA-256。产品格式名称为 `wanglib/1`，运行时标识为 `wbc/1`。

#### Scenario: R3-package-layout 场景
- **Given** 一个 `.wanglib` 文件，**When** 装载器调用 `Lib2Image::decode`，**Then** 可读出一致的 target、`WangImage` 元数据、WBC `CodeUnit`、逐方法栈图、可选 `wbc-program/1` 程序段、可选 section 9 `required_capabilities` 与可选 section 10 策略快照 `policy`；缺必需 section、section 重复/未知、section 哈希或整体摘要错误、capability 名称空/重复/越界、策略 JSON 非法或尾部多余字节 MUST 判定为损坏。
- **Given** 文件以 `WANGLIB\x01` 或 `WANGLIB\x02` 开头，**When** 任一当前装载器打开，**Then** 拒绝该旧格式（`Lib2Error::UnsupportedVersion` 或等价 legacy 诊断），不执行、不安装。

**R3-package-layout 约束与验证依据**

- 依据：`hybrid/container.rs::{WBC_MAGIC,WBC_PRODUCT,WBC_RUNTIME,Lib2Image::encode,Lib2Image::decode}`、`wanglib/target.rs::ArchiveTarget`
- 约束 1：section 表：`1 = wangmeta`（`WangImage`，含类型/布局/方法/导出元数据）、`2 = wbc-scalar/1`（`CodeUnit`）、`3 = stackmap`（与 `code.methods` 一一对应的 safepoint 栈图）、`4 = diagnostic source`（可选，仅诊断，不参与执行；`build-lib` 不写入）、`6 = wbc-program/1`（可选全语言程序段：模块/类型/函数/常量/全局/导入/异常/debug 等）、`7 = native-slab`（可选首发 native slab，校验 target/ABI 等；热更禁止携带）、`8 = assets`（当前解码跳过）、`9 = capabilities`（可选 required capability 集合：模块根与 `Ffi` / `NativePointer`，构建期由 `required ∪ referenced` 排序去重写出；名称非空唯一且数量 ≤ 4096，非法载荷报 `Lib2Error::InvalidCapabilities`）、`10 = policy`（可选 `Lib2Image.policy: Option<ModulePolicy>` JSON 快照：`build.allowed_modules` 为 `Some` 时写出排序 allow 与排序裁剪 deny，显式空 profile 通过 `profiles.default` 保留；非法 JSON 报 `Lib2Error::InvalidPolicy`）。必需 section 为 1/2/3；重复、未知或超界 section 拒绝；整体摘要不符拒绝；尾部多余字节在 section 解码后拒绝。
- 约束 2：`Lib2Image::new` / `encode` 前 MUST 验证 `WangImage`、栈图数量与每个栈图、`wbc-program/1` 方法下标边界，`encode` 校验 `required_capabilities` 名称非空、唯一且数量 ≤ 4096；`decode` 还必须核对头部 ABI 与镜像 ABI 一致、目标标签可解析、native slab 的 target 与容器一致，并对空名、重复名、尾部多余字节、>4096 计数返回 `InvalidCapabilities`，对无法解析的 section 10 JSON 返回 `InvalidPolicy`。
- 约束 3：每个打包操作先在目标目录独占创建临时文件，完整写入并同步后再原子 rename。失败只清理自身临时文件，不得改动旧产物或既有兄弟文件；sidecar `.pack.json` 独立原子写入。
- 约束 4：容器不承载包名/版本/入口文本字段与源码归档 JSON 头；模块与入口由 `wbc-program/1` / `WangImage` 的逻辑模块路径和导出表表达；包名、版本、源码哈希、lowering 统计与 provenance 声明位于 `.pack.json` sidecar（见 [`docs/archive-provenance.md`](../../../docs/archive-provenance.md)）。sidecar 是元数据，不是运行时授权或签名。
- 约束 5：`build-lib` 生成的 `.pack.json` 包含 `format = "wang-pack/1"`、`mode = "lib"`、`target = "wanglib-<target>"`、`archive_format = 1`、`archive = "wanglib/1"`、`runtime = "wbc/1"`、`image.sha256`/`bytes`、`stats` 与 `execution` contract；原生目标 sidecar 还记录 `native_target` 与 `target_layout = "wanglib/1-little-endian-target-neutral"`。

### Requirement: R4-load-takeover — 运行中整模块替换：旧代退出 + 新代码接管 + 重新进入入口 [implemented]

源码热更与 `.wanglib` 热更共享“校验后发布候选、VM 在安全点提交、失败保留旧代”的原则，但使用不同的装载路径：

- 源码：`wang run <src> --watch` 通过 `Vm::reload_slot()` / `publish_reload()` 发布 `CheckedProject`，VM 在语句安全点对整工程 `load(new, true)`，抛 reload 信号回卷到 `run()` 顶层并重新进入 `main`；旧栈帧丢弃、新代码完全接管。
- WBC `.wanglib`：`wang run <file>.wanglib --watch` 使用 `WbcArchiveWatch` 每 200 ms 比较归档内容 SHA-256；只有内容变化且 `Lib2Image::decode` 通过的新字节才发布到 `Vm::hybrid_reload_slot()`。VM 在 WBC 安全点（语句边界 `Op::Nop` 的 `poll_reload`）消费候选，调用 `HybridRegistry::load`：先校验与执行候选全局初始化，再以严格递增 generation 改绑方法槽（`MethodTable::rebind`），归档旧代库供在途帧退出前解析旧代码；随后 `run_hybrid_main_watch` 重新进入入口导出。

#### Scenario: R4-load-takeover 场景（源码 watch）
- **Given** `tick.wang` 内含 `while true { Io.Println("tick v1"); }`，**When** 执行 `wang run tick.wang --watch` 后把源码改为 `tick v2` 并保存，**Then** stdout 连续出现新代码输出；stderr 依次为 `[wang] watching 1 file(s); press Ctrl+C to stop` 与 `[wang] published new program (1 module(s)) in 2 ms`。

#### Scenario: R4-load-takeover 场景（`.wanglib` WBC watch）
- **Given** 进程以 `wang run app.wanglib --watch` 运行并持有兼容的 `hot var`，**When** 用新的有效 `WANGWBC1` 归档原子覆盖该文件，**Then** stderr 出现 `[wanglib] watching WBC archive <path>`；VM 在安全点提交新代、重启入口导出，旧代在无在途帧后回收，进程 PID 不变、兼容 `hot var` 值保留。
- **Given** 覆盖后的字节损坏、被截断、为旧 `WANGLIB` 魔数或候选全局初始化失败，**When** watch 轮询或 VM 装载失败，**Then** watcher 打印 `[wanglib] WBC reload rejected: <原因>` 或 VM 打印 `[wang] WBC hot-swap rejected: <诊断>`，旧代方法和热状态继续服务；watcher 不把无效字节记为已观测指纹。

**R4-load-takeover 约束与验证依据**

- 依据：`main.rs::cmd_run_lib`（`WbcArchiveWatch` 200 ms 轮询、`hybrid_reload_slot` 写入）、`wanglib/watch.rs::WbcArchiveWatch`、`interp.rs::{load_hybrid_module,reload_hybrid_module,run_hybrid_main_watch}`、`hybrid/vm.rs::{HybridRegistry::load,prepare_load,install_prepared,poll_reload}`、`hybrid/bytecode.rs`（`Op::Nop => host.poll_reload()`）
- 约束 1：整模块代际替换，不做 C# `partial class` 式局部替换，不允许新旧同名类型在同一代共存；新代提交后旧代方法只能通过归档库供既有在途帧完成旧调用。
- 约束 2：候选装载先完成容器/ABI/target/摘要/镜像/栈图/程序/slab 校验与全局初始化；任何失败不改变已安装方法表、全局存储或 `installed` 摘要，旧代码继续服务。
- 约束 3：WBC `hot var` 按 `(module, name)` 与精确 `RegType` 匹配复制到新代（`GlobalStorage::copy_hot_from`）；不匹配时采用新代初始化值。WBC 路径不执行源码 VM 的字段级 schema 迁移；需要类字段迁移时使用源码热更路径或冷启动。
- 约束 4：方法表提交失败 MUST 恢复已改绑槽位的旧实现与 generation，旧代库不归档、句柄表不清空；句柄表跨 reload 保持有效并拒绝陈旧代际句柄。
- 约束 5：watcher 观测指纹只在校验通过后更新；mtime 单独变化、相同字节或暂时缺失不得触发替换；拒绝后继续监控，后续有效版本仍可提交。CLI/原生宿主 watch 线程结束前须停止并回收。
- 约束 6：WBC 路径首次装载 `preserve_hot = false` 语义由 `load_hybrid_module` 的空旧状态自然满足；热更路径由 `prepare_load` 在存在同 `image_id` 旧库时复制兼容 hot 全局。

### Requirement: R5-validation — 魔数 / 版本 / ABI 目标校验与签名更新 [基础 implemented；签名 partial；布局兼容 planned]

基础校验 MUST 在安装前拒绝旧魔数、ABI 不匹配、未知 target、摘要/section/镜像/程序/栈图/slab/capability/policy 不一致的容器。下载型热更的签名鉴权、严格 WBC/目标/ABI/防回滚校验通过 `wang_core::hybrid::update` 提供 API，但生产信任提供者（`TrustProvider`）、durable `FileRollbackStore` 与 `ProtectedUpdateSession` 已落地；平台验收仍属后续证据。

- 依据：`crates/wang-core/src/hybrid/container.rs::Lib2Image::decode`、`hybrid/update.rs`、`hybrid/vm.rs::{HybridRegistry::load_signed_update,LoadSummary}`、`wanglib/target.rs`
- 约束 1（基础校验 implemented）：`Lib2Error` 区分 `BadMagic` / `UnsupportedVersion(u8)`（`WANGLIB` 前缀旧版本）/ `AbiMismatch` / `BadTarget` / `DuplicateSection` / `UnknownSection` / `SectionHashMismatch` / `DigestMismatch` / `TrailingBytes` / `MissingMeta` / `MissingCode` / `MissingStackMap` / `Wire` / `Image` / `Code` / `StackMap` / `Program` / `Slab` / `Unit` / `InvalidCapabilities` / `InvalidPolicy`。宿主/嵌入/CLI 对 `WANGLIB` 魔数报 legacy 拒绝信息，不安装、不执行。
- 约束 2（签名更新 partial）：`hybrid::update` 提供 `admit_wbc_update` / `admit_and_commit`、`FileRollbackStore` 与 `RollbackStore`；`publisher-archives` feature 下的 `update::signed` 提供 Ed25519 整包封套（域 `WANG.wbc-hot-update.v1\0`，覆盖 product/channel/target/security_epoch/wbc_abi/完整 payload）、`seal_payload`/`open_payload` AES-256-GCM 封套与 `verify_envelope`。`Vm::/HybridRegistry::load_signed_update` 在验签后检查非零 epoch 不低回滚、target 精确匹配、WBC ABI 精确匹配、禁止 native slab/FullAot、iOS 纯解释约束、严格完整 WBC；先完成装载预检再提交 rollback epoch，任何失败保留旧代与旧 epoch。生产签名密钥管理、可信公钥分发与受保护 rollback 存储接线已由 `TrustProvider`/`FileRollbackStore`/`ProtectedUpdateSession` 覆盖；本机/模拟器/Kiri 验收即可，物理设备与商店验收非门禁，不得按已上架商店系统宣传。
- 约束 3（planned）：跨版本字段布局兼容、依赖闭包哈希比对与容器内 `signature` section 尚未实现；签名封套是独立更新层，不等于容器内签名段。落地前 MUST NOT 声称容器自身具备签名或依赖闭包校验。
- 约束 4：任何拒绝都不得替换已安装代；已保留的 hot 状态、方法表、句柄表和当前运行入口保持不变。

#### Scenario: R5-validation 场景
- **Given** 旧 `WANGLIB\x01` / `WANGLIB\x02` 归档或未知 target / ABI 不匹配 / 损坏摘要，**When** 当前运行时装载，**Then** 返回结构化拒绝诊断，不执行候选，旧模块继续服务。
- **Given** 公开消息 + 签名的 WBC 更新已被宿主以可信公钥验签，**When** 传入较低 security epoch 或篡改封套，**Then** `verify_envelope` / `admit_wbc_update` / `load_signed_update` 拒绝且不提交 epoch 或新代；**Given** 更高合法 epoch 且预检通过，**Then** 安装新代并提交 epoch。
- **Given** 候选预检失败或 rollback store 提交失败，**When** 执行签名更新，**Then** 旧代继续服务且存储的 epoch 不前进。

### Requirement: R6-hot-constraints — 热更包内存边界与 AOT 侧热更 [planned]

`.wanglib` WBC 热更 MUST 明确内存边界：被替换代际的方法表与旧代库随在途帧退出处置；持有跨代对象引用经句柄表与显式所有权管理，不得让旧版本状态机继续驱动。直接替换原生机器码当前不支持。

- 依据：`hybrid/vm.rs`（旧代 `archived` 库与 inflight 计数、`HostHandleTable` 代际）、[`../gc-memory/spec.md`](../gc-memory/spec.md) R3/R4、[`../ownership-memory/spec.md`](../ownership-memory/spec.md) R4
- 约束 1：热更包 MUST NOT 依赖进程内残留的旧模块私有状态跨版本存活；当前实现的 WBC `hot var` 仅复制匹配的同名同类型全局，复杂状态迁移与内存生命周期硬化仍为后续工作。
- 约束 2：具备[插件宿主](../aot-plugin-host/spec.md)的原生程序可以由 VM 替换外部 WBC `.wanglib`；原生机器码和 `build-bin --backend vm` 的内嵌 payload 不能靠此机制原地替换。
- 约束 3：运行时不提供 tracing GC、mark-sweep 或 `gc.collect`；旧代对象按引用计数与句柄表处置，强引用环为设计内泄漏，显式 arena/所有权规则落地前不得宣称自动回收。

#### Scenario: R6-hot-constraints 场景（目标，当前不成立）
- **Given** 旧代持有若干堆对象、显式句柄和挂起任务，**When** 新代接管，**Then** 旧代对象按 arena/所有权规则释放，任务被取消或安全等待，无旧版本悬挂引用；在落地前该内存边界不得标为已实现。

### Requirement: R8-bundle-staging — 独占暂存文件
VM 打包器 MUST 在目标目录独占创建临时文件，写入成功后才重命名，出错时只清理本次创建的暂存文件。

#### Scenario: 同名不同扩展名并发构建
- **WHEN** 并发打包 app.exe 与 app.bin，且目录已有 app.wangbin.tmp
- **THEN** 两个包各自携带正确的 payload，既有文件不变。

#### Scenario: 目标拒绝替换
- **WHEN** 输出路径为已有目录
- **THEN** 打包失败，原目录不变且不遗留暂存文件。
