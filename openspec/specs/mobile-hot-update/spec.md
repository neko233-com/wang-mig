# mobile-hot-update — Android / iOS WBC 热更交付

## Purpose

> 范围：目标标记的 `.wanglib` WBC 容器（`WANGWBC1` / `wanglib/1`）、整代替换与热状态保留、签名 WBC 更新与防回滚、宿主嵌入契约、平台合规边界与当前实机能力。
> 不含：JNI / Objective-C 桥接实现、下载传输、生产签名密钥管理、回滚编排；这些属于宿主应用。
> 实现：`crates/wang-core/src/hybrid/{container,build,vm,execution,update}.rs`、`crates/wang-core/src/wanglib/{target,watch}.rs`、`crates/wang-cli/src/main.rs`（`build-lib --target`）、`crates/wang-host/src/{lib,wbc_session,session_abi}.rs`、`crates/wang-embed/src/engine.rs`；文档 [`../../../docs/mobile-hot-update.md`](../../../docs/mobile-hot-update.md)。
> 旧 `WANGLIB\x01` 源码归档与 `WANGLIB\x02` 冷帧已从生产路径删除；生产链只接受 `WANGWBC1`，下载型热更禁止 native slab。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-targets | 平台标记与 WBC 容器 target 字段 | [implemented] |
| R2-archive | WBC 整代替换、热状态保留与签名更新/回滚 | 基础替换 [implemented]；签名更新 API [partial]（feature `publisher-archives` 夹具与 `hybrid::update`）；设备/商店证据另计 |
| R3-host-contract | Android JNI / iOS C ABI 宿主契约 | [partial]（`mobile/` 桥接源码 + `wang-host` ABI 1；App 打包/设备宿主未验收） |
| R4-compliance | App Store / Google Play 合规约束 | [partial]（发行边界已写，本机/模拟器验证即可，物理设备/商店签名非门禁） |
| R5-boundaries | 当前不承诺项 | [implemented] |
| R6-target-gate | 容器 target 解码、签名更新目标匹配与宿主角色校验 | [partial]（decode/签名更新已校验；通用 host/Embed 安装前的宿主角色准入尚未实现） |
| R7-typed-archive-deployment | WBC 部署标签、consumer admission 与拒绝顺序 | 容器/标签解析 [implemented]；通用 host/Embed 角色准入 [planned] |

---

## Requirements

### Requirement: R6-target-gate — 宿主校验与监听生命周期 [partial]

WBC 容器 MUST 携带 target 标签；`Lib2Image::decode` MUST 用 `ArchiveTarget::parse_tag` 解析并在装载前拒绝未知 target（`Lib2Error::BadTarget`）。`wang_host_run` / `wang_host_run_watch`（及 `with_modules` 变体）与通用 Embed 入口 MUST 只接受 `WANGWBC1`，并在安装前拒绝 `WANGLIB` 魔数。签名 WBC 更新 MUST 在安装前由 `admit_wbc_update` 核对载荷 target 与 `HotUpdateHost.target` 精确一致。

当前缺口 [planned]：通用 `wang_host_run[_watch]`（含 `with_modules` 变体）、`HostedArchiveSession` 与 `wang-embed` 的 WBC 安装路径尚未按宿主角色拒绝“合法但目标不匹配”的已知 target（例如把 `android` 容器交给桌面宿主）。

监听线程只能把通过校验的候选发往 VM，不得提前报告迁移成功；宿主入口返回前 MUST 停止并回收监听线程，包含运行失败路径。

#### Scenario: 错误的移动目标
- **WHEN** 向签名更新 admission 提供 Android 载荷而已配置 iOS 宿主目标
- **THEN** 返回 `E_UPDATE_TARGET` 且不安装载荷；**WHEN** 容器 target 标签未知（如 `windows`），**THEN** `Lib2Image::decode` 返回 `BadTarget` 且不执行。
- **当前已知缺口**：向通用 `wang_host_run` 提供合法 `android` WBC 时不会按桌面角色拒绝；该路径按 [planned] 记录，不作为已实现目标门禁。

#### Scenario: 结束监听
- **WHEN** watch 的 main 正常返回或发生运行错误
- **THEN** 在 C 调用返回前通知线程退出并等待回收，不保留跨调用后台任务。

### Requirement: R1-targets — 平台标记与 WBC 容器 target [implemented]

`wang build-lib --target server|android|ios` MUST 把目标平台写入 `WANGWBC1` 头部的 target 标签（大小写不敏感接受 `server` / `android` / `ios`，`app` 与编译三元组被拒绝）；未知 target MUST 报错并拒绝打包。`android` / `ios` 构建 MUST 通过严格完整 WBC 门禁（`ExecutionContract::for_wbc_build(...).require_strict_wbc()`），存在未降低或跳过函数时不得写出归档或 sidecar。

