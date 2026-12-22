# module-gating — 项目级模块开关、编译期裁剪与 capability 校验

## Purpose

> 范围：`wang.toml [modules]` 声明、profile 选择、check 阶段拒绝、可达性裁剪、产物证明、运行时 capability 断言、WBC `.wanglib` required capability 元数据、section 10 profile 策略快照与预安装校验（剩余缺口：静态路径清单（profile 名诊断已落地））。
> 不含：内置包自身实现（见 `stdlib-platform` / `stdlib-network`）、AOT 代码生成内部（见 [原生构建](../build-profiles/spec.md) / `aot-plugin-host`）。
> 实现现状基线：2026-12-22。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| M1-manifest-model | `[modules]` allow/deny/profiles 清单结构 | [implemented] |
| M2-policy-resolution | deny 优先、profile 覆盖、未列即禁用的解析语义 | [implemented] |
| M3-check-rejection | 禁用模块在 check 阶段结构化报错 | [implemented]（部分：import 与 builtin 命名空间调用；反射按名取 / 插件 manifest 仍 planned） |
| M4-reachability-prune | 入口静态可达性扫描 + 未用禁用模块不进产物 | [implemented]（部分：Wang 模块函数体 / 全局 / 静态数据剔除 + 引用编译期拒绝；运行时按需导入见 module-trimming T11，已写待验） |
| M5-artifact-proof | 产物符号 / 字符串扫描证明禁用模块未进入产物 | [implemented]（部分：对象符号表 / 字符串扫描方法落地；全量 thunk 注册表摘符号随 M6） |
| M6-runtime-capability | VM 启动校验引用模块集合 ⊆ 允许集合，越界结构化拒绝 | [implemented]（VM 装载回查；完整注册表枚举仍 planned） |
| M7-plugin-gating | WBC `.wanglib` 声明所需模块/策略，装载前校验 | [partial]（section 9 `required_capabilities`、section 10 构建 profile 策略快照与 VM/Embed 安装前准入已落地；`wang-host` 路径式 C ABI `with_modules` 与 C 会话 ABI `wang_host_session_create_with_modules` 模块 allow-list 准入已落地；静态路径清单与宿主 `host_policy` 预安装检查已落地） |

---

## Requirements

### Requirement: M1-manifest-model — 清单结构 [implemented]

`wang.toml` MUST 支持 `[modules]` 段：`allow`（模块名数组）、`deny`（模块名数组）、`profiles`（命名 profile 表，每项同样含 `allow` / `deny`）。

- 依据：`crates/wang-core/src/manifest.rs`（`ModulePolicy` / `ModuleProfile`）
- 序列化：与 `[dependencies]` / `[build]` 同级；缺省时为空策略集合。

#### Scenario: M1-manifest-model 场景
- **Given** 清单写 `allow = ["core", "http"]`、`deny = ["gpu"]`，**When** 解析清单，**Then** 策略模型保留两组名单与 profile 表，不报错。

### Requirement: M2-policy-resolution — 策略解析语义 [implemented]

`ModulePolicy::is_allowed(module, profile)` MUST 按以下规则判定：

#### Scenario: M2-policy-resolution 场景
- **Given** 默认 allow `core/http/json`、deny `gpu`；profile `server` allow `core/http/db/otel`，**When** 分别在默认与 `server` 下判定，**Then** `json` 在默认下允许、在 server 下禁用；`gpu` 两种口径均禁用。

**M2-policy-resolution 约束与验证依据**

1. 选中 profile 存在时，其 `allow` 替换默认 `allow`；否则用默认 `allow`。
2. 生效 `deny` = 默认 `deny` ∪ 选中 profile 的 `deny`；deny 始终优先于 allow。
3. 模块不在生效 allow 集合中视为禁用；命中 deny 一律禁用。
4. 策略解析层面：未知 profile 名回退默认集合。CLI 层 `--profile <name>` 在 `validate_profile` 中前置校验，未知名直接报错并列出可用 profile（不静默回退）。

- 依据：`manifest.rs::ModulePolicy::effective_allow` / `is_allowed`；`Project::is_module_allowed` 暴露给调用方。
- 测试：`crates/wang-core/tests/test_module_policy.rs`（默认 / profile / 未知 profile / 同名单 deny 压 allow 四组用例）。

