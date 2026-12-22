# engine-runtime — 引擎对象模型、系统调度与复制钩子

## Purpose

> 范围：游戏引擎侧的组件注册表、系统分阶段调度、网络复制属性、序列化钩子与世界/场景生命周期。
> 不含：注解语法与 `reflect.*` 读取能力本身（见 [`../annotations-reflection/spec.md`](../annotations-reflection/spec.md) R1–R6）、协程与线程模型（见 [`../coroutines/spec.md`](../coroutines/spec.md)）、JSON/YAML 值模型（见 [`../stdlib-serialization/spec.md`](../stdlib-serialization/spec.md)）。
> 实现：规划层；当前运行时仅有 class 实例（`Value::Obj`）与静态反射元数据，无引擎注册表。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-component-registry | `@component` 实体组件注册 | [planned] |
| R2-system-scheduling | `@system(phase, order)` 分阶段调度 | [planned] |
| R3-replication | `@replicated(rate)` 复制属性 | [planned] |
| R4-serde-hooks | 组件序列化/反序列化钩子 | [planned] |
| R5-world-lifecycle | 世界/场景生命周期与实体管理 | [planned] |
| R6-reflection-only | 不得依赖反射之外的魔法 | [planned] |
| R7-embed-abi | 嵌入宿主版本化 C ABI | [partial] |

> 本 capability 全部为目标契约；落地前 MUST NOT 在文档或 README 中写成已支持。所有注解参数经 [`../annotations-reflection/spec.md`](../annotations-reflection/spec.md) R8 约定的 `reflect.*` 读取。

---

## Requirements

### Requirement: R1-component-registry — `@component` 实体组件注册 [planned]

目标契约：标注 `@component` 的 class SHALL 被引擎识别为组件类型；引擎维护实体 ID 到组件实例集合的注册表，提供按类型查询、挂载与卸载组件的运行时入口。

- 依据：当前 `Value::Obj` 仅持有字段表与类名；`Reflection.types` 已保留 `@component` 注解（annotations-reflection R4），但无运行期注册表
- 约束 1：组件身份与字段读取 MUST 基于 `Reflect.Fields` / `Reflect.FieldType` / `Reflect.FieldGet`，不得假定编译器生成专门的实体表示。
- 约束 2：组件实例生命周期与 [`../gc-memory/spec.md`](../gc-memory/spec.md) R4 的根集规则对齐：注册表视为 GC 根。
- 约束 3：`@component` 参数（如 `order`、`priority`）的键名与默认值规则尚未定稿。

#### Scenario: R1-component-registry 场景（目标）
- **Given** `@component(order = 10) class Enemy { hp: i32, }`，**When** 引擎启动扫描反射元数据并注册组件类型，**Then** 可按 `Enemy` 查询到组件定义；运行时可创建实体并挂载该组件实例。

### Requirement: R2-system-scheduling — `@system(phase, order)` 分阶段调度 [planned]

目标契约：标注 `@system(phase = "update", order = 1)` 的函数 SHALL 按阶段（如 `init` / `update` / `late_update` / `render`）分桶，桶内按 `order` 升序每帧调用；无 `order` 时取默认值。

#### Scenario: R2-system-scheduling 场景（目标）
- **Given** `@system(phase = "update", order = 1) fn move() { }` 与 `@system(phase = "update", order = 2) fn collide() { }`，**When** 目标调度器跑一帧 update 阶段，**Then** `move` 先于 `collide` 执行。

**R2-system-scheduling 约束与验证依据**

- 依据：annotations-reflection R3 的命名参数回退规则；当前解释器只支持按需调用函数，无帧循环调度器
- 约束 1：阶段名与排序参数 MUST 通过 `Reflect.Get("fn", "system", "phase")` / `Reflect.Get(..., "order")` 读取；参数缺失的回退规则在落地 changes 中定义。
- 约束 2：系统函数当前 MUST 为自由函数（与 [`../coroutines/spec.md`](../coroutines/spec.md) R2 的启动目标限制一致）；方法形式的系统支持属于后续扩展。
- 约束 3：系统执行顺序 MUST 可判定：同阶段同 order 的顺序由注册顺序决定，不依赖 HashMap 遍历次序。

