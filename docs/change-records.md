# Wang 语言变更、改革与审核记录

本台账是 Wang 语言的**完整治理记录入口**：记录发布了什么、改了什么行为、为什么改、是否破坏兼容、如何迁移、用什么测试/审计证据验收、发布状态如何。用户可读的发布说明在 [CHANGELOG.md](../CHANGELOG.md)；规格在 [openspec/](../openspec/)；历史证据在 [EVIDENCE.md](../EVIDENCE.md)。

## 1. 维护规则

- 任何语言行为、运行时、AOT/WBC、工具链、内置库、包管理、编辑器插件或发布流程改动，必须在同一批提交中更新本文件与 `CHANGELOG.md`，并补齐对应 `openspec/specs/`、`docs/` 与测试用例。
- 破坏性变化必须写清“旧行为 → 新行为 → 迁移命令/替代写法 → 拒绝边界”，不得保留静默兼容双轨。
- 审计记录必须包含：日期、范围/提交、命令或夹具、通过/失败/跳过/unsupported 数、证据路径、未覆盖项。不得把单平台结果写成全平台结论，不得把 `planned`/`partial` 写成已实现。
- 发布版本号只允许补丁小版本（`1.0.x`）自动推进；中版本与大版本必须用户事先确认。标签必须与 `Cargo.toml` 版本、`CHANGELOG.md` 当前节、Release 资产一致。
- 历史边界：`v0.1.0..v1.0.0` 的 3723 个提交与 456 份 OpenSpec 验证/验证记录作为 1.0 基座归档在 Git 与 [EVIDENCE.md](../EVIDENCE.md) / `openspec/changes/*`；从 `1.0.0` 起的每次发布和每个可观察改动逐项登记在本文件。所有提交的权威完整列表始终是 `git log`（可用 `git log --reverse v1.0.0..` 导出）。

## 2. 发布台账

| 版本 | 日期 | 标签 | 状态 | 说明 / 证据 |
|---|---|---|---|---|
| `0.1.0` | 2026-12-06 | `v0.1.0` | 已发布 | 初始公开版本；后续 1.0 基座历史见 `EVIDENCE.md` |
| `1.0.0` | 2026-12-22 | `v1.0.0` | 已发布 | 首个正式 1.0 线；发布与本地 macOS 打包证据见 `EVIDENCE.md` |
| `1.0.1` | 2026-12-26 | `v1.0.1`（`adba18a3`） | **已打标签，未发布资产** | Kiri Stable 在 `adba18a3` 通过，但 Release workflow `51922865510` 的 `editors / packages` 在 `wasm32-unknown-unknown` 编译失败，无任何 release 资产；`1.0.2` 修复并取代 |
| `1.0.2` | 2026-12-26 | `v1.0.2`（`8a05566f`） | 已发布 | Release 工作流 `51935460200` 全绿（6 目标构建 + Draft Release）；15 个资产，SHA256SUMS 校验全部 OK；macOS arm64 与 Kiri Linux x64 资产实跑 `wang 1.0.2`/`Hello.wang` 通过；`site/releases.json` 已同步 |
| `1.0.3` | 2026-12-26 | `v1.0.3`（`f203d059`） | 已发布 | Release 工作流 `51944729907` 全绿（6 目标构建 + Draft Release）；15 个资产，SHA256SUMS 14/14 OK；macOS arm64 与 Kiri Linux x64 资产实跑 `wang 1.0.3`/`Hello.wang` 通过；`site/releases.json` 已同步；Kiri Stable 在 `1bed9f49` 56875/2 skipped/native 56875 0 unsupported |
| `1.0.4` | 2026-12-26 | `v1.0.4`（`91b3d877`） | 已发布 | Release 工作流 `51953233589` 全绿（6 目标构建 + Draft Release）；15 个资产，SHA256SUMS 14/14 OK；macOS arm64 与 Kiri Linux x64 资产实跑 `wang 1.0.4`/`Hello.wang` 通过；`site/releases.json` 已同步；Kiri Stable 在 `77c0adf8` 56877/2 skipped/native 56877 0 unsupported |
| `1.0.5` | 2026-12-26 | `v1.0.5`（待发布） | 门禁通过，待发布 | 本地 `fast-check -Batch` 6/6；Kiri Stable 在 `9c17f21f` 通过（VM 串行/并行 56878 passed/2 skipped、native 56878 passed/0 unsupported、matched true）；含载荷枚举窄宽度、WBC 归一化/图像校验与 WBC Arc 计数测试范围修复 |

## 3. 改革记录（不可逆地基）

