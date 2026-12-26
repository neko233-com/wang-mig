# Wang 贡献协议

本文件是 Agent 和维护者的工作入口。**先确认契约，再写实现，最后集中验收。** [专项门禁与交付规则](docs/developer-gates.md) 是本协议的一部分；按受影响领域读取。**长期授权（2026-12-22）：验证门禁通过后，Agent 可直接 `git commit` / `git push`、打版本标签与执行发布，无需逐次请求授权；凭据与认证材料仍不得写入仓库，内网 SSH 安全规则与独立仓库边界仍按本文件执行。**

## 0. 用户长期规范（2026-12-19）

- **工具链只用 Wang**：新增工具、脚本、小工具、自动化、业务代码一律用 Wang（`*.wang` / Wang CLI 子命令），禁止新增 `.py`；缺能力先写/补 Wang 库再使用。
- **官方模块全量落地**：用 `scripts/sync-libraries.ps1` 拉取 `libraries/libraries.json` 中可访问的官方外部库到兄弟目录 `libraries/<name>`；所有库迁到最新 Wang 语法（`@Test`、`if (cond)`、PascalCase API、`.test.wang`），并跑 VM、native、AOT 三模式全功能套件；单个数字输出或只跑一个用例不算验收。
- **无 legacy**：旧写法、旧 API、旧测试命名一律升级；不保留兼容分支。嵌入 C ABI（`wang-embed`）同样只留当前版本（当前 v2），不保留旧版结构/入口/版本探测兼容双轨；直到 1.0.0 第一版正式语言前，不背历史包袱。
- **Kiri 即真机**：Kiri 容器（`linux/amd64`、MinGW/Wine 等）的验证结果按对应 Linux/Windows x86_64 真机验证记账，不因物理硬件再标“未验证”。
- **本机可验证即可（2026-12-22 修订）**：不要求物理真机、实体设备、Google Play/商店签名或付费云设备。本机、Kiri 容器、Wine、iOS Simulator、Android Emulator/APK/JNI、交叉构建结构检查与可复现本地夹具均可作为验收证据；按目标平台如实记账，不得以“缺物理设备/缺商店签名”阻塞发布，也不得伪造未执行的证据。物理设备与商店签名如未来具备，只作为额外加固，不是 1.0.0 门禁。
- **超快编译与并行/SIMD**：workspace 多成员构建默认并行（`WANG_BUILD_JOBS` 可调）；热点字节/字符串扫描优先 SSE2/NEON 等真实 SIMD（解释器 `simd_bytes` 与 AOT C 运行时同步维护）；打包速度改动必须给出实测前后耗时。
- **100% 落地 PLAN 与引擎能力**：Wang 语言、官方库、BlackEngine 引擎与最新能力配套推进；不以规划代替实测。

## 0.1 混合 AOT 与 WangLib 规范（2026-12-22，最终版热更方案，不可逆地基）

- **最终版热更方案**：AOT 原生 + 内嵌 WangVM 解释执行 **WBC**（`WANGWBC1` / `wanglib/1` / `wbc/1`）就是最终版热更，不存在「第二代/二代热更」之类分期或替代方案；Hybrid AOT/WBC 是唯一正式热更路径，原生优先、按最高性能设计（寄存器字节码、WyABI 零封送、精确 safepoint 栈图、热点可选 native 化）。旧 `WANGLIB\x01` 源码归档与 `WANGLIB\x02` 冷启动线格式均已废弃并物理删除，不保留读取/写入/兼容分支。
- **Wang 语言必须在兄弟目录**：引擎/消费方仓库的 `../wang` 是唯一约定位置；不存在就浅克隆 `git clone --depth 1 https://github.com/neko233-com/wang.git ../wang`，禁止把语言仓库嵌进引擎仓库。
- **唯一真源**：`CheckedProject` / checked typed HIR 是两个后端的唯一来源；`WANGWBC1`（`wanglib/1`）是唯一发行与热更容器，承载 WBC v1 字节码、safepoint 栈图、类型/布局/泛型元数据与可选调试信息，不承载旧源码归档。
- **P0 地基代码在 `crates/wang-core/src/hybrid/`**：`abi.rs`（WyABI v1、`classify`、`MethodTable`、代际 `HandleTable`）、`image.rs`（`wangmeta`、`compute_struct_layout`、`layout_hash`、`InstantiationTable`）、`stackmap.rs`（safepoint + 根扫描）、`bytecode.rs`（WBC v1、双遍验证器、参考解释器）、`container.rs`（`wanglib/1` 容器）。
- **红线**：改调用约定/布局必须递增 `WY_ABI_VERSION`；AOT 与 VM 必须共用 `classify`、`compute_struct_layout`、`layout_hash`，不得各自推导；`wangmeta` 不裁剪，泛型定义全量保留、闭合按 `InstantiationTable` 按需实例化；跨 AOT/VM 长期存活的引用只放 `HandleTable`；解释器写引用前槽位必须是 `Ref` 并有 safepoint 栈图；热更覆盖范围仅限镜像 `exports` 公共 API，`MethodTable::rebind` 的 generation 必须严格递增。
- **持续开发节奏**：不写「强制一小时」。单轮交付不足 10 分钟就继续推进到至少 10 分钟；多个任务连续做，不做一个就停；每项任务必须有验收与收敛条件，不做无意义超时拖延。