### Requirement: M3-check-rejection — check 阶段结构化拒绝 [implemented]（部分）

检查器 MUST 对禁用模块的引用报告 E_MODULE_DENIED、模块名和源码位置。

#### Scenario: 引用禁用模块

- **WHEN** 引用禁用模块
- **THEN** 检查报 E_MODULE_DENIED。

**M3-check-rejection 约束与验证依据**

被禁用模块的引用在 `check` 阶段产出结构化错误：错误码 `E_MODULE_DENIED` + 模块名 + 声明处 span + 允许列表 note；退出非 0；**不**静默跳过或回退解释器运行。

已落地（2026-12-08 实测）：

- `import <mod>;` 的旧实现仅检查外部包，内置包绕过策略。新约束见 M10，以 M10 为准（已写待验）。
- `mod.*` 形式的 builtin 命名空间调用：`checker.rs::check_call` 在 `check_builtin` 之前判策略，禁用则返回 `Type::Error`。
- 诊断结构：`source.rs::Diagnostic` 新增 `code: Option<String>`；`Diagnostic::error_code(...)` 构造；渲染首行 `error: [E_MODULE_DENIED] <message>`。`code` 为 `None` 时既有诊断格式不变，保持兼容。

仍 planned：

- 反射入口按字符串名取被禁用模块的函数 / 类型：静态不可判定，需运行时反射拦截（随 M6 处理）。
- 插件 manifest 声明所需模块：随 M7 插件车道接入。

- 错误文案是接口一部分：拒绝时带模块名、引用位置与允许列表（note: `allowed modules: ...`）。
- 实测：`--profile web` 下 `Http.Get(...)` 报 `builtin module \`http\` is disabled...`（span 指向调用处）；默认策略下 `Json.Parse(x)` 同样报错；空策略（无 `[modules]` 段）整体放行，不限制任何模块。

### Requirement: M4-reachability-prune — 可达性裁剪 [implemented]（部分）

裁剪以模块和能力域为单位，内部可选择更细优化；被禁用（裁剪）模块的代码和初始化数据 MUST 不进入 native 产物。

#### Scenario: M4-reachability-prune 场景
- **Given** `--prune=json` 且程序调用 `Json.Parse`，**When** `build-bin --backend native`，**Then** 编译期报 `AOT: builtin module \`json\` is pruned ... reference to \`Json.Parse\` cannot be compiled`，退出非 0，不回退 vm bundle。
- **Given** 清单 `[modules] deny=["json"]`，**When** `build-bin --backend native`，**Then** check 阶段报 `E_MODULE_DENIED`（带模块名 + span）；未被引用的被裁模块代码 / 数据不进 native 产物。

**M4-reachability-prune 约束与验证依据**

- 接口已落地：`Build::prune_modules(&HashSet<String>)` 把裁剪名单 union 进 `Build.pruned_modules`；清单 `[modules].deny`（含 profile deny 并集）由 `ModulePolicy::effective_deny(profile)` 透出，CLI `--prune=<name>,...` 追加同名集合。
- AOT 后端（`wang-aot`）据此：跳过被裁模块的用户函数体；被裁模块的全局 / 静态数据从 `.wang.globals` 与 load-time 初始化剔除；可达扫描命中被裁模块函数、或代码生成碰到被裁 builtin 命名空间调用，MUST 编译期报错（不生成调用、不拖到链接期崩），错误带模块名与引用符号。
- 命名匹配：用户文件 / stdlib 模块按源码路径文件名 stem 匹配；builtin 命名空间按调用全名（`<ns>.<fn>`）的前缀匹配。
- 运行时导入按调用绑定（已写待验），最终链接器对未用节的剔除仍需单独证明；解释器 / VM bundle 不做代码剔除，不得宣称已剔除。

### Requirement: M5-artifact-proof — 产物证明 [implemented]（部分）

裁剪生效后，MUST 能扫描产物证明被裁模块的 Wang 侧标识不出现。

- 方法：对照模块清单、模块专属数据标记或初始化副作用、能力域依赖和实际运行结果，记录裁前与裁后体积。保留模块内不逐函数验收。
- 边界：不得将链接后缺少符号名视为已剔除的充分证据。函数与符号细节仅用于排障。见 [module-trimming T11/T12](../module-trimming/spec.md)。