| 编号 | 改革 | 决策与原因 | 兼容/迁移 | 证据 |
|---|---|---|---|---|
| R-01 | Go 风格类型全称 + `;` 字段分隔符 | 可读性与新人可预测性优先；禁用 `i32`/`i64`/`f64` 等短名与其它字段分隔符 | 破坏性；按语言参考改写全称与 `;`，无兼容层 | `docs/language-reference.md`、`docs/foundation.md`、`v1.0.0` |
| R-02 | 无 tracing GC，显式所有权 | 稳定低延迟与可预测内存；只用 `rc`/`arc`/`weak`/`arena` 与显式释放 | 不提供 `gc.collect`/收集器；环引用为设计内需 `weak` 断环 | `openspec/specs/gc-memory/spec.md`、`docs/ownership.md` |
| R-03 | 单一生产/热更格式 `WANGWBC1` | 统一 AOT+WBC 混合热更真源；物理删除旧 `WANGLIB\x01/\x02` 与 `--format` | 旧归档直接拒绝，无读取兼容 | `docs/hot-reload.md`、`docs/wbc-full-runtime-target.md`、`tests` |
| R-04 | 显式错误模型 | 可恢复错误统一 `Result<T,E>` + `?`/`Result.Try`；`Panic`/`Assert` 为 trap；禁止源码级 `try/catch/finally` | 新增代码按 Result 编写 | `docs/foundation.md`、`openspec/specs/` |
| R-05 | 值 `struct` / 引用 `class`、公开布局单一真源 | 值语义与引用语义不得混用；`layout.rs` 维护公开数据布局 | 不支持的布局显式拒绝，不猜测 ABI | `docs/foundation.md`、`docs/layout` 相关规格 |
| R-06 | Linux glibc `dlopen` 动态链接 | 防止静态 glibc 再加载第二份 libc 导致 SIGSEGV；musl/纯 glibc 保持静态 | 平台打包策略按是否引用 `dlopen`/`wang_ptr_resolve` 区分 | `bd2822e5`、`docs/developer-gates.md` |
| R-07 | 分阶段 push + 补丁版本发布门禁 | 功能组边界推送；仅补丁自动发布，中/大版本需确认；验证通过后自动 commit/push/tag/release | 流程规范，不改变语言语义 | `AGENTS.md`、`docs/developer-gates.md`、`75730739` |
| R-08 | 批量扫描 + 增量快验证 | 一条聚合命令扫描问题并整批修复，重型门禁只在阶段/发布边界运行；避免轮询后台任务 | 流程规范；新脚本 `scripts/fast-check.ps1` | `cdb37437`、`898e4cb8`、`docs/developer-gates.md` |
| R-09 | 变更日志 + 变更/审核台账 + 原生 `wang changelog` | 稳定性依赖可追溯记录；人类读 `CHANGELOG.md`，Agent 用 `wang changelog --json`，审计证据统一登记 | 新增原生只读命令与文档约束；不改变既有指令语义 | `CHANGELOG.md`、本文件、`crates/wang-cli/src/changelog.rs`、`docs/language-reference.md` |
| R-10 | OpenIDEA 插件独立仓库与主仓子模块引用 | 插件独立发布/迭代，主仓通过 `.gitmodules` 锁定提交；OpenIDEA 市场通过社区注册表签名收录 | 插件仓库 `../wang-openidea` ↔ `editors/openidea` 子模块；市场需账号与签名 | `.gitmodules`、`editors/README.md`、`docs/openidea-marketplace.md` |
| R-11 | OpenIDEA 插件 WebAssembly 由 Wang 编写（目标） | 当前 Wang Wasm 仅支持实验性解释器 bundle，不含 WIT 组件导入/导出后端；暂由 Rust WIT 胶水承载并共享 `wang-core` 语义 | **[blocked，待编译器能力]**；不得宣称已由 Wang 编译为 Wasm 组件 | `docs/openidea-marketplace.md` §6、`PLAN.md`、`docs/wasm.md` |
| R-12 | 内置标准库全量非 partial + 平台屏蔽/桥接 | 游戏引擎跨平台要求标准库不残缺；Web/引擎目标通过显式能力矩阵屏蔽或宿主桥接（如 Web `fs` 桥接），不可用即显式拒绝 | 发布硬门禁：34 项全部 `implemented` 且逐项有 VM/native/WBC 证据前禁止发布；详见 [平台能力矩阵](platform-capabilities.md) | `libraries/libraries.json`、`docs/platform-capabilities.md`、各 `docs/<pkg>.md` 与台账 §5 |

## 4. 变更记录

### 4.1 `1.0.5`（2026-12-26，补丁候选）

| ID | 类型 | 范围 | 变更 | 兼容/迁移 | 验证与证据 |
|---|---|---|---|---|---|
| CR-1.0.5-01 | Feature | 命名载荷枚举 | 载荷 lane 扩展到 `int8`/`int16`/`uint8`/`uint16`（保留 bool/int32/uint32），构造与模式绑定检查/恢复精确宽度；64 位、浮点、字符串仍拒绝；VM/WBC/AOT 对拍 | 纯新增可表示类型；既有载荷枚举不变；不扩 ABI/布局 | `tests/PayloadEnumWidths.test.wang` VM/native 1/1、`wbc_payload_enum_widths` 1/1、`crates/wang-core/tests/payload_enums.rs` 5/5、`docs/language-reference.md` §4.7 |
| CR-1.0.5-02 | Fix | WBC 图像/字节码 | WBC `PayloadExtract` 对窄有符号/无符号 lane 归一化，修复 WBC 读出 `128/32768` 与 VM/AOT `-128/-32768` 不一致；`WangImage::validate` 拒绝重复导出名、重复字段名与缺失 interface TypeHandle | 修复窄载荷错误值；畸形元数据此前可加载，现在显式拒绝；合法旧归档不变 | `crates/wang-core/src/hybrid/lower.rs`、`crates/wang-core/src/hybrid/image.rs`、`cargo test -p wang-core --lib hybrid::image::tests` 7/7、`cargo test -p wang-core --lib` 486 passed |
| CR-1.0.5-04 | Test/Fix | WBC 并发测试 | `wbc_ownership` 的 OwnershipArc `main_count` 范围从 1..=16 放宽为 1..=8009（覆盖 8×1000 在途循环 clone + 8 capture + base），保留确定性字段与数值范围验证 | 仅测试夹具；不改变 Arc 语义 | `crates/wang-cli/tests/wbc_ownership.rs`；Kiri Linux x86_64 复验 |
| CR-1.0.5-03 | Release/Docs | 版本同步 | Cargo workspace/lock、AOT 运行时版本常量、`RuntimeInfo`、README/README-cn/i18n/install/OpenIDEA 指引与语言参考同步到 `1.0.5`；重建 Win64 `runtime-types-x64-windows.obj` | 仅版本标识与文档 | `Cargo.toml`、`Cargo.lock`、`crates/wang-aot/src/{posix_os.inc,runtime_types.c}`、`crates/wang-aot/assets/runtime-types-x64-windows.obj`、`tests/RuntimeInfo.test.wang` |

