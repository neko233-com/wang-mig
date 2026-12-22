# aot-plugin-host — AOT 宿主内嵌 VM 与 `.wanglib` 插件槽

## Purpose

> 状态：`[partial]`。宿主库 `crates/wang-host`、hosted AOT 和 Windows x64 自链接 PE 分别验收。构建时携带宿主不等于链接器接通了装载入口；移动端与签名仍为 `[planned]`。
> 背景：Cranelift 是唯一原生后端。原生程序的机器码与内嵌 VM 加载的 `.wanglib` 是两条独立的执行路径。替换模块不会改写原生机器码。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-slot | AOT 宿主模块槽与 `.wanglib` 装载 | `[partial]`（桌面 cdylib） |
| R2-state | `hot var` 状态迁移 | `[implemented]`（VM 语句边界） |
| R3-integrity | 包 ABI 版本、签名/校验和 | `[partial]` |
| R4-safety | 活跃帧保护、两阶段切换与失败回滚 | `[partial]` |
| R5-platform | 桌面/移动端可用面与合规 | `[planned]` |

## 已实现（桌面）

- `crates/wang-host` 是 `cdylib`，导出 `wang_host_run` / `wang_host_run_watch` / `wang_host_run_with_modules` / `wang_host_run_watch_with_modules` / `wang_host_abi_version`，以及 C 会话 ABI 的 `wang_host_session_create` / `wang_host_session_create_with_modules` / `wang_host_session_tick` / `wang_host_session_apply` / `wang_host_session_drop` / `wang_host_session_abi_version`；使用 `wang-core` 的 `Vm`、`StdHost`、`hybrid::{Lib2Image,WbcArchiveWatch}` 与 `Vm::load_hybrid_module` / `run_hybrid_main_watch`。入口只接受 `WANGWBC1`，旧 `WANGLIB\x01/\x02` 在安装前拒绝。`with_modules` 入口（含 `wang_host_session_create_with_modules`，默认 `wang_host_session_create` 保持不限制）在安装前（会话含后续 apply）按模块 allow-list 校验 WBC `required_capabilities`（拒绝返回 3，无效名单返回 1），并同时强制归档 section 10 profile 策略；未传名单的默认入口保持不限制。
- hosted 运行时的 `wang_plugin_bootstrap` 检查 `WANG_PLUGIN`，按需通过 `LoadLibraryA` 或 `dlopen` 加载 `wang_host`，校验 ABI 后执行整包。`WANG_PLUGIN_ONCE=1` 只跑一次，默认 watch。未设置 `WANG_PLUGIN` 时执行原生入口。Windows x64 自链接 PE 使用 Win32 引导同一 Rust 宿主 ABI，并独立验收。
- `wang build --target native` 与 `wang build-bin --backend native` 共用 Cranelift。宿主能力须按链接器和目标单独验证。`--no-plugins` 产物不得加载外部模块，也不应因 `WANG_PLUGIN` 被设置而改变原生入口行为。
- 验收：以同一份源码构建启用和关闭插件宿主的程序。分别记录默认入口、设置 `WANG_PLUGIN` 和 `WANG_PLUGIN_ONCE=1` 时的输出与退出码。仅能构建程序，不算插件装载或状态迁移通过。

## Requirements

### Requirement: R1-slot — AOT 宿主模块槽 [partial]（桌面 hosted）

AOT 宿主 SHALL 在启动时通过 `WANG_PLUGIN` 安装 WBC `.wanglib`，并通过 `wang_host_run_watch` 监听整代替换；`WANG_PLUGIN_ONCE=1` 只安装一次。`.wanglib` MUST 以 `WANGWBC1` 容器解码通过魔数/ABI/target/摘要/镜像/程序/栈图/slab 校验；旧 `WANGLIB` 魔数或损坏候选必须拒绝并返回诊断，不得安装或执行源码。通用路径当前对合法但目标不匹配的已知 target 尚无宿主角色准入（见 [移动宿主 R6/R7](../mobile-hot-update/spec.md)）；签名更新由 `hybrid::update` 单独核对目标。显式 `install/replace/uninstall/list` C ABI 为后续扩展。

