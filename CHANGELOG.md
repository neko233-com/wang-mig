# Wang Changelog

本文件记录 Wang 语言的用户可见变更、行为改革、兼容性影响与发布审核。格式参考 Keep a Changelog，版本遵循 SemVer；仅发布补丁版本时更新本文件。更完整的内部变更、改革、审核与证据索引见 [docs/change-records.md](docs/change-records.md)。

机器读取请使用 `wang changelog --json`（`wang-changelog/1`）。破坏性变化会明确标注迁移方式；未完成的计划项不会写成已发布能力。

## [1.0.5] - 2026-12-26

### Release
- Kiri Stable 在 `9c17f21f` 通过：VM 串行/并行 `56878 passed, 2 skipped, 0 failed`；native `56878 passed, 0 failed, 0 unsupported`；`matched: true`（证据 `build/local-ci/kiri/9c17f21fb00745c8672bd9e3549f8a83bf6f335f/.../result.json`）。六平台资产与发布结果待 Release 工作流后回填。

### Added
- 命名载荷枚举新增 `int8` / `int16` / `uint8` / `uint16` 标量载荷（与既有 `bool`/`int32`/`uint32` 并列）：构造按精确类型与位宽检查，匹配绑定恢复有符号/无符号值；VM、WBC 与 native AOT 结果一致，`int64`/`uint64`/浮点/字符串仍检查期拒绝。

### Fixed
- 修复 WBC `PayloadExtract` 对窄有符号/无符号载荷未做归一化的问题，窄 lane 在 WBC 与 VM/AOT 现在得到相同的符号/零扩展结果。
- 修复 `wbc_ownership` 对 OwnershipArc 并发读 `main_count` 的过窄上限（1..=16）：调度较慢时未退出 worker 仍持有最多 8016 个在途 clone，现按确定字段与 1..=8009 范围校验，保留非确定性边界的原意。
- WBC `WangImage::validate` 拒绝重复导出名、重复类型字段名与指向缺失类型的接口引用，避免后写导出覆盖或悬空元数据。

### Changed
- 版本号同步为 `1.0.5`（Cargo workspace/lock、AOT 运行时版本常量、`RuntimeInfo` 测试、README/安装文档/i18n/OpenIDEA 指引与语言参考），重建 Win64 `runtime-types-x64-windows.obj`。
- 新增 `tests/PayloadEnumWidths.test.wang`、`crates/wang-cli/tests/wbc_payload_enum_widths.rs`、payload enum 窄宽度正反例测试与 OpenSpec `payload-enum-widths-and-wbc-image-validation`。

### Audits
- `wang test tests/PayloadEnumWidths.test.wang`: VM 1/1；`--strict --native`: 1/1；`wbc_payload_enum_widths`: 1/1；`build-bin --vm` 与 native 可执行文件均输出 `payload enum widths passed`。
- `cargo test -p wang-core --test payload_enums`: 5/5；`cargo test -p wang-core --lib hybrid::image::tests`: 7/7；`cargo test -p wang-core --lib`: 486 passed, 0 failed, 3 ignored。

## [1.0.4] - 2026-12-26

### Release
- 已发布 `v1.0.4`（提交 `91b3d877`）：Release 工作流 `51953233589` 全部成功（version、Release gates、editors/packages、6 平台构建、Draft Release）；15 个资产，`SHA256SUMS` 14/14 校验通过；macOS arm64 与 Kiri Linux x64 资产实跑 `wang 1.0.4`/`Hello.wang` 通过；`site/releases.json` 已同步。
- Kiri Stable 在 `77c0adf8` 通过：VM 串行/并行 `56877 passed, 2 skipped, 0 failed`；native `56877 passed, 0 failed, 0 unsupported`；`matched: true`（证据 `build/local-ci/kiri/77c0adf8f45150ec37d1a0c09a5b5c84a46dc3c8/.../result.json`）。