#### Scenario: 裁掉未使用的模块

- **WHEN** 裁掉未使用的模块
- **THEN** 扫描产物时没有其 Wang 标识。

### Requirement: M6-runtime-capability — 运行时 capability 断言 [implemented]（部分）

VM 装载完成后回查：被加载程序引用的模块集合（从 `CheckedProject.resolutions` 的 `Res::Builtin` 命名空间提取）MUST ⊆ 注入的允许集合；越界 MUST 返回结构化诊断（`E_MODULE_DENIED`）并终止装载，不允许只打印警告继续跑。

#### Scenario: 程序引用越出允许集合

- **WHEN** 程序引用越出允许集合
- **THEN** 虚拟机终止装载。

**M6-runtime-capability 约束与验证依据**

- 接线：`Vm::set_allowed_modules(Option<&BTreeSet<String>>)`（`None` = 不设限）；`Vm::load` 在装载全局初始化前回查，违例回滚旧工程并返回 `Vec<Diagnostic>`。CLI `wang run` 从 `Build.allowed_modules` 注入。
- 测试：`crates/wang-core/tests/test_runtime_gate.rs`（受限 VM 拒绝越界模块；不设限放行）。

仍 planned：

- **完整注册表枚举**：builtins 命名空间 / stdlib 包 / 反射暴露模块的全量注册表当前未集中登记（`builtins.rs` 无注册表清单）；运行时只能回查程序静态引用集合。待运行时车道在启动路径注册一份模块清单后，再做“已注册 ⊆ 允许”的全量断言。
- 宿主嵌入 / `.wanglib` WBC 装载路径：`Vm::load_hybrid_module` / `reload_hybrid_module` / watch 热更与 `wang-embed::WangEngine::install_archive` 已按 `required_capabilities` 与归档 section 10 profile 策略在安装前校验 `allowed_modules` / `allow_ffi` / `allow_native_pointer`；`wang-host` 路径式 C ABI 的 `wang_host_run_with_modules` / `wang_host_run_watch_with_modules` 与 C 会话 ABI `wang_host_session_create_with_modules` 已按模块 allow-list 在安装前（会话含后续 apply）校验 `required_capabilities`（拒绝返回 3，无效名单返回 1），未传名单的默认入口保持不限制；完整注册表枚举仍 planned。

### Requirement: M7-plugin-gating — WBC 插件 capability gating [partial]

旧 `WANGLIB\x01` 源码归档 header 的 `required` / `policy` 字段与装载前 `check_capabilities` 校验已随格式物理删除。当前 `WANGWBC1` 容器以可选 section 9 `capabilities` 承载 `Lib2Image.required_capabilities`：`hybrid::build::build_lib2_inner` 从 `project.required_capabilities() ∪ referenced_capabilities()` 收集（含模块根与 `Ffi` / `NativePointer`），排序去重写出；`encode` / `decode` 校验名称非空、唯一且数量 ≤ 4096，非法载荷以 `Lib2Error::InvalidCapabilities` 拒绝。可选 section 10 `policy` 承载 `Lib2Image.policy: Option<ModulePolicy>` JSON 快照：`build_lib2_inner` 在 `build.allowed_modules` 为 `Some` 时写出排序 allow 与排序裁剪 deny（显式空 profile 通过 `profiles.default` 保留），非法 JSON 以 `Lib2Error::InvalidPolicy` 拒绝。

已落地准入：`Vm::load_hybrid_module` / `reload_hybrid_module` / watch 热更用 `check_wbc_capabilities` 同时校验宿主 `allowed_modules`（设置时）与归档内 profile 策略（非默认快照按 `effective_allow(None)`），越界以 `E_MODULE_DENIED`（无 profile 名时文案 `exceeds the archive profile policy`，有 section 11 所选 profile 名时文案 `module <X> not allowed by profile <Y>`）在装载前拒绝；`wang-embed::WangEngine::install_archive` 解码 `Lib2Image` 后以 `admit_wbc_capabilities` 按 `allow_ffi` / `allow_native_pointer`、非空 `host.allowed_modules` 与归档内 profile 策略校验，拒绝返回 `Compile` 3 并保留旧镜像。可选 section 11 `profile` 承载 `Lib2Image.selected_profile` UTF-8 名（非空且 ≤ 256 字节，尾随字节以 `Lib2Error::InvalidProfile` 拒绝），pack sidecar 写出 `module_profile`。