- 依据：`crates/wang-aot/src/lib.rs`、`crates/wang-aot/src/runtime.c`、`crates/wang-host/src/lib.rs`、`crates/wang-core/src/hybrid/{container,vm}.rs`、`crates/wang-core/src/wanglib/{target,watch}.rs`。
- 约束：AOT 产物不得依赖外部 `wang` CLI 才能热更。
- 约束：模块槽至少支持一个业务模块；多模块隔离为后续扩展。

#### Scenario: R1-slot 场景
- **Given** AOT 服务进程已启动，**When** 设置 `WANG_PLUGIN=room.wanglib` 启动，**Then** 模块入口被执行并输出 `room-42`。
- **Given** 同一槽已装载 v1，**When** 把 `room.wanglib` 替换为 v2，**Then** watcher 装载 v2，旧模块函数不可再调用。

### Requirement: Native plugin archive content observation

The native plugin watcher MUST use the exact archive bytes passed to its decoder for observation identity. It MUST keep the existing native-plugin admission checks and VM commit boundary. One-shot launch MUST NOT start an observer.

#### Scenario: Preserve live state across ordinary archive observations
- **WHEN** an embedded Win64 player observes a touched archive with identical bytes
- **THEN** it MUST NOT restart the running plugin
- **AND WHEN** a checked compatible replacement preserves length and modification time
- **THEN** it MUST install it at the VM boundary, preserving hot state, and still reject a later incompatible candidate without replacing the running plugin

### Requirement: Windows x64 self-linked player bootstrap

A Windows x64 self-linked player with an explicit plugin MUST check the packaged host ABI before invoking it with the UTF-8 archive path. It MUST use only the embedded host, or a sibling host when no trailer exists. It MUST fail without running the native entry if the requested host or archive cannot load. A player with plugins disabled or no requested plugin MUST use its native entry.

#### Scenario: Explicit embedded plugin loads and replaces in the same process
- **WHEN** a self-linked executable is launched with a supported `.wanglib` and a matching packaged host, then the archive is replaced while watching
- **THEN** it runs the replacement in the existing process; the native entry is not executed.

#### Scenario: Wrong host or archive target is rejected
- **WHEN** the embedded host lacks the expected ABI, the sibling host is missing, or the archive target is not supported
- **THEN** startup exits nonzero with a diagnostic and does not run the native entry.

#### Scenario: Default native and disabled plugin behavior
- **WHEN** no plugin is requested or the executable was built with `--no-plugins`
- **THEN** the native entry runs without loading the host.

### Requirement: R2-state — `hot var` 状态迁移 [implemented]（WBC 路径：同名同类型复制）

WBC 热更时 SHALL 在存在同 `image_id` 旧库时复制 `(module, name)` 与精确 `RegType` 都匹配的显式 `hot var` 全局值；不匹配时新代使用自身初始化值。普通全局重置。WBC 路径不做源码 VM 的字段级 schema 迁移，也不以类型变更拒绝整代（仅在方法表绑定期失败时回滚）。

- 依据：`crates/wang-core/src/hybrid/vm.rs::{GlobalStorage::copy_hot_from,prepare_load,install_prepared}`、`interp/hybrid.rs::hybrid_watch_reloads_and_restarts_main_preserving_hot_globals`
- 约束：只迁移显式 `hot var`；普通全局重置。
- 约束：对象/容器跨模块引用需要稳定句柄或显式记录迁移，WBC 当前仅复制原始槽值，不提供通用类对象 schema 迁移。

#### Scenario: R2-state 场景
- **Given** v1 的 `hot var generation: i32 = 7`，**When** 装载 v2，**Then** v2 读到 `generation=7`。
- **Given** v2 把 `generation` 改成 `string`，**When** WBC 替换，**Then** 旧值不被复制到新类型槽位（采用 v2 初始化值）；若候选装载/初始化/方法表提交失败，则旧代继续服务。

### Requirement: R3-integrity — WBC 容器 ABI、目标与完整性 [partial]