### 4.2 `1.0.4`（2026-12-26，补丁）

| ID | 类型 | 范围 | 变更 | 兼容/迁移 | 验证与证据 |
|---|---|---|---|---|---|
| CR-1.0.4-01 | Feature | Option 组合子 | 新增 `Option.Filter(value, predicate)`：仅 `Some` 调用具名同步 bool 谓词；真保留原载荷 `Some`，假返回 `None`，`None` 短路；VM/WBC/native AOT 共用受检 IR，错误操作数/回调签名检查期拒绝 | 纯新增 API；既有构造/匹配/组合子不变；owned/匿名闭包载荷仍未开放 | `tests/OptionCombinators.test.wang` VM 6/6 + native 6/6、`crates/wang-core/tests/option_combinators.rs` 2/2、`crates/wang-cli/tests/wbc_option_combinators.rs` 1/1、`docs/language-reference.md` §7.8 |
| CR-1.0.4-02 | Fix | WBC 加载安全 | `LoadedLib::from_image` 强制真实 safepoint（跨边界调用/抛出/任务启动/异常处理器入口与清理 PC）与栈图集合精确相等，缺失/多余/重复/非 safepoint 拒绝；校验 catch 类型在镜像类型表；校验 WBC program 异常/resume 表 PC/寄存器边界与 exception_table 下标 | 拒绝此前可装载的不完整/越界镜像；合法镜像/归档格式不变，无迁移 | `cargo test -p wang-core --lib hybrid::` 170/170（含 `malformed_stackmaps`、`program_section` 新增拒绝断言）；WBC CLI 9 套件全绿 |
| CR-1.0.4-04 | Fix | WBC/VM/AOT 求值顺序 | `Result.UnwrapOr`/`Result.ErrorOr`/`Option.UnwrapOr` 的 fallback 参数在 WBC 寄存器 lowering 中 eager 求值（receiver 后 fallback），与 AST VM/AOT 一致；`Option.OrElse` 仍是仅 `None` 调用回调 | 修复此前 WBC 在 Some/Ok 时跳过 fallback 副作用/求值的可观察分歧；OrElse 惰性API保持 | 新增 `unwrap_or_evaluates_fallback_eagerly_in_argument_order`（VM/WBC/native 6/6）；`wbc_option_combinators` 1/1；`crates/wang-core/src/ir/register/lower.rs` |
| CR-1.0.4-03 | Release/Docs | 版本同步 | Cargo workspace/lock、AOT 运行时版本常量、`RuntimeInfo`、README/README-cn/i18n/install/OpenIDEA 指引、语言参考与 WBC 文档同步到 `1.0.4`；重建 Win64 `runtime-types-x64-windows.obj` | 仅版本标识与文档；无运行时行为变更 | `Cargo.toml`、`Cargo.lock`、`crates/wang-aot/src/{posix_os.inc,runtime_types.c}`、`crates/wang-aot/assets/runtime-types-x64-windows.obj`、`tests/RuntimeInfo.test.wang` |

### 4.3 `1.0.3`（2026-12-26，补丁）

| ID | 类型 | 范围 | 变更 | 兼容/迁移 | 验证与证据 |
|---|---|---|---|---|---|
| CR-1.0.3-01 | Feature | Option 语义 | 新增标量 `Option.IsSome`/`IsNone`/`UnwrapOr` 与 `Map`/`AndThen`/`OrElse` 具名同步函数回调组合子；VM、WBC、native AOT 共用寄存器 IR，不增加堆包装；错误操作数/回调/布局检查期拒绝 | 纯新增 API；既有 Option 构造/匹配/相等不变；owned string/bytes、匿名闭包仍拒绝/未实现 | `tests/OptionCombinators.test.wang`（VM 4/4、native 4/4）、`crates/wang-core/tests/option_combinators.rs` 2/2、`crates/wang-cli/tests/wbc_option_combinators.rs` 1/1、`docs/language-reference.md` §7.8 |
| CR-1.0.3-02 | Feature | 持久身份/WBC | `wang stable-symbols --json` 新增 `schemas`（`wsch1:`/`wfld1:`，包 namespace + 契约域 + 显式 schema id + 数字字段 id；跨版本/改名/重排稳定，墓碑不复用）；WBC 可选 section 13 嵌入同源身份并在 `Lib2Image::decode` 校验后暴露 `schema_identities` | 既有 `symbols` 输出与旧归档无需改动；无 `stable_id` 不写 section 13；不自动执行迁移链 | `crates/wang-cli/tests/stable_symbols.rs` 5/5、`crates/wang-core/tests/wbc_schema_identity.rs` 2/2、`hybrid::container::tests::identity_section_roundtrips_and_rejects_invalid_entries` 1/1、`f4_stable_field_ids` 4/4、`docs/stable-symbols.md` |
| CR-1.0.3-03 | Release/Docs | 版本同步 | Cargo workspace/lock、AOT 运行时版本常量、`RuntimeInfo` 测试、README/README-cn/i18n/install/OpenIDEA 指引与语言参考版本标记更新到 `1.0.3`；重建 Win64 `runtime-types-x64-windows.obj` | 仅版本标识；运行时行为不变 | `Cargo.toml`、`Cargo.lock`、`crates/wang-aot/src/{posix_os.inc,runtime_types.c}`、`crates/wang-aot/assets/runtime-types-x64-windows.obj`、`tests/RuntimeInfo.test.wang` |

### 4.4 `1.0.2`（2026-12-26，补丁）