- 依据：`hybrid/container.rs`（头部 target 字符串 / `ArchiveTarget::tag/parse_tag`）、`wanglib/target.rs::ArchiveTarget::parse_library_option`、`hybrid/execution.rs::require_strict_wbc`、`crates/wang-cli/src/main.rs::cmd_build_lib_lib2`
- 约束：`android` / `ios` 标记只表示“该归档面向该平台宿主”，不是原生二进制签名；移动端包禁止携带 native slab，下载热更由 `admit_wbc_update` 拒绝 native slab/非完整 WBC。
- 实测口径：`build_lib2_format.rs::mobile_release_requires_complete_wbc_lowering` 断言不完整 lowering 以 `E_WBC_INCOMPLETE` 失败且无输出；`mobile_release_accepts_complete_wbc_lowering` 断言完整 lowering 输出 `target=wanglib-android`、`archive_format=1`、`wbc_complete=true`；`archive_target_wire_and_cli_names_remain_different` 覆盖 CLI 名称与 wire tag 拒绝。

#### Scenario: R1-targets 场景
- **Given** 可完整降低的源工程，**When** `wang build-lib . --target ios -o build/game.wanglib`，**Then** `Lib2Image::decode` 得到 `target = ios`，退出码 0。
- **Given** 旧 `WANGLIB\x01` / `WANGLIB\x02` 文件或未知 target 归档，**When** 读取/装载，**Then** 在安装前拒绝，不默认按 `server` 解释旧源码归档。

### Requirement: R2-archive — WBC 整代替换、热状态保留与签名更新 [基础 implemented；签名更新 partial]

`.wanglib` MUST 为 `WANGWBC1` WBC 程序容器：保存 `wangmeta`、WBC 字节码、栈图与可选 `wbc-program/1` 程序段；不存源码归档 JSON 头或源码载荷，不存原生机器码（可选 native slab 仅首发，热更禁止）。加载新归档 MUST 校验容器后以整代替换方式改绑方法槽，保留同 `(module, name)`、同 `RegType` 的 `hot var` 全局值；加载失败 MUST 保留旧代、旧全局与旧方法表，不进入半更新状态。

- 依据：`crates/wang-core/src/hybrid/container.rs::Lib2Image`、`hybrid/vm.rs::{HybridRegistry::load,prepare_load,install_prepared,GlobalStorage::copy_hot_from}`、`interp.rs::{load_hybrid_module,reload_hybrid_module}`、`hybrid/update.rs`、`hybrid/vm.rs::load_signed_update`
- 约束：替换是整代 WBC 模块级，不做函数级增量补丁，不保留旧代导出作为新调用目标；旧代库仅为在途帧保留至 `drain_archived`；方法表 `rebind` 的 generation MUST 严格递增。
- 约束：WBC 路径仅复制匹配的同名同类型 `hot var`，不执行源码 VM 的 class/容器字段级 schema 迁移；不兼容字段迁移需要源码热更或冷启动。
- 约束：签名下载更新走 `wang_core::hybrid::update`：Ed25519 封套鉴权（feature `publisher-archives`）、严格完整 WBC/禁止 native slab、target/ABI 精确匹配、security epoch 单调防回滚；先装载预检再提交 epoch，任何失败保留旧代与旧 epoch。密钥分发/轮换、受保护持久存储接线、下载编排与移动商店验收仍属宿主和平台证据。
- 测试证据：`interp/hybrid.rs::main_vm_loads_calls_and_reloads_hybrid_module`、`hybrid_watch_reloads_and_restarts_main_preserving_hot_globals`、`hybrid/vm.rs` 的 signed update transactional/list rollback 用例、`wang-cli/tests/watch_archive.rs`、`wang-embed/tests/d07_client_archive.rs`。

#### Scenario: R2-archive 场景
- **Given** 已装载 v1 WBC 归档的 VM，**When** 载入校验通过的 v2 WBC 归档，**Then** 新代导出可调用、旧代导出不再作为新调用目标，兼容 `hot var` 保留旧值。
- **Given** 损坏/截断/旧 `WANGLIB` 魔数/初始式失败的候选，**When** 热更，**Then** 旧代方法与热状态保持可用，不重启进程。

### Requirement: R3-host-contract — Android JNI / iOS C ABI 宿主契约 [partial]

移动宿主 MUST 在专用线程调用选定的 VM ABI，并负责校验归档与失败回滚。主机桥接源码、句柄化 Embed ABI 与可发布 App 是不同证据，不能相互代替。归档不得携带或加载原生动态库。

#### Scenario: 核对当前桥接源码

- **WHEN** 追踪仓库中 Kotlin/JNI 和 Swift 的调用
- **THEN** 它们调用路径型 `wang-host` ABI 1 的 `wang_host_run` / `wang_host_run_watch`，这些入口只接受 `WANGWBC1`，不提供任意函数调用或句柄化 Embed 绑定。

