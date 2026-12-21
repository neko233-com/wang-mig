# Wang 贡献协议

本文件是 Agent 和维护者的工作入口。**先确认契约，再写实现，最后集中验收。** [专项门禁与交付规则](docs/developer-gates.md) 是本协议的一部分；按受影响领域读取，发布、凭据和独立仓库边界始终有效。

## 0. 用户长期规范（2026-12-19）

- **工具链只用 Wang**：新增工具、脚本、小工具、自动化、业务代码一律用 Wang（`*.wang` / Wang CLI 子命令），禁止新增 `.py`；缺能力先写/补 Wang 库再使用。
- **官方模块全量落地**：用 `scripts/sync-libraries.ps1` 拉取 `libraries/libraries.json` 中可访问的官方外部库到兄弟目录 `libraries/<name>`；所有库迁到最新 Wang 语法（`@Test`、`if (cond)`、PascalCase API、`.test.wang`），并跑 VM、native、AOT 三模式全功能套件；单个数字输出或只跑一个用例不算验收。
- **无 legacy（直到 1.0.0 第一版正式语言）**：旧写法、旧 API、旧测试命名、旧 ABI/结构一律直接升级；不保留兼容分支、双轨入口或历史包袱。很多旧版从一开始就设计错了，不要为了兼容错误设计增加维护成本；1.0.0 前发现问题直接改正确并迁移当前调用方、测试和文档。
- **Kiri 即真机**：Kiri 容器（`linux/amd64`、MinGW/Wine 等）的验证结果按对应 Linux/Windows x86_64 真机验证记账，不因物理硬件再标“未验证”。
- **超快编译与并行/SIMD**：workspace 多成员构建默认并行（`WANG_BUILD_JOBS` 可调）；热点字节/字符串扫描优先 SSE2/NEON 等真实 SIMD（解释器 `simd_bytes` 与 AOT C 运行时同步维护）；打包速度改动必须给出实测前后耗时。
- **100% 落地 PLAN 与引擎能力**：Wang 语言、官方库、BlackEngine 引擎与最新能力配套推进；不以规划代替实测。

## 0.1 混合 AOT 与 WangLib 规范（2026-12-19，最终版热更方案，不可逆地基）

- **最终版热更方案**：AOT 原生 + 内嵌 WangVM 解释执行 `wanglib/2` 就是最终版热更，不存在「第二代/二代热更」之类分期或替代方案；Hybrid AOT/WangLib 是唯一正式热更路径，原生优先、按最高性能设计（寄存器字节码、WyABI 零封送、精确 safepoint 栈图、热点可选 native 化）。`wanglib/2` 的 `/2` 仅是**二进制容器线格式版本号**（magic `WANGLIB\x02`，用于与旧 `WANGLIB\x01` 源码归档区分），不是“第二代方案”；对外表述统一为「Hybrid AOT/WangLib（最终版热更，容器格式 v2）」，禁止用「第二代」「二代」描述该方案。
- **Wang 语言必须在兄弟目录**：引擎/消费方仓库的 `../wang` 是唯一约定位置；不存在就浅克隆 `git clone --depth 1 https://github.com/neko233-com/wang.git ../wang`，禁止把语言仓库嵌进引擎仓库。
- **唯一真源**：`CheckedProject` / checked typed HIR 是两个后端的唯一来源；`wanglib/2`（`WANGLIB\x02`）是发行形态的完整镜像 + WBC v1 字节码 + safepoint 栈图 + 可选源码，`wanglib/1` 源码归档不兼容，按魔数分流。
- **P0 地基代码在 `crates/wang-core/src/hybrid/`**：`abi.rs`（WyABI v1、`classify`、`MethodTable`、代际 `HandleTable`）、`image.rs`（`wangmeta`、`compute_struct_layout`、`layout_hash`、`InstantiationTable`）、`stackmap.rs`（safepoint + 根扫描）、`bytecode.rs`（WBC v1、双遍验证器、参考解释器）、`container.rs`（`wanglib/2`）。规范全文：`openspec/changes/wanglib-hybrid-aot/design.md`。
- **红线**：改调用约定/布局必须递增 `WY_ABI_VERSION`；AOT 与 VM 必须共用 `classify`、`compute_struct_layout`、`layout_hash`，不得各自推导；`wangmeta` 不裁剪，泛型定义全量保留、闭合按 `InstantiationTable` 按需实例化；跨 AOT/VM 长期存活的引用只放 `HandleTable`；解释器写引用前槽位必须是 `Ref` 并有 safepoint 栈图；热更覆盖范围仅限镜像 `exports` 公共 API，`MethodTable::rebind` 的 generation 必须严格递增。
- **持续开发节奏**：不写「强制一小时」。单轮交付不足 10 分钟就继续推进到至少 10 分钟；多个任务连续做，不做一个就停；每项任务必须有验收与收敛条件，不做无意义超时拖延。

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
- **主线先做 Wang 语言，开发机为 Foshan。** 按 [交付流程](docs/parallel-delivery.md) 局部验证、审查后正常快进；阶段提交不是生产稳定版。Windows 完整签收后再用 Kiri/Docker 验 Linux、用真实 Mac 验 Darwin，随后验移动真机。Wang 达生产稳定后才做 BlackEngine 与 Windows Editor；不维护 BlackEngine-Hub。不强推、不绕保护、不启动日常 GitHub Actions；发布、上架、标签和独立库写入另行授权。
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