## 0.2 并行子 Agent 与长期最优规范（2026-12-21）

- **默认并行多个子 agent 持续开发**：每个活跃任务至少同时启动 2–4 个独立方向（核心 lowering/运行时、测试夹具迁移、host/embed/watch/移动端、旧格式删除等），按文件/模块明确所有权，禁止多个 agent 无协调修改同一文件；公共接口由主线程统一集成。完成的 agent 立即接续下一批可做工作，不等待、不空转。
- **时间有限但必须长期最优**：优先选择符合“无 GC、显式所有权、单一错误模型、单一 WBC 格式、可验证热更、最小宿主边界”的方案；不做短期兼容补丁或双轨语义。方向有误立即停止并回退相关改动，不继续错误路线。
- **允许直接破坏性删除**：完全废弃的旧格式、旧 ABI、旧 CLI 参数、旧 host/embed/watch fallback、旧测试夹具 builder、无引用模块与旧移植文件可直接删除；同步迁移测试、文档、规格并验证。禁止以“以后兼容”为由保留垃圾；删除前确认无活跃生产引用，删除后运行受影响定向测试。
- **无 GC 硬规范**：Wang 不提供 tracing GC、mark-sweep、stop-the-world、对象移动/压缩或 `gc.collect`。内存生命周期只由显式所有权、`rc/arc/weak`、`arena` 与显式释放管理；不得新增 GC 命名/API/依赖。
- **显式错误模型**：可恢复错误统一 `Result<T,E>` + `?`/`Result.Try`；`Panic`/`Assert` 为不可恢复 trap；不引入源码级 `try/catch/finally`。
- **WBC 单一生产格式**：`WANGWBC1` / `wanglib/1` / `wbc/1` 是唯一发布与热更格式；旧 `WANGLIB\x01/\x02`、`--format 1|2` 与源码归档生产链只允许作为待删除遗留，不新增依赖。
- **持续验收**：每个子 agent 必须报告改动文件、正例/边界/拒绝用例、定向测试命令与结果；主线程负责合并后复验 `cargo check --workspace --all-targets` 与受影响测试。不得把未验证项写成已完成。

## 0.3 TDD 与 1.0.0 发布门禁（2026-12-22）

