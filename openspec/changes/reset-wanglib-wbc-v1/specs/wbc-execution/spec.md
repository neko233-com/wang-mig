## ADDED Requirements

### Requirement: Typed IR to WBC execution pipeline

Wang 编译主干 SHALL 保留解析、类型检查和 typed IR 作为语义、安全判定、优化与 lowering 层，并 SHALL 将规范化 WBC 与 WangMeta 作为可分发运行时载体。Full AOT、WBC 解释和 Hybrid 构建 SHALL 复用同一套数值、异常、调用、引用生命周期、元数据和布局语义；任何直接消费 typed IR 的 AOT 路径 SHALL 通过与 WBC 路径相同的差分验收，不得形成第二套可观察语言语义。

#### Scenario: 同一函数进入不同执行档

- **WHEN** 同一个已通过类型检查和 IR 校验的 Wang 函数分别进入 WBC 解释、Full AOT 或 Hybrid 构建
- **THEN** 三档对相同输入、固定整数宽度、浮点规则、溢出、除零、转换、异常顺序和 trap 分类产生一致的可观察结果。

#### Scenario: IR 不被作为旧格式删除

- **WHEN** WBC 全语言 lowering 和宿主迁移完成并删除旧源码归档格式
- **THEN** 编译器内部 typed IR、校验和优化管线仍然保留；被删除的只是旧发布容器、源码 VM 载荷和过期格式分支。

### Requirement: 浮点比较与转换跨档一致

WBC、寄存器执行路径和后续 AOT 后端 SHALL 复用共享浮点决策。binary64 排序遇到 NaN 时 SHALL 产生稳定的 `E_TRAP_NAN_ORDER` trap；相等与不等遵循无序相等结果。整数与 binary64 转换 SHALL 复用共享转换函数，不得依赖各档宿主裸转换。

#### Scenario: NaN 排序在 WBC 中 trap

- **WHEN** WBC 执行 `lt`、`le`、`gt` 或 `ge` 且任一操作数为 NaN
- **THEN** 指令以 `E_TRAP_NAN_ORDER` 对应的 WBC trap 失败，且不得把比较结果静默当作 false 后继续分支。

#### Scenario: 浮点转窄整数跨档一致

- **WHEN** 同一个 binary64 值分别在 AST/寄存器执行路径与 WBC 中转换为 i32 或 u32
- **THEN** 两路径均先得到对应有符号/无符号 64 位 carrier，再应用相同目标宽度回绕，NaN、负零、负数转无符号、小数截断和越界值逐位一致。

### Requirement: 无符号比较使用独立位序

unsigned ordering comparison SHALL 使用无符号位序。相等与不等可复用位相等指令，但 `< <= > >=` 不得复用 signed comparison opcode。

#### Scenario: 高位无符号值不被当成负数

- **WHEN** u32 或 u64 的最高位为 1，并与较小无符号值执行排序比较
- **THEN** WBC 按零扩展后的无符号整数得到结果，不得按二补数有符号负数分支。

### Requirement: 整数算术与除法 trap 跨档一致

当前整数 `+ - *` 迁移语义为固定宽度 wrapping。signed/unsigned 除法和取模仅对零除数 trap，并按共享 `Division` oracle 处理 signed `MIN / -1`；unsigned div/rem SHALL 使用独立无符号指令。未来 checked-overflow profile SHALL 由 AST、寄存器 IR、WBC 与 AOT 共享同一开关和 trap。

#### Scenario: 最大有符号整数加一回绕

- **WHEN** i32 或 i64 最大值执行 `+ 1`
- **THEN** AST、寄存器解释器和 WBC 均得到对应宽度最小值，不得只在 WBC 中报溢出。

#### Scenario: 零除数与 MIN 负一修复

- **WHEN** 整数除法或取模遇到零除数，或 signed `MIN / -1`、`MIN % -1`
- **THEN** 三档产生相同 trap 或共享修复结果，异常顺序与可观察值一致。

### Requirement: 三档构建范围与方法回退

系统 SHALL 区分 Full AOT、WBC 和 Hybrid 三种执行契约。Full AOT 在构建期编译全部选定可达代码；WBC 包由解释器完整执行；Hybrid 仅允许在构建期选择随包热点生成原生代码，并为未 AOT 方法或 ABI/布局不匹配的方法提供 WBC 回退表。

#### Scenario: Hybrid 热点与冷路径共存

- **WHEN** 一个 Hybrid 包中的热点方法存在匹配 target、WBC ABI、布局哈希和调用约定的构建期原生实现，而其他方法只有 WBC
- **THEN** 运行时执行匹配的原生热点，并通过方法级回退表进入 WBC 冷路径，调用参数、返回值、异常和引用/句柄保持一致。

#### Scenario: ABI 不匹配时回退