#### Scenario: 以后验收设备宿主

- **WHEN** 验收 Android 或 iOS 应用
- **THEN** 分别记录实际 SDK、设备、宿主库/ABI、包内 WBC 归档和调用、失败及生命周期结果；仅有源码或桌面归档校验不得标为实机通过。

### Requirement: R4-compliance — App Store / Google Play 发行边界 [partial]

iOS App Store 默认方案 MUST 将改变功能的 Wang 代码随已审核应用提供，开发重载不得进入默认发行配置。面向 Google Play 的远程解释执行 MUST 单独核对实际平台 API、权限及内容策略。WBC 归档加载测试或签名均不得代替商店政策与审核。

#### Scenario: iOS 发行配置不把开发热更当作发行许可

- **WHEN** 验收默认 iOS 发行候选
- **THEN** 改变应用功能的 Wang 代码在审核包内，远程功能代码加载路径禁用；解释执行或不调用私有 API 本身不证明符合 [Apple 指南 2.5.2](https://developer.apple.com/app-store/review/guidelines/#software-requirements)。

#### Scenario: Android 单独验收解释器和商店交付

- **WHEN** 评估 Google Play 版本的外部解释脚本
- **THEN** 按 [设备和网络滥用政策](https://support.google.com/googleplay/android-developer/answer/16559646) 核对实际受限桥接与运行内容；不把解释器例外当成下载 dex 或原生库的授权。

### Requirement: R5-boundaries — 当前不承诺项 [implemented]

移动端热更 MUST 被描述为“目标标记 WBC 容器 + WBC 解释执行 + 宿主集成”，MUST NOT 描述为“已生成移动端运行时”或“已交付源码归档热更”；JNI / Objective-C 桥接、下载器、生产签名密钥与信任提供者、灰度与回滚编排 MUST 标为宿主侧待办；本机 Simulator/Emulator/Kiri 与物理设备/Play 签名分开记录；后者不是 1.0.0 门禁，不阻塞发布。

- 依据：本规格 R3/R4 状态 `[partial]`；仓库已有 `mobile/android` / `mobile/ios` 桥接源码，但未提供预编译移动端二进制或设备签收。
- 约束：发布说明不得声称 Android/iOS 可直接运行 `.wanglib` 而无需宿主嵌入；`WANGLIB\x01/\x02` 旧格式不再支持。
- 约束：移动端性能关键路径仍走 AOT；热更代码是 WBC 解释执行。
- 约束：新增移动端能力前 MUST 先补本规格与宿主契约测试。

#### Scenario: R5-boundaries 场景
- **Given** 用户询问“iOS 能否直接下载 `.wanglib` 运行”，**When** 查看当前交付，**Then** 回答默认 iOS 发行把功能代码随应用提交；只有桌面 WBC 校验、签名更新 API 与桥接源码，未证明 iOS 设备运行或商店审核。

### Requirement: R7-typed-archive-deployment — WBC 部署标签、consumer admission 与拒绝顺序

The WBC writer, CLI, VM, native plugin and Embed MUST share checked deployment roles without treating native compiler triples as archive tags. The CLI library command keeps case-insensitive `server` / `android` / `ios` names, rejects `app` and native triples, and records canonical target metadata in the pack sidecar. Container decode MUST validate magic, ABI, target tag, section hashes and whole-image digest before installation; legacy `WANGLIB` magic and invalid ABI/target MUST be rejected before any installation attempt.

Current admitted deployment scope [partial/planned]: the container decode validates known tags, and signed WBC updates enforce exact payload target == host target. General host/Embed admission of known-but-mismatched targets before install is not yet implemented and must not be claimed as a complete target gate.

#### Scenario: Decode rejects legacy magic, bad ABI or unknown target before install
- **WHEN** a candidate has `WANGLIB` magic, mismatched WyABI/WBC ABI, unknown target tag, section hash mismatch or digest mismatch
- **THEN** the corresponding legacy/ABI/target/integrity error appears before any code or global initialization is installed (host/Embed/CLI report non-WBC magic before decode; `Lib2Image::decode` reports container errors before `Vm::load_hybrid_module`)
- **AND** a rejected candidate does not replace already installed WBC state

#### Scenario: Signed update rejects a wrong host target
- **WHEN** a signed WBC envelope carries a known target different from `HotUpdateHost.target`
- **THEN** `admit_wbc_update` returns `E_UPDATE_TARGET` before installing the payload or advancing the security epoch

#### Scenario: The library command keeps its public deployment names
- **WHEN** the command accepts case-insensitive server/mobile names or encounters the internal app tag or a native triple
- **THEN** successful output keeps its existing canonical target metadata and unsupported inputs do not create an archive
