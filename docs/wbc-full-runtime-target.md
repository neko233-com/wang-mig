# WBC 全语言运行时目标架构

状态：目标设计，不是已完成实现。

## 0. 版本裁决（2026-12-21）

Wang 没有需要长期兼容的外部历史包，因此不保留“源码 wanglib/1 → hybrid wanglib/2”的版本演进叙事。最终发布规范重置为唯一的 **wanglib/1 = WBC 全语言二进制程序包**；不存在面向用户的 wanglib/2、`--format 1|2` 双格式或旧源码归档兼容承诺。

为避免开发期旧魔数和新格式互相误判，WBC 容器使用独立 wire magic `WANGWBC1`，文档和 pack sidecar 的产品格式名仍为 `wanglib/1`、`runtime=wbc/1`。旧 `WANGLIB\x01` / `WANGLIB\x02` 的编解码、CLI `--format`/旧分支、host/embed 旧装载路径和旧源码归档测试夹具已从生产路径物理删除；生产链只接受 `WANGWBC1`，解码器对 `WANGLIB` 前缀返回旧版本拒绝，测试仅保留拒绝用例，禁止新增旧格式引用。

本文定义 Wang 替代 Unity IL2CPP + HybridCLR 组合时的生产级边界。当前 `hybrid::bytecode` 与 lowering 已覆盖核心标量、对象、集合、字符串、泛型、任务和热更路径，但仍有覆盖缺口；剩余缺口包括全语言 lowering 覆盖、内存生命周期/并发硬化；物理 Android/iOS 设备与 Play 签名不再作为门禁，本机 iOS Simulator/Android Emulator/APK/JNI 与 Kiri 证据即可；生产信任提供者 `TrustProvider`、durable `FileRollbackStore` 与受保护会话 `ProtectedUpdateSession` 已落地（feature `publisher-archives`）。已落地：WBC `extern fn` 宿主回调绑定（安装时绑定 `EmbedHost` 回调、`register_host_fn` 刷新、未绑定报错）、section 10 构建 profile 策略快照（`Lib2Image.policy`，VM/Embed 安装前强制）、section 11 所选 profile 名（`Lib2Image.selected_profile`，归档策略拒绝时用于 `module <X> not allowed by profile <Y>` 诊断）、section 12 静态路径清单（`Lib2Image.static_paths`，Embed `allowed_paths` 与宿主 `HostPolicy` 预检）、`wang-host` 路径式 C ABI `with_modules` / `wang_host_run_with_policy` 与 C 会话 ABI `wang_host_session_create_with_modules` / `wang_host_session_create_with_policy` 准入。在全语言 lowering、运行时桥接、内存/并发验证和差分门禁完成前，不得把目标设计当成已验收证据。

## 1. 与 IL2CPP / HybridCLR 的对应关系

| Unity/C# 方案 | Wang 目标 | 职责 |
|---|---|---|
| C# Compiler + Roslyn IL | Wang frontend + checker + WBC lowering | 编译期完成解析、类型检查、泛型实例化决策和 IR 降级 |
| HybridCLR interpreter / metadata | WBC runtime + WangMeta | 加载可移植 WBC、类型元数据、函数表、异常表、调试符号并解释执行热更代码 |
| IL2CPP AOT | Wang Native AOT / Cranelift backend | 对发布包内稳定热点生成目标平台机器码 |
| IL2CPP + HybridCLR 混合执行 | WBC baseline + optional native slab | 未 AOT 的函数走 WBC；已生成且 target/ABI 匹配的 native 段可直接执行，并可回退 WBC |
| CoreCLR/GC 与 C# 对象模型 | Wang runtime/value model + 引用槽/stackmap（无 GC） | 字符串、集合、class、接口、异常、async 状态机、任务和跨边界句柄 |
| Assembly/DLL | `wanglib/1` WBC 容器（`WANGWBC1`）+ 签名封套（容器内签名 section 仍待实现） | 模块、WBC、元数据、native 优化段、资源、版本和签名统一分发 |

WBC 单独只对应“可移植 IL + 解释器”部分。只实现字节码编码，不等于达到 IL2CPP + HybridCLR 的完整生产效果。

## 2. 发布物边界