- **WHEN** 原生方法的 target triple、CPU feature、WBC ABI、镜像版本或类型布局与当前宿主不匹配
- **THEN** 加载器不得执行该原生段，并按显式回退表转入 WBC；无法回退时返回明确错误而不是产生未定义行为。

### Requirement: 线上热更仅分发 WBC 载荷

线上热更通道 SHALL 只接受签名 WBC、WangMeta、资源和更新元数据，不得通过热更包下发或加载新的 native slab、动态库、JIT 映像、可执行内存镜像或下载机器码。AOT 原生代码只能进入首发包、商店整包或经审核的整包更新。开发热重载 SHALL 与线上热更分离，允许受信本机会话使用源码、checked IR、调试帧和状态迁移，但该开发路径不得成为 release 线上包格式。

#### Scenario: 热更包携带原生代码被拒绝

- **WHEN** 一个线上更新候选包含 native slab、动态库、JIT 缓存或可执行代码段
- **THEN** 准入器在执行任何载荷前拒绝安装，并报告热更原生代码禁止错误。

#### Scenario: 开发重载不进入线上分发

- **WHEN** 开发者在受信本机会话中修改源码或 IR 并触发热重载
- **THEN** 工具可以使用开发专用状态迁移和调试映射，但 release 构建清单不得把该源码/IR 重载路径标记为可分发线上热更包。

### Requirement: 热更签名、版本与防回滚准入

WBC 更新安装前 SHALL 验证发布者签名、受众、target、WBC ABI、安全 epoch、包摘要和宿主能力；客户端 SHALL 持久化已接受的最低安全 epoch，并拒绝更低 epoch 的更新。加密只能提供内容机密性，不得替代签名、证书链或来源认证。

#### Scenario: 篡改或错误密钥被拒绝

- **WHEN** 更新字节、产品、渠道、target、epoch、ABI 或载荷摘要在签名后被修改，或签名不由受信发布密钥产生
- **THEN** 验证失败且载荷不得进入解析、安装或执行阶段。

#### Scenario: 安全版本回退被拒绝

- **WHEN** 候选更新的 security epoch 小于本机已接受并持久化的 epoch
- **THEN** 准入器返回 anti-rollback 错误，即使候选包签名有效也不得安装。

#### Scenario: target 或 ABI 不匹配被拒绝

- **WHEN** 更新包声明的 ArchiveTarget、WBC ABI、能力或关键类型布局与宿主不一致
- **THEN** 准入器拒绝更新并保留当前可运行版本。

### Requirement: Apple 平台纯解释热更边界

iOS、iPadOS 和 macOS 的线上 WBC 热更路径 SHALL 使用纯解释执行，不得调用 `mmap(PROT_EXEC)`、`mprotect` 将下载数据改为可执行、`dlopen`/`dlsym` 加载下载代码或启用 JIT。macOS 不得因桌面平台存在 JIT 能力而维护另一套线上热更语义。

#### Scenario: Apple 设备加载线上 WBC

- **WHEN** iOS 或 macOS 宿主安装并执行线上 WBC 更新
- **THEN** WBC 段只作为不可执行数据读取和解释，更新流程不映射可执行内存，也不加载下载的原生库。

### Requirement: 解释档元数据与泛型反射自洽

WBC 包 SHALL 自带热更代码所需的类型表、字段布局、方法签名、异常表、接口分派信息、泛型实例化模板或具体实例、反射元数据和导入绑定。解释档不得依赖首发 AOT 已为新泛型或反射类型生成原生实例。

#### Scenario: 热更新代码使用新泛型实例

- **WHEN** 下载的 WBC 模块实例化首发包中未预先 AOT 展开的泛型类型，并通过接口或反射调用其方法
- **THEN** WBC 运行时仅使用包内 WangMeta 和 WBC 代码完成实例化、动态分派、字段访问、异常传播和反射调用。

### Requirement: 旧格式物理删除

旧 `WANGLIB\x01`、`WANGLIB\x02`、section 5 源码 VM 归档与 CLI 双格式选择 SHALL 从生产读写链、宿主入口、CLI 分支和核心编解码中物理删除，不保留兼容读取、写入或静默回退分支。WBC 尚未覆盖的路径 MUST 显式拒绝并报告缺口，不得以旧归档维持执行。

#### Scenario: 未覆盖路径显式拒绝

- **WHEN** 某函数或语言能力尚未完成 WBC lowering，或构建清单标记 `wbc_complete=false`
- **THEN** 严格 WBC release 门禁与热更准入必须失败，不得回退到源码 VM 归档或旧冷启动格式。

#### Scenario: 旧格式仅作为拒绝用例

- **WHEN** 测试需要验证旧魔数被拒绝
- **THEN** 测试可直接构造原始 `WANGLIB\x01`/`WANGLIB\x02` 字节断言拒绝，但不得依赖旧编解码生产 API 或源码归档夹具；其他可执行夹具必须直接构造 WBC。