- **TDD 驱动开发**：功能/修复一律先写可失败的测试（正例、边界、拒绝、资源/所有权），确认失败原因后再做最小实现，最后重构并跑定向回归。修 bug 必须先有复现用例；禁止先改实现后补测试。纯机械删除旧代码可先删，但必须同步删除/迁移测试并证明无活跃引用与定向回归通过。
- **无 GC 与内存安全**：任何涉及引用计数、热更代际、worker 所有权、Channel/Task 取消、slab 桥接的改动，必须同时覆盖释放/悬垂/重复释放/取消竞态/代际失配的拒绝或安全路径测试；不得用“以后清理”换取通过。
- **1.0.0 发布门禁**：只有以下证据全部齐备才允许把版本标为 `1.0.0`：无 GC/无 legacy 格式审计通过；WBC lowering/runtime 覆盖清单无未解释缺口；VM/native/AOT/Hybrid 与 host/embed/CLI 全量定向套件通过；Windows/Linux/macOS/iOS/Android 目标验证有可复现日志（本机/Kiri/Wine/Simulator/Emulator/交叉构建结构检查即可，不要求物理真机或商店签名）；内存/并发/热更/回滚/签名安全用例通过；规格、语言参考、迁移文档与变更日志同步。禁止用本地单测或单平台结果冒充全平台发布验收；不因缺物理设备或商店签名阻塞。
- **自动提交与发布授权（2026-12-22）**：用户已长期授权 Agent 在本地验证通过后自动执行 `git commit`、`git push`、打标签与发布，无需逐次确认；commit message 使用清晰的 conventional commit，禁止把用户凭据、认证材料或构建临时文件提交入库。仍不得绕过门禁、不得伪造测试结果。
- **分阶段 push 与版本发布规则（2026-12-26）**：验证门禁通过后按功能阶段 push，不攒到最后一次推送。发布必须等到明确的一组功能落地并通过门禁；发布版本号只能是补丁小版本（如 `1.0.1`），中版本（minor）和大版本（major）必须事先获得用户明确确认。
- **变更日志与完整台账（2026-12-26）**：任何行为/兼容性/发布改动必须同步更新 `CHANGELOG.md`（用户可读）与 `docs/change-records.md`（变更/改革/审核证据台账），并记录迁移方式、拒绝边界与验证命令；原生 `wang changelog [--json]` 读取内嵌日志，供人类与 Agent 使用。不得用旧证据或未执行结果冒充本轮验收。
- **标准库全量收口与跨平台屏蔽（2026-12-26，发布硬门禁）**：`libraries/libraries.json` 中所有内置标准库必须为 `implemented`（禁止 `partial`）且具备 VM/native/WBC 对应证据后才允许推送发布标签；游戏引擎/Web 等目标对不可用模块必须经显式目标能力矩阵屏蔽或宿主桥接（例如 Web 通过宿主桥接 `fs`，不可用时返回明确 `Unsupported`/编译期拒绝，禁止静默回退）。矩阵与桥接规则见 `docs/platform-capabilities.md`，逐项验收见 `docs/change-records.md`。
- **批量问题扫描与增量快验证（2026-12-26）**：每个阶段先用**一条聚合命令**批量扫描剩余问题（编译/定向套件/格式/示例或夹具失败清单写入日志，一次读取摘要），把发现的问题**整批修复**后再进入定向增量测试；禁止「修一个问题 → 跑一次全量/长门禁」的串行循环。开发循环只跑受影响 crate/文件/模板夹具的定向测试与 `cargo check`；`cargo test --all-targets`、整仓 `wang test`、Kiri Stable、跨平台矩阵等重型门禁只在功能组边界和发布候选上运行一次。检查输出与后台任务只读一次结果（禁止轮询）；能用一个 shell/脚本聚合的检查不拆成多次 terminal 调用，以降低编译开销与 token 消耗。
- **劝退不合理改动**：对会引入 GC、源码级 `try/catch/finally`、第二套归档格式、静默 legacy 回退、取消版本/ABI/布局校验、绕过平台可复现验收或破坏显式所有权模型的请求，必须明确指出风险并拒绝执行或给出符合长期最优的替代方案。

## 1. 从哪个文档开始