### Requirement: R3-replication — `@replicated(rate)` 复制属性 [planned]

目标契约：标注 `@replicated(rate = 20)` 的字段或组件 SHALL 被标记为网络复制属性；`rate` 为每秒同步次数，引擎按节流频率收集变化并下发。

- 依据：字段级注解已可经 `Reflect.FieldAnnotations` / `Reflect.FieldGet` 读取（annotations-reflection R6）；当前无网络同步通道
- 约束 1：复制元数据只读自反射；字段不存在于组件定义时 MUST 被诊断而非静默忽略。
- 约束 2：复制值 MUST 走 [`../stdlib-serialization/spec.md`](../stdlib-serialization/spec.md) 的 json 值模型；不可序列化类型（Map/Set/Queue 原生容器）的复制规则待定。
- 约束 3：当前无客户端/服务端身份划分，`rate` 取值校验（0、负、非整数）规则未定义。

#### Scenario: R3-replication 场景（目标）
- **Given** 组件字段 `@replicated(rate = 20) pos: f64,`，**When** 目标复制层扫描字段注解，**Then** 读取到 `rate = "20"` 并按 20 次/秒节流同步该字段。

### Requirement: R4-serde-hooks — 组件序列化/反序列化钩子 [planned]

目标契约：组件 SHALL 能序列化为 json 值（字段快照）并从 json 值恢复；钩子命名、默认字段映射策略与自定义覆写方式在 changes 中定稿。

- 依据：当前只有 `json.*` 自由函数与方法，无对象↔json 的双向映射内置；class 字段经反射可读
- 约束 1：序列化 MUST 保留字段名与类型可判定信息；反序列化失败 MUST 产生诊断而非部分填充。
- 约束 2：循环引用组件（[`../gc-memory/spec.md`](../gc-memory/spec.md) R3）的序列化行为未定义，落地时 MUST 明确拒绝或展开策略。

#### Scenario: R4-serde-hooks 场景（目标）
- **Given** 已挂载的 `Enemy` 组件实例，**When** 目标序列化钩子导出 json，**Then** json 对象含 `hp` 等字段；从该 json 恢复出的新实例字段值一致。

### Requirement: R5-world-lifecycle — 世界/场景生命周期与实体管理 [planned]

目标契约：引擎 SHALL 提供世界（World）与场景（Scene）概念：世界初始化、场景进入/退出、实体生成与销毁；生命周期回调通过注解函数登记。

- 依据：当前 VM 入口为 `fn main`（[`../language-core/spec.md`](../language-core/spec.md) R13），无场景栈与实体表
- 约束 1：生命周期回调的注解名（如 `@on_enter` / `@on_exit`）与参数约定未在本规格定稿。
- 约束 2：场景退出时其持有的实体与组件 MUST 从注册表移除，注册表之外的引用释放规则对齐 GC 根集。

#### Scenario: R5-world-lifecycle 场景（目标）
- **Given** 目标世界加载场景 `level1`，**When** 场景进入，**Then** 注册的 `@on_enter` 回调按序执行；退出时 `@on_exit` 回调执行，场景实体全部注销。

### Requirement: R6-reflection-only — 不得依赖反射之外的魔法 [planned]

引擎运行时 MUST 仅以已实现的 `reflect.*` API 与注解元数据为输入来源；不得假定编译器为引擎生成特殊代码、字节码分支或运行期隐藏类型。

- 依据：annotations-reflection R5/R6（反射只读、不提供写入或注册能力）；checker 无引擎专用校验分支
- 约束 1：若引擎需要反射尚不提供的能力（如运行期注册类型、写回注解），SHALL 先在 annotations-reflection capability 立项，再回到本规格落地。
- 约束 2：引擎注解的未知名校验对齐 annotations-reflection R7 的当前行为（不报错、静默保留）。

#### Scenario: R6-reflection-only 场景（目标）
- **Given** 引擎注册表初始化，**When** 遍历 `Reflection.types/functions` 读取注解，**Then** 全部组件/系统/复制信息来自反射元数据，无编译器注入的隐藏表。

### Requirement: R7-embed-abi — 嵌入宿主版本化 C ABI [partial]