当前实现已进入版本重置后的 `WANGWBC1` 容器与 `wanglib/1` / `wbc/1` 命名（见 `crates/wang-core/src/hybrid/container.rs`）。`wang build-lib` / `build --mode lib` 生成 `wangmeta` + `wbc-scalar/1` + stackmap + `wbc-program/1` + 可选 section 9 `capabilities` + 可选 section 10 `policy`（不写诊断源码段）；旧 `WANGLIB\x01`/`\x02` 与 `--format` 已从 core/CLI/host/embed 生产路径删除，只保留拒绝路径；`wang_host_run[_watch]`、`wang run`、`WbcArchiveWatch`、`wang-embed`、`build-bin --backend vm` 均从 WBC 容器/程序段加载。剩余工作见 §6。

wanglib/1 section 规划：

| ID | Section | 状态 | 用途 |
|---:|---|---|---|
| 1 | `wangmeta` | 已有 | 类型、字段、方法、布局哈希、泛型/接口元数据 |
| 2 | `wbc-scalar/1` | 已有 | 当前标量/基础对象 WBC 方法切片 |
| 3 | stackmap | 已有 | 引用槽和 safepoint 描述（无 GC；用于边界/校验/诊断） |
| 4 | diagnostic source | 可选（build 不写） | 诊断源码；不参与执行，旧源码载荷不再作为执行输入 |
| 5 | `vm-source-archive/1` | 已删除 | 迁移期 section 已从容器编解码、镜像结构和递归打开链移除，不再接受 |
| 6 | `wbc-program/1` | 已有（持续补全） | 全语言 WBC 程序段：模块、类型、函数、常量池、全局、导入、异常/async/debug 映射；lowering 覆盖缺口仍在 |
| 7 | `native-slab/<triple>` | 容器编解码已有；构建接线待实现 | 可选 AOT 机器码与符号/重定位信息；按 target/ABI/CPU/布局摘要校验；下载热更禁止携带 |
| 8 | assets | 可选（decode 跳过） | 资源索引或资源包 |
| 9 | capabilities | 已有（可选） | `required_capabilities`：模块根与 `Ffi` / `NativePointer` 能力名，构建期由 `required ∪ referenced` 排序去重生成；非空唯一且 ≤4096，空列表不写段；VM/Embed 在安装前按宿主策略校验 |
| 10 | policy | 已有（可选） | `Lib2Image.policy: Option<ModulePolicy>` JSON 快照：`build.allowed_modules` 为 `Some` 时写出排序 allow 与排序裁剪 deny（显式空 profile 通过 `profiles.default` 保留）；非法 JSON 以 `Lib2Error::InvalidPolicy` 拒绝；VM/Embed 在安装前按 `effective_allow(None)` 强制（`E_MODULE_DENIED` / `Compile` 3） |
| 11 | profile | 已有（可选） | `Lib2Image.selected_profile: Option<String>` UTF-8 所选构建 profile 名（非空、≤ 256 字节，尾随字节以 `Lib2Error::InvalidProfile` 拒绝）；VM/Embed 在归档 profile 策略拒绝时给出 `module <X> not allowed by profile <Y>`；pack sidecar 写出 `module_profile` |
| 12 | static_paths | 已有（可选） | `Lib2Image.static_paths: Vec<String>` 构建期可静态判定的 `Fs` 路径字面量/常量拼接（排序去重，非空唯一且 ≤4096 条、单条 ≤4096 字节，非法以 `Lib2Error::InvalidStaticPaths` 拒绝）；Embed 安装前按 `allowed_paths` 预检，`wang-host` `HostPolicy` 在 open/apply 预检；pack sidecar 写出 `static_paths` |

容器内签名 section 仍未实现且未占用 section ID；当前签名更新由独立 `hybrid::update` 封套承担（feature `publisher-archives`，生产信任提供者/受保护会话已落地；本机/模拟器验收即可，物理设备另计）。

section 必须携带独立版本、长度和 SHA-256。未知 required section 拒绝加载；未知 optional section 可跳过。

## 3. `wbc-program/1` 最小表结构

所有多字节整数使用小端；所有长度有上限；字符串使用 UTF-8 并记录字节长度。