目标契约（已落地）：pack sidecar 记录策略快照、`module_profile` 与 `static_paths`；宿主 manifest 策略通过 `HostPolicy` / `wang_host_run_with_policy` / `wang_host_session_create_with_policy` 预安装检查；按 profile 名诊断 `module <X> not allowed by profile <Y>` 通过 section 11/宿主 profile 落地；section 10 策略快照已在 VM/Embed 安装前强制，拒绝时旧代继续服务并复用回滚路径。

#### Scenario: 新插件请求不允许的模块（部分成立）

- **WHEN** 新 WBC 插件声明需要不被宿主 `allowed_modules` 或归档 section 10 profile 策略允许的 capability（或禁用 `Ffi` / `NativePointer`）
- **THEN** 宿主在安装前以 `Compile` 3 / `E_MODULE_DENIED` 拒绝替换并保留旧插件；归档策略拒绝时按 section 11 所选 profile 名给出 `module <X> not allowed by profile <Y>` 诊断；静态路径清单（section 12）与宿主 `HostPolicy` 已落地

**M7-plugin-gating 约束与验证依据**

- 已落地：`hybrid/container.rs` section 9 `SECTION_CAPABILITIES` / section 10 `SECTION_POLICY` / section 11 `SECTION_PROFILE` 编解码与 `InvalidCapabilities` / `InvalidPolicy` / `InvalidProfile` 拒绝；`hybrid/build.rs` 写出 `required_capabilities`、`policy` 快照与 `selected_profile`；`interp.rs::check_wbc_capabilities`（`load_hybrid_module` / `reload_hybrid_module` / watch）；`wang-embed/src/engine.rs::admit_wbc_capabilities`。
- 测试：`crates/wang-core/tests/wbc_memory_lifecycle.rs`（11 项，含 `vm_hybrid_load_enforces_wbc_capability_policy`、`wbc_extern_call_lowers_to_call_native_and_dispatches_registered_native` 与 `wbc_archive_profile_policy_snapshot_is_enforced_before_load`）、`crates/wang-embed/tests/embed_test.rs::wbc_capability_metadata_enforces_host_allow_list_before_install` / `wbc_extern_callback_binds_and_dispatches` / `wbc_archive_profile_policy_snapshot_is_enforced_by_embed`、`crates/wang-host/tests/wbc_modules.rs`（4 项）、`hybrid/container.rs` capability/policy/profile 编解码正反例。
- 现状与剩余缺口：容器在 section 11 携带所选 profile 名（归档策略拒绝时给出 `module <X> not allowed by profile <Y>` 诊断），在 section 12 携带静态路径清单（宿主 `allowed_paths` 安装前预检）；`wang-host` 路径式 C ABI 的 `with_modules` 入口与 C 会话 ABI `wang_host_session_create_with_modules` 已提供模块 allow-list 预安装准入，未传名单的默认入口保持不限制；WBC extern 宿主回调在安装时绑定 `EmbedHost` 回调并由 `register_host_fn` 刷新，未绑定调用返回运行时错误。
- 构建期保证：`wang build --mode lib --profile NAME` / `wang build-lib --profile NAME` 用所选 profile 完成检查与 lowering（见 build-profiles），归档记录所需 capability 集合与 section 10 profile 策略快照，并记录所选 profile 名（section 11）。
- `crates/wang-core/tests/wanglib_gate.rs` 仍覆盖源码/VM 模块策略（`build_script` + `Vm::set_allowed_modules`），不能替代 WBC 归档 gate。
- 已落地：宿主进程把自身工程 manifest 的 profile 策略作为 `host_policy` 通过 `wang-host::HostPolicy` / `wang_host_run_with_policy` / `wang_host_session_create_with_policy` 传入执行预安装检查（归档 section 10 快照、section 11 profile 名诊断与 section 12 静态路径清单）；check 阶段对禁用模块引用的结构化报错仍属 M3。

**诊断机器可读**

`Diagnostic.code` 携带稳定错误码，命名规范 `E_<UPPER_SNAKE>`。当前已落地 / 待登记：