`.wanglib` WBC 容器 MUST 带 `WANGWBC1` 魔数、WyABI 版本、target 标签、section 哈希与整包 SHA-256；装载器 `Lib2Image::decode` MUST 校验魔数/版本/ABI/target/section 哈希/整体摘要、`WangImage`、栈图数量与内容、可选 `wbc-program/1` 与 native slab（target/ABI）。未知 ABI、损坏摘要/段/镜像/程序/栈图 MUST 拒绝且不安装。通用 host/Embed 入口当前未按宿主角色拒绝已解码的已知 target 偏差（签名更新 admission 会精确核对 target）；旧 `WANGLIB\x01/\x02` 魔数拒绝。WBC 容器不承载包名/版本/签名段；签名与防回滚由 `hybrid::update` 的独立更新封套承担（feature `publisher-archives`，生产信任提供者已落地，平台验收另计）。

- 依据：`crates/wang-core/src/hybrid/container.rs::Lib2Image::decode`、`hybrid/update.rs`、`wanglib/watch.rs`、`crates/wang-host/src/lib.rs`
- 约束：完整性校验默认开启；不得静默忽略损坏包或回退到源码归档。
- 约束：签名/防回滚不是默认 `wang_host_run` 行为，宿主必须显式接入可信验签与 rollback store。

#### Scenario: R3-integrity 场景
- **Given** 一个被截断或篡改摘要的 `.wanglib`，**When** 装载，**Then** 返回 `Truncated` / `DigestMismatch` / `SectionHashMismatch` 等错误，进程不崩溃、旧代继续服务；host/Embed/CLI 在解码前先拒绝非 `WANGWBC1` 魔数，`Lib2Image::decode` 在安装前完成其余容器校验。
- **Given** 旧 `WANGLIB\x01/\x02` 文件，**When** 宿主入口装载，**Then** 在安装前拒绝（退出码 2）。
- **Given** 已签名的 `target=android` 载荷交给配置为 iOS 的 `HotUpdateHost`，**When** `admit_wbc_update` 校验，**Then** 返回 `E_UPDATE_TARGET`。

### Requirement: R4-safety — 活跃帧保护与代际切换 [partial]

watch 线程只把通过 `Lib2Image::decode` 的 WBC 候选发布到 `WbcReloadSlot`；VM 在 WBC 语句边界安全点（`Op::Nop` 的 `poll_reload`）取候选。`HybridRegistry::load` 在提交前完成导入解析、候选全局初始化与装载预检；提交时方法表逐槽 `bind`/`rebind`（generation 严格递增），失败恢复已改绑槽位快照。旧代库归档至 inflight 帧退出后由 `drain_archived` 回收；句柄表跨 reload 保持，旧代句柄或由其他引擎/已释放句柄按代际拒绝。

- 依据：`crates/wang-core/src/hybrid/vm.rs::{HybridRegistry::load,prepare_load,install_prepared,drain_archived,poll_reload}`、`hybrid/bytecode.rs`（`Op::Nop`）、`crates/wang-core/src/wanglib/watch.rs`
- 约束：不得在 WBC 调用中途替换；嵌套宿主调用仍按原代完成。
- 约束：失败候选不得改变当前方法表、全局存储或已观测指纹；拒绝后旧模块继续服务。

#### Scenario: R4-safety 场景
- **Given** 一个长请求正在执行 v1，**When** 发布 v2，**Then** 当前在途帧继续用归档的 v1 完成，后续调用走 v2，旧代在无在途帧后回收。
- **Given** v2 容器解码、初始化或方法表提交失败，**When** 尝试切换，**Then** 旧代与热状态继续服务，错误写入 stderr / 诊断通道（`[wang] WBC hot-swap rejected: ...` 或宿主诊断）。

### Requirement: R5-platform — 平台与合规 [planned]

桌面（Windows/macOS/Linux）SHALL 优先支持；Android 在平台政策允许范围内支持动态模块；iOS MUST 遵守无 JIT、下载代码限制，默认只允许随包/签名模块。

- 依据（目标）：`docs/mobile-hot-update.md`、App Store 规则
- 约束：不得提供绕过平台签名的加载路径。
- 约束：移动端宿主必须显式选择“仅本地模块”或“允许远程模块”，后者需要产品/法务评审。

#### Scenario: R5-platform 场景
- **Given** iOS 宿主配置为 `local-only`，**When** 尝试装载远程下载的 `.wanglib`，**Then** 拒绝并给出合规诊断。