1. **Module table**：模块 ID、名称、入口标记、导入边、模块策略哈希。
2. **Type table**：闭合类型、泛型实例、数组、可空/联合、函数签名和布局哈希。
3. **Function table**：函数 ID、模块、名称、签名、寄存器数、参数映射、异常表、调试行号、代码段偏移。
4. **Constant pool**：整数、浮点、字符串、字节串、类型句柄、函数句柄和静态数据。
5. **Import table**：宿主函数、Wang 库函数、模块导出和能力名；按名称+签名+能力版本解析。
6. **Code section**：固定或紧凑变长指令编码；跳转目标使用指令偏移，加载期验证后可转内部 PC。
7. **Exception table**：try/catch/finally 范围、异常类型、处理 PC 和展开动作。
8. **Async/resume table**：await 点、状态机槽位、取消和调度恢复元数据。
9. **Debug section（可选）**：WBC PC 到 Wang 源文件/行/列、变量名和内联帧映射。

WBC 指令集必须版本化。加载器在执行前完成：magic/版本、容器摘要、签名、target、最低 host ABI、能力白名单、模块策略、寄存器类型格、确定赋值、跳转边界、调用签名、常量池边界、异常表和恢复点校验。

## 4. 全语言运行时能力清单

WBC 不能只覆盖算术循环。达到 Tour 和真实游戏逻辑至少需要：

- 字符串、字节串、格式化、UTF-8 边界和常用字符串内建；
- list、map/set、queue、tuple、record、class、interface、enum、inline sum；
- 泛型单态化或运行时类型实例化，避免 HybridCLR 式 AOT 泛型元数据补丁；
- 异常抛出、捕获、finally、错误值和堆栈映射；
- 闭包、upvalue、委托/函数值和动态分发；
- `async/await`、Task、调度器、取消、超时、join/when-all 和跨 await 引用存活；
- JSON/YAML/时间/随机/集合算法等标准库绑定；
- 文件、网络、存储、日志等宿主能力的权限声明和 C ABI 稳定绑定；
- 热更代际、旧帧保留、句柄代际、状态迁移、回滚和激活记录。

宿主对象继续使用稳定 `u64` 句柄跨 WBC/原生边界，句柄包含 generation，避免热更后悬垂引用和 ABA 复用。

## 5. AOT 与移动端策略

- WBC 是 Android/iOS 都允许的可移植执行基线；下载型热更包不以下载原生机器码作为主方案。
- Native AOT 段用于随 App 编译、签名和发布的性能热点；target triple、CPU feature、Wang ABI、布局哈希或运行时版本不匹配时回退 WBC。
- iOS 模拟器和 Android 模拟器（APK/JNI 或原生 C ABI harness）通过即可作为无真机签名/设备时的验收证据。
- release 移动构建使用严格模式：若存在未降低函数、缺失宿主能力或 target 不一致，则构建失败；不存在源码归档回退路径。server 目标允许产出带 lowering 缺口报告的 WBC 容器（sidecar `execution.wbc_complete=false`），不得据此宣称移动严格完整；`build-bin --backend vm` 同样要求完整 WBC lowering。

## 6. 完成定义与当前状态

完成 WBC 全语言发布需要同时满足以下条件；各条状态如下，不得把目标写成已完成：