| ID | 类型 | 范围 | 变更 | 兼容/迁移 | 验证与证据 |
|---|---|---|---|---|---|
| CR-1.0.2-01 | Feature | 工具链/Agent | 新增 `wang changelog [--version] [--all] [--json]`，嵌入 `CHANGELOG.md` 解析为 `wang-changelog/1`；默认人类可读、JSON 结构化；未知版本非零退出 | 向后兼容新增命令 | `crates/wang-cli/src/changelog.rs`、`crates/wang-cli/tests/changelog.rs`、`docs/language-reference.md` §18、`docs/query-diagnostics.md` |
| CR-1.0.2-02 | Docs/Process | 治理 | 新增 `CHANGELOG.md`、本台账、`docs/openidea-marketplace.md`、`docs/agent-cli.md`；更新 `AGENTS.md` 与 `docs/developer-gates.md` 强制同步日志/台账/规格/测试；记录 1.0.1 发布失败原因（wasm32 与 MSVC pragma） | 流程规范 | 文档审查；`wang changelog --json` 与本文件版本节一致 |
| CR-1.0.2-03 | Fix | Wasm/AOT | `wasm32-unknown-unknown` 下按 cfg 隔离 `NetRegistry` 字段/`HybridHost`/`HybridRegistry` 与 `Net.*`/`Websocket*` 分发；wasm 仍对网络能力显式报不可用 | 修复 v1.0.1 Release 编辑器件编译失败；非 wasm 行为不变 | `ddfbd3ac`；`cargo check -p wang-core --target wasm32-unknown-unknown`；`fast-check -Paths ...` |
| CR-1.0.2-04 | Feature | 持久身份 | 普通 `wang check` 增加 `@WangSymbol` 形态校验（保留既有检查/符号行为） | 既有合法声明不变；非法符号形状显式拒绝 | `5f0aea52`、`c850b187`；`tests/wang_symbol_check.rs` / CLI 测试 |
| CR-1.0.2-05 | Feature | 编辑器插件 | `wang-openidea` 新增 `DiagnosticsProvider`：复用 Wang 解析器错误码并映射 UTF-16 范围，支持 `.script.wang`；插件 manifest 声明 `diagnostics`；主仓子模块更新到 `29df9d8` | 新增实时诊断；格式化/跳转/重命名行为不变 | 独立仓库 `cargo test` 3/3；`cargo build --release --target wasm32-wasip2`；`src/lib.rs` 诊断测试；主仓子模块 gitlink |
| CR-1.0.2-08 | Feature/Fix | 标准库收口 + 平台桥接 | 34/34 内置标准库改为 `implemented`：`fs` POSIX `flock` 跨进程锁与 `Host::sys_fs_bridge` 宿主 VFS；`io` 去除未实现 `rw` 声明并闭环有序 gather/scatter、同步 `async_*`、轮询 watch；`os` locale 明确宿主/环境注入契约；`server` 线程化完整契约；新增 `docs/platform-capabilities.md` 明确 Web/Unity/Tuanjie 式屏蔽/桥接（Web `fs`/`io` 宿主 VFS 桥接、server/net 屏蔽或桥接） | 移除 `rw` 模式（显式拒绝）；Web 未桥接操作返回 `Unsupported`/按 profile 屏蔽；全部 34 个内置包非 partial 才允许发布 | `fs_cross_process_lock` VM/native、`host_vfs_bridge` 1/1、`wang test crates/wang-core/stdlib/tests --strict` 4326 passed/1 skipped、`--native` 4326 passed/0 unsupported（macOS arm64）；Kiri 最终复验待回填 |
| CR-1.0.2-06 | Tooling | 快检 | `fast-check.ps1 -Paths` 接受逗号分隔多路径 | 兼容原有数组路径 | `5f0aea52`、`scripts/fast-check.ps1` |
| CR-1.0.2-07 | Release/Fix | 版本/文档/AOT | 版本号/运行时版本常量/资产/文档同步到 `1.0.2`；`runtime_types.c` 的 MSVC `#pragma intrinsic` 移到文件作用域并重建 Win64 runtime-types 资产；`docs/i18n/README-*.md` 版本标记同步；修复 Git 隔离单测并行 `WANG_HOME` 竞态 | 旧 `1.0.1` 标签保留但无已发布资产 | `Cargo.toml`、`Cargo.lock`、`crates/wang-aot/src/posix_os.inc`、`crates/wang-aot/src/runtime_types.c`、`crates/wang-aot/assets/runtime-types-x64-windows.obj`、`tests/RuntimeInfo.test.wang`、`docs/install.md`、`crates/wang-core/src/manifest.rs` |

### 4.5 `1.0.1`（2026-12-26，标签 `adba18a3`，未发布资产）

> 以下为 `v1.0.0..adba18a3` 的主题汇总；完整提交哈希清单见 §4.2.1。