| 错误码 | 类别 | 状态 |
|---|---|---|
| `E_MODULE_DENIED` | 模块策略拒绝（import / builtin 命名空间 / 运行时越界） | [implemented] |
| `E_TYPE` | 类型不匹配 | [planned] |
| `E_UNDEFINED` | 未定义符号（变量 / 函数 / 别名） | [planned] |
| `E_ARITY` | 调用参数个数或类型不匹配 | [planned] |
| `E_AOT_UNSUPPORTED` | AOT 后端不支持的构造 | [planned] |

`wang check` / `wang run` 支持 `--error-format json`；每条诊断输出一行 JSON，字段固定：

```json
{"code":"E_MODULE_DENIED","severity":"error","message":"...","file":"main.wang","line":2,"column":5,"end_line":2,"end_column":13,"notes":[]}
```

- 单工程 `wang check --error-format json` 的失败 stderr MUST 只含 JSON 诊断行，不追加文本汇总。无位置信息（包括发现工程或选择 profile 时失败）时 `file` / `line` / `column` / `end_line` / `end_column` 为 `null`。这不是 `check --json` 的单文档，不变更工作区汇总或其他命令。
- 同一输入两次运行 JSON 必须逐字节相同（字段顺序、notes 顺序固定）；确定性由 `tests/test_diagnostic_json.rs` 断言。
- 默认文本格式不变；`--error-format` 缺省为 `text`。

**跨车道接口备忘**

- core 已暴露：`Project::is_module_allowed(module: &str, profile: Option<&str>) -> bool`；`ModulePolicy::effective_allow(profile) -> BTreeSet<String>`。
- 已接入：`Build::prune_modules(&HashSet<String>)`（裁剪集合 union 进 `Build.pruned_modules`）；AOT 后端按可达性剔除被裁模块函数 / 全局 / 静态数据，引用编译期拒绝。运行时按需绑定已写待验，最终制品的符号与数据仍待核验。
- 已接入：loader 导入判定、checker builtin 命名空间调用判定（M3 主体）；VM 装载回查（M6）。
- 待反射 / 运行时车道：反射按名取禁用模块的拦截；集中登记 builtin 命名空间 / stdlib 包 / 反射模块全量注册表。
- 已接入 host / 插件车道：`Vm::load_hybrid_module` / `reload_hybrid_module` / watch 热更与 `wang-embed::WangEngine::install_archive` 按 WBC section 9 `required_capabilities` 与 section 10 profile 策略执行安装前准入，`wang-host` 路径式 C ABI `with_modules` 入口与 C 会话 ABI `wang_host_session_create_with_modules` 按模块 allow-list 执行安装前准入；已落地：section 11 profile 名诊断、section 12 静态路径清单、宿主 `HostPolicy` 与 C ABI `wang_host_run_with_policy` / `wang_host_session_create_with_policy` 预安装检查（M7）。

### Requirement: M9-explicit-prune — 显式裁剪不能降级
`build-bin --prune` MUST 接受逗号分隔的非空名称，按 ASCII 大小写无关方式匹配模块文件名（不带扩展名）或内置命名空间。与清单禁止集合取并集；显式请求与 VM 模式互斥，auto 不得退回 VM。

#### Scenario: 不执行被裁模块的初始化器
- **WHEN** 导入一个只含未引用全局量的模块并显式裁剪
- **THEN** 原生文件不含该全局量的唯一字符串，保留其余模块的输出。

#### Scenario: 拒绝伪裁剪
- **WHEN** 要求 VM 打包并指定裁剪列表
- **THEN** 退出非零，说明裁剪需要 native。

### Requirement: M10-stdlib-import — 标准库包与模块策略
正式工具链 MUST 先按模块策略检查包名，再解析内置或外部来源。无策略默认开放；受限工程按默认或所选 profile 的 allow 放行且 deny 优先。按包名而不是别名检查每条导入，包括传递导入；不能用别名、脚本入口或已加载缓存规避检查。包名与宿主命名空间是独立授权项，文件导入不按文件名猜包权限。编译期拒绝须带 E_MODULE_DENIED 和导入位置。受限 VM 在初始化前复核实际包导入与命名空间。WBC 容器已记录 required capability 集合（section 9，含模块根与 `Ffi` / `NativePointer`）与构建 profile 策略快照（section 10，`Lib2Image.policy`），受限 VM 与 Embed 安装前按 `allowed_modules` / `allow_ffi` / `allow_native_pointer` 及归档内 profile 策略校验，`wang-host` 路径式 C ABI 的 `with_modules` 入口与 C 会话 ABI `wang_host_session_create_with_modules` 按模块 allow-list 校验；静态路径清单已在 section 12 记录并由 Embed `allowed_paths` / 宿主 `HostPolicy` 安装前预检；归档 section 11 记录所选 profile 名并用于 `module <X> not allowed by profile <Y>` 诊断。