1. [已实现] `wang build-lib --target ios|android` 生成 WBC `wanglib/1` 容器（`WANGWBC1`），不嵌入源码型 VM 归档；移动目标通过 `ExecutionContract::require_strict_wbc` 拒绝不完整 lowering。
2. [已实现] `wang_host_run[_watch]`、`wang run`、`WbcArchiveWatch`、`wang-embed`、`wang-host` 会话与 `build-bin --backend vm` 全部从 WBC 容器/程序段加载；旧 `WANGLIB\x01/\x02` 在生产入口安装前拒绝。
3. [部分] `examples/*.wang` 全部 67 个示例通过 `build-bin --backend vm` 完整 lowering（`wbc_examples_corpus` 回归）；Net/Http/WebSocket、`Sys.*` 标量返回、Mock、Rc/Arc/Arena、窄化全局与浮点数组字面量、作用域寄存器回收均由 VM/WBC 差分夹具覆盖；加载期同时校验 safepoint 栈图精确覆盖（帧宽、Ref/标量槽与方法类型格一致）及 program 异常/resume 表边界。全量 Tour/VM 语料的输出、异常、堆栈、取消、热更对拍仍在持续补齐，不能宣称全量通过。
4. [部分] class、集合、字符串、JSON/YAML、async/Task、模块策略已有部分 lowering/运行时用例；WBC 归档已通过 section 9 携带 required capability 元数据、通过 section 10 携带构建 profile 策略快照、通过 section 13 携带显式 schema/字段持久身份（`wsch1:`/`wfld1:`，需 `[package].stable_id`，解码校验后由 `Lib2Image.schema_identities` 暴露），并在 VM/Embed 安装前按宿主策略与归档策略校验；WBC extern 回调绑定、`wang-host` 路径式 C ABI `with_modules` 与 C 会话 ABI `wang_host_session_create_with_modules` 模块 allow-list 准入已落地；静态路径清单（section 12）与宿主 manifest `host_policy` 预安装检查已落地（`HostPolicy`、`wang_host_run_with_policy`、`wang_host_session_create_with_policy`；见 `module-gating` M7、`hot-reload-modules` R14）。
5. [已实现本地验收] iOS Simulator、Android Emulator/APK/JNI、Kiri Linux/Windows 验证已覆盖；物理设备与 Google Play 签名/政策不作为 1.0.0 门禁，具备时仅作额外加固。
6. [待补] 包体、启动耗时、解释执行吞吐、AOT 命中率和内存占用的改前后基准；内存生命周期/并发硬化仍按 `ownership-memory`/`gc-memory` 跟踪。
7. [已实现] 旧 `WANGLIB\x01/\x02` 编解码、CLI `--format`/旧分支与旧源码归档测试夹具已物理删除；内部和集成测试夹具直接构造 `WANGWBC1`（并保留旧魔数拒绝用例）。

加载期验证补充：`build.rs` 为每个 lowered 方法生成精确 safepoint 栈图（所有调用/内建/抛出一致性点及异常处理器入口/清理 PC），`LoadedLib::from_image` 在安装前核对栈图版本、pc、帧宽及 Ref/标量槽类型，并要求实际所需 safepoint 集合与栈图完全一致（缺失/多余/重复/非 safepoint 条目均拒绝）；同时校验 WBC program 的异常表与 async resume 表 PC/寄存器边界、函数 exception_table 下标及 catch 类型存在于镜像类型表。

已实现的补充范围：`hybrid::update` 提供签名 WBC 更新 admission（Ed25519 封套、目标/ABI 精确匹配、严格完整 WBC、禁止 native slab、security epoch 防回滚与原子 rollback store；feature `publisher-archives` 夹具）；`TrustProvider` 多 key 受众绑定与轮换、`FileRollbackStore` fsync 持久化、`ProtectedUpdateSession` 原子验证/预检/提交/安装已落地；平台签收以本机/Kiri/模拟器可复现证据为准；物理设备与商店签名非门禁。

## 7. 推荐实施顺序

1. [基础已有，持续校验] 固化 `wbc-program/1` wire schema、版本协商、错误码和容器 section；继续增加结构/摘要/未知 section/边界与拒绝用例。
2. [进行中] 建立 IR → WBC lowering 的函数级框架和差分测试 harness；先覆盖纯函数、控制流、类字段和集合，再补异常/闭包/泛型/async/跨模块。
3. [进行中] 把标准库/宿主能力改为显式 import 绑定，避免 WBC 解释器反向依赖整个 CLI；section 10 profile 策略快照、section 11 profile 名诊断、section 12 静态路径清单、extern 宿主回调、`wang-host` `HostPolicy` 与 `with_modules` / `wang_host_run_with_policy` / `wang_host_session_create_with_modules` / `wang_host_session_create_with_policy` 准入已落地。
4. [进行中] 迁移 async/异常/闭包/泛型和热更状态，逐类替换当前高层 IR 解释执行；WBC 热更当前仅复制同名同类型 `hot var`，字段级 schema 迁移不适用于 WBC 路径。
5. [待推进] 接入 native slab 与 Cranelift parity；保留 WBC fallback，并把原生段限制在随 App 发布的签名基线内。
6. [部分] 移动 release 严格模式与模拟器 CI 已有；受保护 rollback 存储与签名更新生产信任提供者已落地；完整 `benchmarks/run.ps1` 多平台基准与包体/吞吐基准仍待。
7. [已完成] 删除公开 format1、section 5 源码载荷和端上二次 parse/typecheck 路径。

当前不能把第 1 步或现有 WBC opcode 集合宣称为“全语言一步到位”；第 2–6 步是编译器、运行时和移动工程的连续迁移专项。