### Added
- 新增标量 `Option.Filter(value, predicate)`：仅 `Some` 调用具名同步 `bool` 谓词，真保留原 `Some`、假返回 `None`，`None` 不调用回调；VM/WBC/native AOT 结果一致，错误操作数/回调返回类型在检查期拒绝。

### Fixed
- 修复 WBC 与 VM/AOT 的求值顺序差异：`Result.UnwrapOr`/`Result.ErrorOr`/`Option.UnwrapOr` 的回退参数在 WBC 寄存器 lowering 中先于分支 eager 求值（先 receiver 后 fallback），与 AST VM/native AOT 一致；`Option.OrElse` 仍只对 `None` 惰性调用回调。
- WBC 加载期验证收紧：`LoadedLib::from_image` 现要求实际 safepoint 集合（跨边界调用/抛出/任务启动/异常处理器入口与清理 PC）与栈图完全一致，缺失、多余、重复与非 safepoint 条目均在安装前拒绝；并校验异常处理器 catch 类型存在于镜像类型表。
- WBC program 异常表/resume 表现在按真实方法代码校验 try/handler/cleanup/await PC 边界、resume 寄存器槽位与 exception_table 下标，越界/悬空引用在安装前返回 `BadImage`。

### Changed
- 版本号同步为 `1.0.4`（Cargo workspace/lock、AOT 运行时版本常量、`RuntimeInfo` 测试、README/安装文档/i18n/OpenIDEA 指引），重建 Win64 `runtime-types-x64-windows.obj`。
- 更新 `docs/language-reference.md`（`Option.Filter`）、`docs/wbc-full-runtime-target.md`（加载期校验）、`docs/foundation.md`/capability 摘要与 `openspec/changes/wbc-load-verification-and-option-filter/`。

### Audits
- `cargo test -p wang-core --lib hybrid::` 170/170；WBC CLI 套件（dynamic_channel/examples_corpus/mock/net/ownership/sys_dominance/sys_server/view_generation/option_combinators）全绿。
- `tests/OptionCombinators.test.wang` VM 6/6、`--strict --native` 6/6；`option_combinators` 2/2；`wbc_option_combinators` 1/1；native 可执行文件运行通过。

## [1.0.3] - 2026-12-26

### Release
- 已发布 `v1.0.3`（提交 `f203d059`）：Release 工作流 `51944729907` 全部成功（version、Release gates、editors/packages、6 平台构建、Draft Release）；15 个资产，`SHA256SUMS` 14/14 校验通过；macOS arm64 与 Kiri Linux x64 资产实跑 `wang 1.0.3`/`Hello.wang` 通过；`site/releases.json` 已同步。
- Kiri Stable 在 `1bed9f49` 通过：VM 串行/并行 `56875 passed, 2 skipped, 0 failed`；native `56875 passed, 0 failed, 0 unsupported`；`matched: true`（证据 `build/local-ci/kiri/1bed9f4918f39b9119c87e495dc7c1679ebcc4b8/.../result.json`）。

### Added
- `Option.IsSome` / `Option.IsNone` / `Option.UnwrapOr` 与命名同步函数回调组合子 `Option.Map` / `Option.AndThen` / `Option.OrElse`：仅支持既有内联标量载荷，`None`/`Some` 路径按语义短路回调，不引入堆包装；VM、WBC 与 native AOT 共享同一受检 IR，非法操作数或回调布局在检查期拒绝。
- `wang stable-symbols --json` 新增 `schemas` 数组：把 `@WangSchema` / `@WangRecord` 显式声明统一为包限定持久身份（`wsch1:` SchemaId + `wfld1:` FieldId），跨包版本/类改名/字段重排稳定并保留墓碑字段编号；原 `symbols` 协议不变。
- `WANGWBC1` 可选 section 13 携带上述 schema/字段身份（仅在包声明 `[package].stable_id` 时写入），`Lib2Image::decode` 校验后暴露 `schema_identities`；无 `stable_id` 不合成身份。