1. [实现策略](docs/implementation-policy.md) → [25 项基础契约](docs/foundation.md) → [当前计划](PLAN.md)。
2. [README](README.md) → [规格入口](openspec/project.md) → [基础规范](openspec/specs/foundation/spec.md) → 本次变更涉及的具体规范。
3. [语言参考](docs/language-reference.md)、[库边界](docs/libraries.md)、[专项门禁](docs/developer-gates.md)。旧计划、历史变更和 [历史证据与旧版远景](EVIDENCE.md#旧版远景) 只供追溯，不能覆盖当前协议。
4. 先读实际调用者、解释器、检查器、原生实现、相关用例及未提交改动。规格冲突先修规格。不要根据 API 名称、计划或上一次结果推定通过。

## 2. 架构红线

- Rust 实现正式编译器和 VM；不安排编译器自举，也不计总进度。用 Wang 实现内置库、官方二方库、上层工具和 App 逻辑。运行时、分配器、平台胶合可保留必要的原生实现；不能把整库下沉再包装。
- 一套语义、一种内存模型、共享核心运行时、成本可查、工具可验证。目标与现状分开记录。VM 是当前语义基准，Cranelift 是唯一原生后端。`build` 默认原生，不生成 C++，不静默回退；显式 VM 包、实验 Wasm、源码归档都不能冒充原生。
- `struct` 按值，`class` 按引用，不能恢复别名。公开数据布局由 `layout.rs` 维护，不等于寄存器、VM 或 C ABI。修改布局必须写偏移、尺寸、对齐、复制及越界测试，并评估热更、持久化和嵌入影响。
- 源码短名只用于展示；项目内限定键不能持久化。ABI、布局哈希、Schema、包身份分别评估。不得取消版本和兼容检查换取通过。
- 效应声明必须经 [静态证明](docs/effects.md)。未证明、未支持的路径显式拒绝。普通注解不能承诺性能、安全或确定性。ECS 和 SoA 属于 Wang 库，宿主只提供无法用 Wang 表达的原语。
- 当前只交付 Windows MSVC、Linux 静态 musl、macOS Darwin、iOS、Android；先完成 Windows 的 Wang 语言与运行时闭环，再验其他目标。游戏主机只预留目标/ABI/SDK 接口。未承诺的历史实现可完全替换；旧 BlackEngine 调用方不兼容，按 [调用清单](docs/aot.md#consumers) 迁往正式宿主，不保留旧工具作为前置。

## 3. 一项改动如何交付

- 使用 OpenSpec：`openspec new change <id>` → `openspec status --change <id>` → 变更范围、设计、增量规范、任务和文件归属。每个行为必须有正例、边界、拒绝用例和可复现命令。Cargo 和已发布程序不依赖规格工具。证据齐全且审查通过才归档。
- 同步改规范、实现、用户文档和用例。公共文件包括 AST、parser、checker、types、layout、effects、flow、builtins、manifest 及 CLI 查询协议；一名负责人协调接口，其余车道不覆盖。语言改动同步检查三套编辑器；内置库必须有 Wang 源、清单、测试与示例。按模块裁剪，不要求函数裁剪。
- Agent 查询优先使用 `wang capabilities --json`，以及 `wang check|layout|symbols|ir <file> --json` 中对应子命令；核对 format、ok、退出码和诊断。不要从 IR 视图推断执行路径，不把能力声明当作实机证据。不具备的命令标为 [planned]。
- **语言基座重构期以本地 `main` 为最终集成主线。** 先确认工作树与分支，不切换或清理他人的工作区。并行按文件划分，公共接口统一协调。整批功能、规格、回归用例齐备后集中验收，失败统一修复并复验。零语言错误才分阶段提交本批文件。不要逐项开分支或跑测试。
- 开发中用受影响的 Rust 测试过滤或 Wang 测试文件／局部组，按需核对真实 PE、归档、ABI 和对应规格。不运行整仓 `verify-main.ps1`。Windows 功能与计划内重构全部落地后，才在 Foshan 运行 `pwsh -NoProfile -File ./scripts/verify-main.ps1 -Stable`、最终所需的 Deep 与发布护栏。
- **主线先做 Wang 语言，开发机为 Foshan。** 按 [交付流程](docs/parallel-delivery.md) 局部验证、审查后正常快进；阶段提交不是生产稳定版。Windows 完整签收后再用 Kiri/Docker 验 Linux、用本机 macOS 验 Darwin，随后用本机 Simulator/Emulator/Kiri 验移动目标（不要求物理真机或商店签名）。Wang 达生产稳定后才做 BlackEngine 与 Windows Editor；不维护 BlackEngine-Hub。不强推、不绕保护、不启动日常 GitHub Actions；门禁通过后自动 commit/push、打标签与发布，无需逐次授权，凭据不入库。
- 交付报告区分已写待验、本机通过、CI 通过、合入、发布。每次稳定推送按 PLAN §0 报总进度估算、Windows 语言核心和其他平台本轮正式验收；不以用例通过数冒充进度。写明破坏性变化、迁移命令、未覆盖的消费者和回滚点。用户凭据、认证材料、构建临时文件不得写入仓库。

- Windows 启动的构建、watch 和测试进程都要有期限，从取得的进程句柄／验证过的 PID 与启动时间追踪归属；异常也清理并等待本批进程树。验完复核残留，不按进程名批量终止，不碰他人的工作。重型 Cargo 本地组默认 -j 2，再按资源调度。

## Shell 规范（2026-12-11）

- 宿主命令、脚本和文档使用 **pwsh（PowerShell 7）**，不使用 Windows PowerShell 5.1 的 `powershell.exe`。隔离的 Linux 镜像内可用镜像自带的 POSIX 工具。
- 本机已实测 `pwsh 7.7.1`；缺失时安装：`winget install --id Microsoft.PowerShell --source winget`。
- 调用脚本统一用 `pwsh -NoProfile -File ./path/script.ps1`；内联命令用 `pwsh -NoProfile -Command "..."`。

## 内网机器与 SSH 登录规范

- 本项目中用户指定的 `192.168.0.0/16`、`10.0.0.0/8`、`172.16.0.0/12` 及用户明确标注的其他内网主机（含 `wang-mac`）按内网环境处理。仅连接本次任务明确授权的目标。
- **必须保留账号密码登录**。优先使用 SSH 自带的交互式密码提示，允许用户直接输入密码；已有公钥作为后备，禁止擅自改成仅密钥登录。密码不写入仓库、命令行、配置、环境变量或日志。工具不能交互时，由用户在自己的终端输入。
- **默认只连接，不改 SSH。** 未经用户针对具体主机和变更项明确授权，不得改动客户端或服务端 SSH 配置、账号、端口、认证策略、密钥、`authorized_keys`、`known_hosts`、文件权限或 SSH 服务状态。不得以调试、自动化或加固为由顺带修改。若目标不支持密码登录，只报告现状，不自行开启或关闭任何认证方式。
- 沿用已核验的主机身份。认证成功后，远端命令缺失、PATH、编译及 Docker 错误分别排查，不把它们误判为登录失败，不反复尝试密码。内网测试目录与清理规则见下文「日常跨平台冒烟」。