目标契约：嵌入层 SHALL 提供版本化稳定 C ABI：句柄化引擎实例、eval / call / WBC 归档加载（`WANGWBC1`）/ 热更 / 宿主函数绑定 / 诊断回调；实例状态不跨句柄共享；`shutdown` 后重建不得残留旧全局与热变量。旧 `WANGLIB` 源码归档不在支持范围。

#### Scenario: R7-embed-abi 场景（已落地）
- **Given** 两个引擎实例交错调用各自脚本，**When** 分别查询同名函数，**Then** 各自返回本实例结果，函数表 / 全局 / 输出缓冲互不串扰。
- **Given** 实例 A 已加载脚本并调用成功，**When** `shutdown` 后新建实例 B，**Then** B 上调用 A 的函数返回 `NO_FUNCTION`，旧全局不可见。
- **Given** 载入损坏或不兼容的热更 WBC 归档（`WANGWBC1`），**When** `hot_reload` 被拒绝（`Runtime` 4），**Then** 旧程序、兼容热状态和旧函数调用继续服务；非 `WANGWBC1`/旧 `WANGLIB` 魔数返回 `Compile` 3 且在安装前拒绝。

**R7-embed-abi 约束与验证依据**

- 依据：`crates/wang-embed/`；ABI 表与错误码见 [`../../../docs/embedding.md`](../../../docs/embedding.md) 第 6 节
- 约束 1：1.0 前只保留一份最终 C ABI 与 `wang_embed_init` 初始化入口；`wang_embed_abi_version` 仅为当前协议标识，不做旧版本协商、尺寸握手或历史兼容层。
- 约束 2：字符串 MUST 按各入口的 UTF-8 字节长度规则解释。`WangValue.s_len` 为零即空串，允许内含 NUL；记录 API 的名称使用显式长度。旧源码、名称、键和 `sandbox_root` 入参在非空指针配零长度时按 NUL 结尾读取；`allowed_modules` 每项也须以 NUL 结尾。宿主须在下次调用同一引擎或销毁前复制返回字符串；诊断和回调实参只在回调期间借用。
- 约束 3：v1 的数组、List、Map、Set、Queue 和 class 实例结果只能通过不透明值句柄共享，MUST NOT 导出布局或隐式扁平化。顶层 JSON 结果按 `OBJ` 分类并登记令牌，不等于 class；不支持嵌套 JSON 的显式持有。直接函数引用和其他 v1 不支持的结果 MUST 返回不支持状态。
- 约束 4：单线程模式 MUST 不阻塞宿主线程；OS 线程协程池 gating 与 wasm32 协作调度队列属于 core 侧后续项。
- 约束 5：诊断回调经 `WangError` 提供 `code / module / path / message`。不得靠 panic 冒泡跨边界；无效策略在构造引擎前返回错误，非所有错误状态都附带诊断。
- 已落地：多实例隔离、domain reload、结构化错误回调、宿主函数绑定（源码 `eval` 与 WBC 归档路径）、WBC `WANGWBC1` 归档装载（`load_archive` / `wang_embed_load_bytecode`）与整代热更回滚（`hot_reload` / `wang_embed_hot_reload`）、单线程 host 阻塞降级、FS 沙箱路径与符号链接逃逸拦截、源码装载前 FFI 与原生指针能力准入，以及 WBC section 9 `required_capabilities` 与 section 10 profile 策略快照的安装前准入：`WangEngine::install_archive` 解码 `Lib2Image` 后按 `allow_ffi` / `allow_native_pointer`、非空 `host.allowed_modules` 与归档内 profile 策略（`effective_allow(None)`）校验，拒绝返回 `Compile` 3 并保留旧镜像（`admit_wbc_capabilities`）；`Vm::load_hybrid_module` / `reload_hybrid_module` / watch 热更按宿主 `allowed_modules`（设置时）与归档内 profile 策略以 `E_MODULE_DENIED` 拒绝。WBC `extern fn` 声明以 `MethodFlags::NATIVE` 进入镜像，`install_archive` 绑定 `EmbedHost` 回调、`register_host_fn` 刷新绑定，未绑定调用返回运行时错误。`WANGWBC1` 容器在 section 11 记录所选 profile 名并用于 profile 名诊断，在 section 12 记录静态路径清单供宿主安装前预检；`wang-host` 路径式 C ABI 的 `wang_host_run_with_modules` / `wang_host_run_watch_with_modules` 与 C 会话 ABI `wang_host_session_create_with_modules` 在安装前（会话含后续 apply）按模块 allow-list 校验 `required_capabilities`（拒绝返回 3，无效名单返回 1），未传名单的 `wang_host_run[_watch]` 与默认 `wang_host_session_create` 保持不限制。`WANGLIB` 旧魔数在安装前以 `Compile`/错误拒绝。Linux C fixture 由 `tests/embed-c-fixture-linux.sh` 验证，Windows x64 动态库与独立 C 宿主由 `tests/*.ps1` 验证。
- 未落地：任意容器跨引擎传输与热迁移、通用 FFI 类型闭包、WebGL wasm 宿主桥接与浏览器内逐值一致验证；静态路径清单与宿主 `host_policy` 预安装已落地。