### Changed
- 版本号同步为 `1.0.3`（Cargo workspace/lock、AOT 运行时版本常量、`RuntimeInfo` 测试、README/安装文档/i18n 版本标记与 OpenIDEA 市场指引），重建 Win64 `runtime-types-x64-windows.obj` 以匹配运行时版本字符串。
- 更新语言参考 §7.8、`docs/stable-symbols.md`、`docs/wbc-full-runtime-target.md`、`docs/foundation.md`、`docs/agent-cli.md` 与 capability 摘要，登记 Option 组合子、SchemaId/FieldId 与 WBC section 13 边界。

### Audits
- `cargo test -p wang-core --test option_combinators` 2/2；`cargo test -p wang-cli --test wbc_option_combinators` 1/1；`tests/OptionCombinators.test.wang` VM 4/4 与 `--strict --native` 4/4；生成的 native 可执行文件运行通过。
- `cargo test -p wang-cli --test stable_symbols` 5/5；`cargo test -p wang-core --test wbc_schema_identity` 2/2；container section 13 roundtrip/invalid 1/1；`f4_stable_field_ids` 4/4；`build_lib2_format` 11/11。

## [1.0.2] - 2026-12-26

### Release
- 补丁发布，取代 `v1.0.1`（其 Release 工作流因 wasm32 与 MSVC `#pragma` 失败且无资产）：已发布 `v1.0.2`（提交 `8a05566f`），Release 工作流 `51935460200` 全部成功并产出 15 个资产；SHA256SUMS 14/14 校验通过，macOS arm64 与 Kiri Linux x64 资产实跑通过。
- 发布前按 2026-12-26 新硬门禁完成 34/34 内置标准库 `partial` 清零与跨平台屏蔽/宿主桥接矩阵。
- 标准库收口：`fs` POSIX `flock` 跨进程锁 + `Host::sys_fs_bridge` 宿主 VFS；`io` `r/w/a` 契约、有序 gather/scatter、watch 轮询、同步 async_*；`os` locale 宿主/环境注入契约；`server` 线程化全契约；Web/引擎按 [docs/platform-capabilities.md](docs/platform-capabilities.md) 桥接或屏蔽。证据见 [docs/change-records.md](docs/change-records.md) 与 `libraries/libraries.json`（34/34 implemented；本地 VM 4326/1 skip、native 4326/0 unsupported）。