| ID | 类型 | 范围 | 变更 | 兼容/迁移 | 证据 |
|---|---|---|---|---|---|
| CR-1.0.1-01 | Feature | WBC lowering | 降低完整示例语料：单态化泛型类、float32 值结构字段打印、动态 `Channel.TryReceive`/`any` 转换、`Rc/Arc/Weak/Arena`、窄整数插值、`Mock/Net/Websocket/Http/Sys` 类型化宿主调用与标量返回、可变未注解整数局部变量、类型化全局；寄存器帧扩到 256 并回收作用域寄存器；注解标量图与普通分发隔离 | 既有 VM/native 语义不变；不支持路径显式失败 | `94f333f0`、`a716a957`、`f5891fca`、`5bb17273`、`d491a924`、`e0e294d9`、`527c5c5f`、`ea3a0dbb`、`9553ee68`、`dfc3f584`、`6c9da8ef`、`6dc6cf1b`、`62fdb5fe`、`e01db74f` |
| CR-1.0.1-02 | Feature | WBC 安全 | 加载期生成/验证精确 safepoint 栈图；安装或激活库前校验字节码 | 非法归档/栈图/字节码在安装前拒绝 | `dcfe4103`、`44efdfdb`；`test_wbc_*` 套件 |
| CR-1.0.1-03 | Feature | 语言/泛型 | 命名函数不可变别名可调用/传递；`@Specialize` 同类型整数 `+ - * / %`；`@WangSymbol` 身份规格对齐 | 无旧兼容层；var 别名/未知来源仍拒绝 | `aaf7a91b`、`906086cb`、`2a6504db`；`docs/foundation.md` |
| CR-1.0.1-04 | Fix | 视图/内存 | `MemView` 按后备 generation 拒绝陈旧视图，VM/WBC/AOT 一致 trap；陈旧视图回归测试 | 不改变有效视图行为 | `3259410c`、`4ae7240e`、`94119b80` |
| CR-1.0.1-05 | Fix/Feature | 包/HTTPS | Git 获取传输加固与准入；排除源在启动 Git 前拒绝；本地回环 TLS smart-HTTP HTTPS 夹具；`wang.lock` 根锁带冲突保护原子发布 | 兼容现有锁；越界源/传输显式拒绝 | `e1e94497`、`51dfaead`、`3b9e25d8`、`63eeecc2`、`adba18a3`、`afd2521e` |
| CR-1.0.1-06 | Feature | CLI/安装 | 新增 `wang update` 受管安装/回滚；安装脚本支持回滚别名和 pwsh 回退 | 新增命令；旧安装路径保持 | `73124a06`、`1b9ec42f`、`docs/install.md` |
| CR-1.0.1-07 | Feature/Fix | AOT 运行时 | 宿主 native SIMD 归约与 packed list、`Crypto.Sha512`、`Time.NowUs`、共享 xorshift `Random`、`Io.ReadAllStdin`、`Io.ReadChunk(max)`、`FsSetRoot` 迁移、float 一元负号；Win64 runtime-types 资产刷新；musl `Runtime.Platform`；glibc `dlopen` 动态链接修复；可移植 trap 行号；零工具链 Linux zig 交叉 | 各目标按平台策略；不支持的 builtin 显式拒绝 | `f5b169d7`、`91c46ca2`、`0f991458`、`79b46760`、`5e7f3d54`、`2d64668e`、`3413a422`、`28976bf7`、`5478e85a`、`6592d46a`、`41d4de09`、`1d88990f`、`66fee668`、`6a26bb8b`、`b543fe80`、`bd2822e5`、`7d7f4a07`、`2dc64018`、`72ddb26e`、`ec140fd4`、`af72d59e` |
| CR-1.0.1-08 | Test/Tooling | Kiri/跨平台 | 固定 Zig 0.14.1、补 bash/perl、glibc BSS 单 RW 装载、SHA-512 padding 测试、Windows MSVC cfg / git NUL 修复、gitconfig 夹具修复 | 测试/打包基础设施 | `13a71366`、`32a0e628`、`5c77d195`、`9bac2ed1`、`03f80f76`、`f87ff3da`、`af72d59e`、`c36ea77a` |
| CR-1.0.1-09 | Feature/Process | 标准库/规划/发布 | 内置包审计与覆盖补齐；PLAN 重新审核；fast-check 与批量/分阶段规则；版本 `1.0.1` 同步；Arc 计数测试去竞态；格式清理 | 流程与测试；1.0.1 发布失败记录 | `7fb401a1`、`9bc998df`、`898e4cb8`、`cdb37437`、`75730739`、`2f775642`、`277ad10a`、`4e599bec`、`5d3ad6d2`、`3d09cdbc`、`14fc9b46`、`23040ba5`、`e8ca337b` |

#### 4.5.1 `v1.0.0..adba18a3` 全量提交索引（71）