#### Scenario: R7-embed-abi 拒绝空参数和无效策略
- **WHEN** 宿主以空配置或空输出槽调用 `wang_embed_init`，或配置包含无效模块/路径策略
- **THEN** 库 MUST 返回 `WANG_ERR_NULL` (1) 或 `WANG_ERR_INVALID` (2)，不得调用配置回调、构造引擎或改写输出槽

#### Scenario: R7-embed-abi 交付一个引擎
- **WHEN** 宿主提供有效配置和独立可写的对齐输出槽
- **THEN** `wang_embed_init` 成功时取得一个须调用一次 `wang_embed_shutdown` 的引擎

#### Scenario: R7-embed-abi 显式持有子项
- **WHEN** 宿主用借用的 getter 读取容器或对象子项
- **THEN** 分类值 MUST NOT 暴露内部对象指针或自动转交子项令牌；支持的子项可通过 `wang_embed_value_retain_index` 或 `wang_embed_value_retain_key` 单独持有，选中标量或 JSON 则返回 6，不改输出槽
- **AND** 宿主在原引擎上分别释放结果令牌和每个成功持有的令牌；释放父项或替换其字段不撤销独立持有。用其他引擎或再次释放返回 9。

### Requirement: ER-dotnet-hot-reload — C# host hot and cold loads are distinct

The C# host wrapper MUST route `HotReload` to `wang_embed_hot_reload` and `LoadBytecode` to the cold `wang_embed_load_bytecode` entry point.

#### Scenario: A .NET host loads three runtime versions in one engine
- **WHEN** it hot-loads a compatible `WANGWBC1` archive followed by an incompatible or corrupt archive
- **THEN** compatible hot state is retained and the rejected archive leaves the last compatible state serving
- **AND** an explicit subsequent cold load initializes the newly loaded globals from scratch

### Requirement: Managed v1 admission and callback ownership

The official C# wrapper MUST check the native ABI version before initialization and accept only v1. On a serialized, non-reentrant engine it MUST keep each active host delegate and the current diagnostic delegate alive through synchronous use. Only successful native replacement, clearing the diagnostic callback or completed shutdown may retire the corresponding managed root.

#### Scenario: A mismatched library is selected
- **WHEN** the selected library reports a version other than 1
- **THEN** creation MUST fail with the expected and actual version and MUST NOT call native initialization

#### Scenario: Two engines reuse names
- **WHEN** one engine replaces a host callback by its exact ordinal name
- **THEN** the old target MUST become collectible if no other owners remain
- **AND** callbacks for other names or other engines MUST keep working, including names differing only in case

#### Scenario: Registration fails
- **WHEN** the supplied name is empty, contains a NUL or cannot be encoded as strict UTF-8, or the callback is null
- **THEN** the live wrapper MUST reject it before native registration
- **AND** neither a preflight failure nor a failed native registration may publish a new root or retire an established one

#### Scenario: Diagnostics are replaced and the owner is disposed
- **WHEN** the owner replaces or clears the diagnostic callback, then disposes the idle instance
- **THEN** each retired diagnostic target MUST become collectible if otherwise unreferenced
- **AND** disposal MUST keep all remaining callback roots until native shutdown returns, then release them even if the wrapper remains reachable