### Added
- 原生 `wang changelog [--version VERSION] [--all] [--json]`：默认输出当前版本可读发布说明，`--json` 输出 `wang-changelog/1` 结构化文档，供 Agent 和人类共用同一份受版本控制的日志。
- 新增 `CHANGELOG.md`、[docs/change-records.md](docs/change-records.md) 变更/改革/审核台账与 [docs/agent-cli.md](docs/agent-cli.md) Agent 查询索引；`AGENTS.md` 与 `docs/developer-gates.md` 要求行为改动同步更新日志、台账、规格、文档与测试。
- 新增 [docs/openidea-marketplace.md](docs/openidea-marketplace.md)：记录 OpenIDEA 插件发布/收录流程、需要的账号登录与发布者签名步骤，以及 OpenIDEA 插件 WebAssembly 由 Rust 胶水层向 Wang 编写迁移的能力缺口。
- 新增 [docs/agent-cli.md](docs/agent-cli.md)：索引面向 Agent/CI 的只读 JSON 查询、退出码/协议约定与人类可读默认入口。
- OpenIDEA 独立仓库 [neko233-com/wang-openidea](https://github.com/neko233-com/wang-openidea) 新增 Wang 解析器实时语法诊断（稳定诊断码 + UTF-16 范围，支持 `.script.wang`），主仓子模块指针更新到新提交。
- 标准库全量收口：34 个内置包全部 `implemented`；`fs` 增加 POSIX 跨进程 `flock` 锁与 `Host::sys_fs_bridge` 宿主 VFS 注入；`io` 明确 `r/w/a`（`rw` 显式拒绝）、有序 gather/scatter、同步 `async_*` 与轮询 watch 契约；`os` 明确 locale 宿主/环境注入契约；`server` 完成线程化与跨平台契约。
- 普通 `wang check` 增加 `@WangSymbol` 形态校验，与持久符号身份规格对齐。

### Changed
- 版本号同步为 `1.0.2`（Cargo workspace/lock、AOT 运行时版本常量、`RuntimeInfo` 测试、README、安装文档与 Win64 运行时资产）。
- 更新 `editors/README.md` 与 `docs/editor-plugins.md` 的 OpenIDEA 能力描述；`fast-check.ps1 -Paths` 支持逗号分隔路径；全部 `docs/i18n/README-*.md` 版本标记同步到 `1.0.2`。

### Fixed
- 修复 Windows MSVC 构建失败：`crates/wang-aot/src/runtime_types.c` 的 `#pragma intrinsic` 从函数体移到文件作用域（MSVC `C2156`），并重建 Win64 runtime-types 对象。
- 修复 `wasm32-unknown-unknown` 下 `wang-core` 编译失败：按目标平台隔离 `NetRegistry` 字段、宿主字段与 `Net.*`/`Websocket*` 分发（`Net.*` 在 wasm 仍显式不可用），使 `editors / packages` 可继续构建。
- 修复 Git 隔离单测并行修改 `WANG_HOME` 的竞态（串行化环境变量测试，保持常规并行单测）。
- 文档同步：`@WangSymbol` 校验状态与持久身份说明。

### Audits
- `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Batch`：6/6 通过（format、cargo check/test all-targets、stdlib/tests/examples）；记录见 `docs/change-records.md`。
- OpenIDEA 插件独立仓库：`cargo test` 3/3 通过（含新诊断用例），`cargo build --release --target wasm32-wasip2` 成功产出 `wang_openidea.wasm`（约 1.4 MB，本地验证，未上架）。
- `v1.0.1` 发布失败原因与修复已归档；本版本的 Kiri Stable 与 Release 验收结果记录在 `docs/change-records.md`。

## [1.0.1] - 2026-12-26

### Release
- 已创建并推送标签 `v1.0.1`，但 Release 工作流的 `editors / packages` 在 `wasm32-unknown-unknown` 编译 `wang-core` 时失败（`crate::net::NetRegistry` 字段未按目标隔离），因此没有发布任何 release 资产；本版本被 `1.0.2` 取代。标签保留作历史追溯，不覆盖已发布资产（本版本未发布）。

### Added
- WBC 全语言 lowering 扩展：泛型类单态化、float32 值结构字段打印、动态 `Channel.TryReceive` 与 `any` 转换、`Rc`/`Arc`/`Weak`/`Arena` 所有权、窄整数文本插值、类型化全局、`Mock.*`/`Net.*`/`Websocket*`/`Http.*`/`Sys.*` 宿主调用与标量返回、可变未注解整数局部变量；寄存器帧扩到 256 并支持作用域寄存器回收。
- WBC 加载期生成并验证精确 safepoint 栈图；安装/激活库前先验证字节码；注解标量图缓存与普通分发隔离。
- 命名函数不可变别名可调用/传递；`@Specialize` 同类型整数特化支持 `+ - * / %`。
- 持久符号与 schema 身份文档对齐；`@WangSymbol` 校验需求记录（普通 check 校验在 1.0.2 完成）。
- 包管理与热更：`wang update` 受管安装/回滚；安装脚本支持回滚别名与 pwsh 回退；根 `wang.lock` 带冲突保护原子发布。
- F04 Git 获取加固与准入边界（排除源拒绝、传输策略），并新增本地回环 TLS smart-HTTP HTTPS 夹具测试。
- 视图与内存：`MemView` 后备 generation 失效检查贯穿 VM/WBC/AOT，陈旧视图 trap 与 VM 对齐。
- 原生 AOT：宿主 native SIMD 归约与 packed list、`Crypto.Sha512`、`Time.NowUs`、共享 xorshift `Random` 内建、`Io.ReadAllStdin`、`Io.ReadChunk(max)`、`FsSetRoot` 拓宽/迁移、glibc `dlopen` 动态链接修复、可移植 trap 源行、musl `Runtime.Platform` 修复、零工具链 Linux 交叉链接与 Zig 0.14.1 固定。
- 新增 `scripts/fast-check.ps1` 与批量扫描/增量快验证工作规则；新增 `scripts/verify-kiri` 相关固定工具链改进。
- 标准库审计与覆盖补齐（34 个内置包核对；用例增量见测试套件）。

### Changed
- 版本号同步为 `1.0.1`；`wang build-bin --backend vm` 等文档口径统一为 WBC 包。
- 分阶段 push 与仅补丁版本发布规则写入贡献协议；中版本/大版本仍需用户确认。

### Fixed
- 修复 WBC 注解图缓存污染、WBC 分支下 `Sys.*` 操作名支配、WBC 可变局部整数 lowering 等问题。
- 修复 `RuntimeInfo` 版本断言、Win64 runtime-types 资产标记、Kiri 交叉构建 BSS/工具链、Windows MSVC cfg 与 git NUL 配置、Arc 计数竞态测试等。

### Audits
- 内置标准库逐项审计与缺口补齐；`PLAN.md` 重新审核；`docs/foundation.md` 能力范围同步。
- 本地 fast-check、`verify-kiri`（`adba18a3` 上 VM 串行/并行 56871 passed, 2 skipped；native 56871 passed, 0 unsupported）通过；GitHub Release 失败留证。

## [1.0.0] - 2026-12-22

### Release
- 首个正式 `1.0.0` 发布线；线上发布与本地 macOS 打包证据见 [EVIDENCE.md](EVIDENCE.md) 与 `build/local-ci/kiri`。

### Added
- 语言与运行时基座：解释器语义基准、Cranelift 原生 AOT、`WANGWBC1` / `wanglib/1` / `wbc/1` 混合 AOT/WBC 热更容器、无 tracing GC 的显式所有权模型（`rc`/`arc`/`weak`/`arena`）、统一 `Result`/`Panic` 错误模型。
- 类型与布局：Go 风格全称类型（`int`/`int64`/`float64`/`byte`/`string`/`bool`）、`;` 字段、值结构/POD 布局、固定数组、float32x4/int32x4、泛型容器、注解/反射、接口与模块裁剪。
- 工具链：`wang check`/`run`/`test`（VM/native）/`build`/`build-bin`/`build-lib`、WBC 包、Git 包管理与锁、工作区、任务运行器、嵌入 C ABI v2、profiler/analysis、`wang editor` 单文档语义服务、编辑器插件与 TypeScript Wasm API。
- 标准库：34 个内置包（含 fs/os/io/sync/network/server/json/yaml/binary/decimal/bigint/utf8/uri/baseenc/checksum/zlib/logging 等）与官方外部库目录。
- 发行：Windows MSI（x64/ARM64）、Linux 静态 musl（x64/ARM64）、macOS（x64/ARM64）打包与安装脚本。

### Changed
- 废弃并物理删除旧 `WANGLIB\x01/\x02` 源码归档与 `--format` 参数；`WANGWBC1` 成为唯一生产与热更格式。
- 类型名只接受 Go 风格全称，字段分隔符只接受 `;`；不保留历史兼容层。

### Audits
- 1.0.0 发布门禁证据与全量验证记录：见 [EVIDENCE.md](EVIDENCE.md)、[docs/foundation.md](docs/foundation.md)、`openspec/changes/*/verification.md`。

## [0.1.0] - 2026-12-06

### Added
- 首个公开初始发布：语言运行时、工具链与分发站点基座；后续 1.0.0 稳定线在其上重构，详细历史提交见 Git 历史与 [EVIDENCE.md](EVIDENCE.md)。