#### Scenario: 禁用已注册内置包
- **WHEN** 默认或所选 profile 禁用 bigint，入口或依赖用别名导入
- **THEN** 在导入处拒绝并报告真实包名；构建该归档时在 lowering 前失败，不写出归档。WBC 装载侧已按 required capability 元数据与归档 section 10 profile 策略执行 `allowed_modules` 预安装校验；静态路径清单（section 12）与宿主 `HostPolicy` 预安装检查已落地（M7）。

### Requirement: M11-lazy-package — 只取已用包的源码
内存构建 MUST 按实际导入读取嵌入源码。重复别名共享一个模块；显式归档链接优先。未导入的库不因注册就生成模块或加入用户归档，不能将此视作 VM 宿主二进制已移除注册表。

#### Scenario: 最小工程
- **WHEN** 内存入口没有导入，或使用两个别名指向同一内置包
- **THEN** 前者只含入口模块，后者只增加一份包模块及其实际依赖。

### Requirement: M12-watch-policy-transaction — 源码热更的模块策略事务

`wang run --watch` MUST 在同一个候选中发布受检查的程序和本次解析的生效模块授权集合。VM 在根入口安全点按当前已安装策略做比较：相同或更窄的集合可进入装载，默认开放可以收窄；增加模块或把受限策略改为默认开放 MUST 以 `E_HOT_RELOAD_POLICY_WIDEN` 拒绝并提示重启。即使候选程序不使用新权限，也不能扩大生效集合。

VM MUST 在候选初始化前核对其真实引用模块是否符合候选策略。候选程序、hot 状态、已安装策略与重载计数一同提交；检查、迁移或初始化失败时仍保留旧代和旧策略。清单改动是供装载的候选策略，不是对正在运行的旧代码或已打开资源的即时撤权。归档监听与宿主提供的不携带策略的候选沿用已安装策略。

#### Scenario: 仅清单收窄并尝试回升

- **WHEN** 不改源码，收窄允许集合并使该代成功装载；随后把集合恢复为更宽，或者删除受限策略
- **THEN** 前一次提交新程序与收窄策略；后一次给出 `E_HOT_RELOAD_POLICY_WIDEN`，不运行被拒绝候选，不回退为启动时的授权。

#### Scenario: 收窄候选初始化失败

- **WHEN** 候选策略收窄且引用都合法，但其初始化失败
- **THEN** 旧程序、旧状态与旧授权继续作用；后续不扩大旧授权的合法候选仍可装载。后续成功收窄时，没有新策略的候选仍必须满足已经收窄的授权。

### Requirement: M13-discovered-manifest — 本地工程发现不能绕过清单授权

直接文件入口沿既有父目录范围寻找 `wang.toml`，目录入口只探查给定工程根。只有当前清单目录项确实不存在，才可继续既有查找或使用无清单项目默认值。找到的清单 MUST 可读、是常规文件（可经有效链接解析），并通过现有 TOML 与清单类型检查。发现失败、读取失败、失效链接、非普通文件或解析失败 MUST 报出对应路径，不得退回父清单、合成开放清单或执行项目。

#### Scenario: 有效的父清单不能遮蔽损坏的最近清单

- **WHEN** 直接运行子目录下的源文件，最近的 `wang.toml` 无法读取或解析，而父目录中另有有效清单
- **THEN** 非零退出并报告最近清单的错误；只有清单目录项不存在时才继续原有父级查找。目录入口上的清单错误也不能退化为无清单项目。

#### Scenario: 源码监听中的损坏清单

- **WHEN** 已运行的源码 watcher 发现当前清单被改为无法读取或解析的文件
- **THEN** 本次重建在创建候选前失败，旧程序、hot 状态与已安装授权仍保留；清单恢复后可按既有不可扩权规则重新检查和装载。

### Requirement: Direct file discovery is independent of relative entry spelling