```text
e8ca337b docs(release): record Wang 1.0.0 publication and local macOS packaging
14fc9b46 docs(plan): reset remaining work and default static Linux packaging
2dc64018 Support bounded desktop file operations and parallel HTTP package imports
7d7f4a07 Keep native trap locations portable and report only the failing source line
bd2822e5 fix(aot): link glibc Linux dlopen programs dynamically to prevent dual-libc SIGSEGV
03f80f76 fix(windows): cross-compile MSVC cfg and git NUL config failures
f87ff3da test(core): use regular empty gitconfig file in pinned checkout tests
c36ea77a docs(cli): describe --backend vm as WBC bundle instead of interpreter bundle
b543fe80 fix(interp): register float unary neg, default pure-AOT, zero-toolchain Linux cross via zig cc
6a26bb8b fix(aot): use CPUID+XGETBV for AVX2 detect under clang zig cc cross links
66fee668 feat(io): add Io.ReadAllStdin reading to EOF across AOT and interpreter
41d4de09 chore(aot): refresh Win64 runtime-types object for wang_read_all_stdin
ec140fd4 feat(cross): 16-way parallel HTTP range download for Zig toolchain and wide-char Win64 test fix
1d88990f feat(io): add Io.ReadChunk(max) -> bytes for non-blocking pipe-friendly stdin chunks
6592d46a feat(aot): Win64 runtime-types obj with Io.ReadChunk (clang freestanding, verified on Windows)
5478e85a fix(aot): allow POSIX FsSetRoot to widen/move root like VM and Win32
73124a06 feat(cli): add managed wang update and rollback command
1b9ec42f feat(install): support rollback alias and pwsh fallback
9bc998df docs(plan): audit remaining necessary Wang language work
3d09cdbc style(wang): format wang-fetch and deep file fixtures
6c9da8ef fix(wbc): lower mutable unannotated integer locals
28976bf7 feat(aot): support Random builtins with shared xorshift stream
3413a422 feat(aot): support Time.NowUs on hosted native targets
4e599bec docs(spec): record hosted AOT monotonic clock boundary
2d64668e feat(aot): implement Crypto.Sha512 in native runtime
9bac2ed1 test(aot): cover SHA-512 padding block boundaries
13a71366 test(kiri): pin Zig 0.14.1 for offline Stable cross tests
5c77d195 fix(aot): keep zig glibc BSS in one RW load for Kiri
32a0e628 test(kiri): include bash and perl for cross packaging gate
5e7f3d54 test(aot): align standalone bytes fixture with owner layout
79b46760 fix(wang-fetch): keep static-musl requests usable without dlopen
0f991458 fix(aot): release overwritten list ownership handles
91c46ca2 fix(aot): report musl target from Runtime.Platform
f5b169d7 feat(aot): support SIMD reductions and packed lists on hosted native
277ad10a docs(foundation): record hosted native SIMD and packed list support
afd2521e fix(manifest): publish root wang.lock atomically with conflict guard
44efdfdb fix(wbc): verify bytecode before installing or activating a library
dfc3f584 feat(wbc): lower monomorphized generic classes
9553ee68 feat(wbc): lower float32 value-struct field printing
ea3a0dbb feat(wbc): lower dynamic channel TryReceive and any casts
527c5c5f feat(wbc): lower Rc, Arc, Weak and Arena ownership
7fb401a1 test(stdlib): audit builtin packages and close coverage gaps
e0e294d9 feat(wbc): render narrow integer scalars in text interpolation
d491a924 fix(wbc): keep sys builtin op strings dominating across branches
5bb17273 feat(wbc,aot): lower Mock.* builtins and close native AOT builtin parity
dcfe4103 feat(wbc): generate and verify precise safepoint stackmaps at load time
af72d59e fix(cross): prefer pinned cached zig 0.14.1 over unpinned PATH zig
2f775642 docs: align containers capability scope with foundation contract
f5891fca feat(wbc): typed host-call dispatch and scalar Sys.* returns
a716a957 feat(wbc): lower Net, Websocket and Http builtins and typed globals
94f333f0 feat(wbc): lower full example corpus and widen scalar register frames to 256
62fdb5fe test(wbc): guard all-example lowering, stackmap load checks and scoped register reuse
75730739 docs(release): stage pushes and patch-only releases with user approval for minor bumps
72ddb26e fix(aot): refresh Win64 types runtime asset source marker
5d3ad6d2 fix(test): accept nondeterministic Arc strong count while tasks drain
6dc6cf1b fix(wbc): isolate annotated scalar graph lowering from ordinary dispatch
e1e94497 fix(packages): harden and admit Git acquisition transports
aaf7a91b feat(language): support named function aliases and sub/mul integer specialization
2a6504db docs(foundation): align persistent symbol and schema identity status
e01db74f test(wbc): guard annotated graph cache isolation
23040ba5 chore(release): 1.0.1
51dfaead test(packages): reject excluded HTTPS origins before Git runs
3259410c fix(views): reject stale memviews by backing generation across VM, WBC and AOT
3b9e25d8 test(packages): verify HTTPS acquisition over loopback TLS smart-HTTP
4ae7240e test(wbc): verify stale view generation traps match VM
94119b80 docs(views): sync capability scope with generation guard contract
cdb37437 docs(workflow): require batch issue sweeps and incremental fast validation
898e4cb8 fix(release): update RuntimeInfo version assertions and add fast-check script
906086cb feat(generics): extend closed same-type integer specialization to div and mod
63eeecc2 fix(test): track HTTPS fixture CA certificate
adba18a3 fix(test): serve local HTTPS Git fixture with upload-pack for Alpine parity
```

### 4.6 `1.0.0` 与 `0.1.0`

- `1.0.0`（2026-12-22，提交 `da040ccd`）：`v0.1.0..v1.0.0` 共 3723 个提交完成语言基座重构与正式发行；逐项历史、规格和验证证据保留在 Git、`EVIDENCE.md`、`openspec/changes/*/verification.md` 与 `docs/foundation.md`。核心改革见 §3 R-01..R-06。
- `0.1.0`（2026-12-06，提交 `3d66672d`）：初始公开版本与发行站点。

## 5. 审核与验证证据登记