A direct source-file invocation MUST search from the file's containing directory up through all of its ancestors, not stop at the caller's working directory. For a single checkout, equivalent absolute, bare and nested relative names MUST resolve to the same package root, dependency base, module policy and checked native source fingerprint. A discovered root MUST NOT be an empty path. The explicitly selected file remains the entry. Directory invocations keep their existing package-root rules.

#### Scenario: Invoke the same file from a package root and from a nested directory
- **WHEN** a source file uses a local dependency declared in an ancestor manifest whose default entry is another file
- **THEN** absolute, package-relative and bare file paths select that source, use the ancestor's dependency and produce equal checked native source fingerprints

#### Scenario: Parent module policy and lock apply to a bare filename
- **WHEN** a source file below a package is invoked from its containing directory
- **THEN** a disallowed reference or invalid package lock produces the same rejection as an absolute invocation instead of using synthetic open-package defaults

#### Scenario: A nearer manifest is damaged
- **WHEN** a child manifest between the source folder and a valid package root cannot be parsed
- **THEN** direct source discovery reports that nearer manifest without falling back to the outer package
- **AND** a relative path to a manifest below the working directory keeps a relative diagnostic location

### Requirement: Native exclusion by a checked direct package
An explicit native `--prune=pkg:KEY` MUST select the exact checked direct package owner without changing authorization.

#### Scenario: Equal display names and overlapping declarations
- **WHEN** two external packages share a display name, version and file names, and several application dependency keys resolve to one of them
- **THEN** the selector uses the case-sensitive declared key in the application's checked package imports, not a local alias, stem, display name or load order
- **AND** all loaded source modules of that owner are excluded together across aliases; another owner and shared transitive or embedded packages remain unless separately excluded

#### Scenario: The request has no proven owner
- **WHEN** a selector resolves only in a dependency, only as an alias, to a virtual library, to a mixed file/package boundary or to no unique external source entry
- **THEN** native planning refuses before cache lookup or object emission rather than guessing or producing a VM bundle

#### Scenario: Authorization and retained references still win
- **WHEN** a selected package imports a denied dependency or a remaining initializer or reachable call uses an excluded declaration
- **THEN** checking still rejects denied imports and native compilation still rejects retained references; neither case publishes a new native product

#### Scenario: Legacy selectors and cache are separate
- **WHEN** a bare module selector, manifest deny or another exact package request is used on the same graph
- **THEN** existing bare stem and builtin matching stays ASCII case-insensitive, manifest policy is not reinterpreted, and the native cache binds the exact package key set in a separate domain
- **AND** successful native retention rows expose a deterministic exclusion reason or null; actual initialized behavior and product bytes remain separate evidence

### Requirement: Enforce the checked embedder's embedded package ceiling

An opted-in checked C engine MUST enforce its own embedded package ceiling on source admission before any candidate initialization or migration. WBC archive admission (`load_archive` / `hot_reload`) enforces the engine's non-empty `allowed_modules` / `allow_ffi` / `allow_native_pointer` against the container's `required_capabilities` and enforces the container's baked build profile policy snapshot (section 10) before install, returning `Compile` 3 and keeping the previous image on refusal; the engine still validates WBC container target/ABI/integrity before install.

#### Scenario: Source admission agrees on actual package authority

- **WHEN** a checked engine supplies a nonempty list of registered embedded package names
- **THEN** source admission MUST check each named edge and its transitive edges, including calls through aliases
- **AND** a linked package's selected source must equal the engine's own embedded bytes for that package, not merely share a name, path or archive label
- **AND** the host MUST independently recheck the checked graph before adopting it; WBC containers carry required capability metadata and a baked build profile policy snapshot (section 10) checked against `allowed_modules` and `effective_allow(None)` before install; profile-name diagnostics are recorded in section 11 (M7); the static path list is recorded in section 12 and prechecked before install

#### Scenario: Unproven input does not change live state

- **WHEN** a candidate selects an ungranted package or an unproven owner, a fallback file or an ambiguous edge
- **THEN** the checked embedder MUST report a compile refusal without starting its globals or callbacks, rewriting the result slot, or replacing the previous live generation

Legacy initialization and checked zero-count initialization retain their previous behavior. This first role does not authenticate arbitrary external packages or control builtin namespaces, host callback registration, raw DLL imports, or filesystem access.