| 日期 | 范围/提交 | 类型 | 命令/夹具 | 结果 | 证据路径 / 备注 |
|---|---|---|---|---|---|
| 2026-12-26 | `adba18a3`（v1.0.1） | 平台门禁（Linux x86_64） | `pwsh -NoProfile -File ./scripts/verify-kiri.ps1` | VM 串行/并行 `56871 passed, 2 skipped, 0 failed`；native `56871 passed, 0 failed, 0 unsupported`；`matched: true` | `build/local-ci/kiri/adba18a39a747183a4a1a2327a54f4fadd8ea6ec/wang-kiri-ci-898ae4b0eaad49e2b1950f9eaedf4cba/result.json` |
| 2026-12-26 | `v1.0.1` 标签 / run `51922865510` | Release 工作流 | GitHub Actions `v1.0.1 Release` | **失败**：`editors / packages` 在 `wasm32-unknown-unknown` 编译 `wang-core` 失败（`crate::net` 未按 wasm cfg 隔离）；`Build x86_64-pc-windows-msvc` 在 MSVC 编译 `runtime_types.c` 时因函数内 `#pragma intrinsic` 报 `C2156`（第 4920/4930 行）；无 release 资产发布 | `ddfbd3ac` + CR-1.0.2-07 修复；`v1.0.1` 被 `1.0.2` 取代 |
| 2026-12-26 | `ddfbd3ac`（含 1.0.1 后修复） | 本地全量快检 | `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Batch` | 6 passed, 0 failed（format；cargo check/test all-targets；wang test stdlib/tests/examples） | `build/fast-check/20261226-165425.log` |
| 2026-12-26 | `7fb401a1` 之后目录 + 内置包审计 | 标准库审计 | 目录 `libraries/libraries.json` 核对；内置包测试 | 历史基线：内置包 34：30 `implemented` / 4 `partial`（`aot: true` 9 个）；该 4 项已由 2026-12-26 标准库收口关闭为 34/34 `implemented`（见上一行与 CR-1.0.2-08）；外部库 36 不在本次语言发布门禁 | `libraries/libraries.json`、`docs/stdlib.md`、`PLAN.md` §2.1 |
| 2026-12-26 | `29df9d8`（`wang-openidea`） | 插件单测/Wasm | `cargo test --manifest-path editors/openidea/Cargo.toml`；`cargo build --release --target wasm32-wasip2` | 单测 3 passed, 0 failed；Wasm 组件产出 `wang_openidea.wasm`（1.4 MB，本机验证，未上架） | 独立仓库 `neko233-com/wang-openidea`；主仓子模块 gitlink `29df9d8` |
| 2026-12-26 | `1.0.2` 本地定向 | 增量快检 | `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Paths 'Cargo.toml,...'`（含 changelog 单测、RuntimeInfo、AOT 资产、manifest 隔离测试） | 10 passed, 0 failed；`docs/i18n` 同步后 `check-readmes.ps1 -Wang ./target/debug/wang` 通过；`RuntimeInfo.test.wang` VM/native 均 2 passed | `build/fast-check/20261226-171700.log` |
| 2026-12-26 | `1.0.2` 当前候选 | 本地全量快检 | `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Batch` | 6 passed, 0 failed（format；cargo check/test all-targets；wang test stdlib 4326 passed/1 skipped；tests；examples） | `build/fast-check/20261226-171829.log` |
| 2026-12-26 | `d9b76029`（1.0.2 基线） | 平台门禁（Linux x86_64） | `pwsh -NoProfile -File ./scripts/verify-kiri.ps1 -Scope Stable` | VM 串行/并行 `56871 passed, 2 skipped, 0 failed`；native `56871 passed, 0 failed, 0 unsupported`；`matched: true`（新标准库门禁前基线，不用于发布标签） | `build/local-ci/kiri/d9b76029fbd18c02ecf48a6ff675c8de6c811a07/.../result.json` |
| 2026-12-26 | 标准库收口 | 标准库全量审计 | `wang test crates/wang-core/stdlib/tests --strict -q -j 4`；同命令 `--native` | VM `4326 passed, 1 skipped, 0 failed`；native `4326 passed, 0 failed, 0 unsupported`（67 files）；`libraries.json` 34/34 `implemented` | 本机 macOS arm64；`docs/platform-capabilities.md` |
| 2026-12-26 | 跨进程锁 + 宿主 VFS | 定向测试 | `fs_cross_process_lock`（VM/native 分支）、`host_vfs_bridge`、`Io.test.wang`/`Os.test.wang`/`Server.test.wang`/`Fs.test.wang` VM+native | 锁测试 VM 2/2（native 分支由 Linux/Windows 条件 hosts 运行）、宿主桥接 1/1、四包 VM/native 均通过 | `crates/wang-cli/tests/fs_cross_process_lock.rs`、`crates/wang-core/tests/host_vfs_bridge.rs` |
| 2026-12-26 | `6bca31be`（1.0.2 标准库收口候选） | 平台门禁（Linux x86_64） | `pwsh -NoProfile -File ./scripts/verify-kiri.ps1 -Scope Stable` | VM 串行/并行 `56871 passed, 2 skipped, 0 failed`；native `56871 passed, 0 failed, 0 unsupported`；`matched: true`（含标准库 34/34 收口提交） | `build/local-ci/kiri/6bca31be6727f3a7d9357d9e37caf8b505dda857/.../result.json` |
| 2026-12-26 | `6bca31be` | 本地全量快检 | `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Batch` | 6 passed, 0 failed（format、cargo check/test all-targets、stdlib/tests/examples） | `build/fast-check/20261226-180625.log` |
| 2026-12-26 | `1.0.3` 定向 | Option 组合子 + 持久身份/WBC | `cargo test -p wang-core --test option_combinators`、`cargo test -p wang-cli --test wbc_option_combinators`、`cargo test -p wang-cli --test stable_symbols`、`cargo test -p wang-core --test wbc_schema_identity`、`wang test tests/OptionCombinators.test.wang [--strict --native]` | 2/2、1/1、5/5、2/2；VM 4/4、native 4/4；container identity 1/1；`f4_stable_field_ids` 4/4；`build_lib2_format` 11/11；`RuntimeInfo` VM/native 2/2；`check-capability-docs.ps1` 通过 | `crates/wang-core/tests/option_combinators.rs`、`crates/wang-cli/tests/wbc_option_combinators.rs`、`crates/wang-core/tests/wbc_schema_identity.rs`、`crates/wang-cli/tests/stable_symbols.rs`、`tests/OptionCombinators.test.wang` |
| 2026-12-26 | `1bed9f49`（1.0.3 代码候选） | 平台门禁（Linux x86_64） | `pwsh -NoProfile -File ./scripts/verify-kiri.ps1 -Scope Stable` | VM 串行/并行 `56875 passed, 2 skipped, 0 failed`；native `56875 passed, 0 failed, 0 unsupported`；`matched: true`（含 Option 组合子、SchemaId/FieldId 查询与 WBC section 13） | `build/local-ci/kiri/1bed9f4918f39b9119c87e495dc7c1679ebcc4b8/wang-kiri-ci-a653753089d348039ae30000e7ae3924/result.json` |
| 2026-12-26 | `1.0.3` 当前候选 | 本地全量快检 | `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Batch` | 6 passed, 0 failed（format；cargo check/test all-targets；stdlib 4326 passed/1 skipped；tests 52427 passed/3 skipped；examples 49 passed/1 skipped） | `build/fast-check/20261226-193016.log` |
| 2026-12-26 | `1.0.4` 定向 | Option.Filter + WBC 加载期校验 | `cargo test -p wang-core --lib hybrid::`；`cargo test -p wang-core --test option_combinators`；`cargo test -p wang-cli --test wbc_*`；`wang test tests/OptionCombinators.test.wang [--strict --native]` | hybrid 170/170；core option 2/2；WBC 套件全绿；VM 6/6、native 6/6；native 二进制运行通过 | `crates/wang-core/tests/option_combinators.rs`、`crates/wang-cli/tests/wbc_option_combinators.rs`、`tests/OptionCombinators.test.wang` |
| 2026-12-26 | `77c0adf8`（1.0.4 代码候选） | 平台门禁（Linux x86_64） | `pwsh -NoProfile -File ./scripts/verify-kiri.ps1 -Scope Stable` | VM 串行/并行 `56877 passed, 2 skipped, 0 failed`；native `56877 passed, 0 failed, 0 unsupported`；`matched: true`（含 Option.Filter、WBC 精确 safepoint/program 表验证与 eager fallback 修复） | `build/local-ci/kiri/77c0adf8f45150ec37d1a0c09a5b5c84a46dc3c8/wang-kiri-ci-c37723d6073a4d46bf2cf1c1598e540f/result.json` |
| 2026-12-26 | `1.0.5` 定向 | 载荷枚举窄宽度 + WBC 图像校验 | `cargo test -p wang-core --test payload_enums`；`cargo test -p wang-core --lib hybrid::image::tests`；`cargo test -p wang-cli --test wbc_payload_enum_widths`；`wang test tests/PayloadEnumWidths.test.wang [--strict --native]` | payload_enums 5/5；image 7/7；WBC 宽度对拍 1/1；VM 1/1、native 1/1；`build-bin --vm`/native 输出通过 | `tests/PayloadEnumWidths.test.wang`、`crates/wang-cli/tests/wbc_payload_enum_widths.rs`、`crates/wang-core/tests/payload_enums.rs` |
| 2026-12-26 | `9c17f21f`（1.0.5 代码候选） | 平台门禁（Linux x86_64） | `pwsh -NoProfile -File ./scripts/verify-kiri.ps1 -Scope Stable` | VM 串行/并行 `56878 passed, 2 skipped, 0 failed`；native `56878 passed, 0 failed, 0 unsupported`；`matched: true`（含载荷枚举窄宽度、WBC 归一化/图像校验与 wbc_ownership 范围修复） | `build/local-ci/kiri/9c17f21fb00745c8672bd9e3549f8a83bf6f335f/wang-kiri-ci-47ccd07cc614458f8cf85a37d098c2d6/result.json` |
| 2026-12-26 | `1.0.5` 当前候选 | 本地全量快检 | `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Batch` | 6 passed, 0 failed（format；cargo check/test all-targets；stdlib 4326 passed/1 skipped；tests 52430 passed/3 skipped；examples 49 passed/1 skipped）；`RuntimeInfo` VM+native 2/2；`check-capability-docs.ps1` 通过 | `build/fast-check/20261226-222344.log` |
| 2026-12-26 | `1.0.4` 当前候选 | 本地全量快检 | `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Batch` | 6 passed, 0 failed（format；cargo check/test all-targets；stdlib 4326 passed/1 skipped；tests 52429 passed/3 skipped；examples 49 passed/1 skipped）；`RuntimeInfo` VM+native 2/2；`check-capability-docs.ps1` 通过 | `build/fast-check/20261226-204449.log` |
| 2026-12-26 | `v1.0.4`（`91b3d877`） | Release 工作流 | GitHub Actions `v1.0.4 Release` (`51953233589`) | **成功**：version、Release gates、editors/packages、6 平台构建、Draft Release 全部成功；15 个资产；`SHA256SUMS` 14/14 校验通过；macOS/Kiri 资产实跑 `wang 1.0.4` 与 `Hello.wang` 通过 | `gh release view v1.0.4`；`site/releases.json` |
| 2026-12-26 | `v1.0.3`（`f203d059`） | Release 工作流 | GitHub Actions `v1.0.3 Release` (`51944729907`) | **成功**：version、Release gates、editors/packages、6 平台构建、Draft Release 全部成功；15 个资产；`SHA256SUMS` 14/14 校验通过；macOS/Kiri 资产实跑 `wang 1.0.3` 与 `Hello.wang` 通过 | `gh release view v1.0.3`；`site/releases.json` |
| 2026-12-26 | `v1.0.2`（`8a05566f`） | Release 工作流 | GitHub Actions `v1.0.2 Release` (`51935460200`) | **成功**：version、Release gates、editors/packages、6 平台构建、Draft Release 全部成功；15 个资产；`SHA256SUMS` 14/14 校验通过；资产实跑通过 | `gh release view v1.0.2`；本文件 §5 与 `site/releases.json` |

## 6. 外部收录与账号依赖（OpenIDEA 市场）

详见 [docs/openidea-marketplace.md](docs/openidea-marketplace.md)。当前状态：

- 社区注册表为 [`l0ng-ai/openidea-plugins`](https://github.com/l0ng-ai/openidea-plugins)，不是 `l0ng-ai/openidea` 主仓；主仓 `plugins/official/` 只维护 `openidea.*` 官方插件，新官方插件需先开 issue 并由官方维护。
- 收录需要发布者 Ed25519 密钥（`openidea-plugin keygen`）、签名 `.oiplugin` 包、GitHub Release 资产链接与 SHA-256，然后向注册表提交 `publishers/<publisher>.toml` / 插件条目 PR。
- 本环境 `gh auth status` 显示活动账号 token 失效，无法 fork/创建 PR；需用户执行 `gh auth login`（或提供已登录环境）后按文档步骤提交。未登录前不生成/保存任何私钥或凭据到仓库。
- WebAssembly 由 Wang 直接编写的目标当前受 Wang 编译器能力阻塞（无 WIT/component-model 导出后端）；现状为 Rust SDK 胶水组件 + 共享 `wang-core` 解析/格式化语义，已登记为 R-11/`PLAN.md` 缺口。
