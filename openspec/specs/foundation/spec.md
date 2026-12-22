# Wang 基础契约

## Purpose
约束语言语义、内存、执行、兼容和工具的共同边界。覆盖旧文档中相反的别名、后端或无校验注解约定。不表示所有设计已就绪。版本、状态和逐项证据见 docs/foundation.md。

## Requirements

### Requirement: R1 类型身份与存储
编译器 MUST 按类型类别、模块限定声明和递归类型参数识别当前编译单元内类型；人类可读短名不得作为身份。struct MUST 是值，不得回退到 class。纯数据（POD）值结构由一个或多个 int32、uint32、float32、uint64、内嵌 POD 值结构或以上类型的定长数组字段组成，嵌套最多十六层。按声明顺序内联，32 位标量对齐 4 字节，uint64 对齐 8 字节。子结构保留自身大小与对齐。数组与元素同对齐，步幅等于元素含尾部填充的大小。每个字段向上对齐，整体按最大字段对齐补齐，含填充最多 16 字节。循环嵌套必须拒绝。含引用成员的结构 MUST 私有、非泛型，且仅有两个字段：末字段为 Arc<int64>，首字段为 uint32 或 Arc<int64>。这两种布局不是 POD，只可用于经所有权检查的普通局部值。其他引用布局必须拒绝。class 对象布局不公开。

#### Scenario: 同名与不同布局
- **WHEN** 两个模块各声明 Point
- **THEN** 两个类型键不同；短名查询报告歧义，限定名查询只命中一个。布局哈希包含字段名、标量类型或子布局指纹及偏移，不当作类型或存档 ID。

#### Scenario: 定长元素按完整大小排列

- **WHEN** 字段由两个 uint64 或两个仅含两个 32 位字段的 POD 结构组成
- **THEN** 两种数组大小均为 16，第二个元素均从偏移 8 开始；前者对齐为 8，后者为 4。数组的子结构指纹参与外层指纹，但不能代替元素的名义类型。

#### Scenario: 局部强成员不是裸数据

- **WHEN** 局部值结构符合上述私有声明且已证明每个成员的来源与使用方式
- **THEN** 大小为 16、对齐为 8，字段偏移为 0 和 8。每份活副本对每个强成员各持有一个强引用；先完整取得再替换，退出时按声明逆序释放当前强成员。

#### Scenario: 等宽不授权复制所有权

- **WHEN** 将含引用成员的值结构导出、内嵌、放进紧密行或跨函数边界传值
- **THEN** 即使大小和对齐与某个 POD 布局完全相同，检查仍在执行前拒绝。

### Requirement: R2 共享布局
检查器、VM、Cranelift 和布局查询 MUST 使用同一布局规则。向量 16 字节对齐。内部寄存器载体的对齐空隙、尾部填充及未使用槽位 MUST 清零，不能据此改变外部数据布局。

#### Scenario: 混合宽度与内嵌对齐
- **WHEN** 一个 uint32 字段后跟只含一个 uint64 的值结构，或一个 uint64 后跟一个 uint32
- **THEN** 两者大小均为 16、对齐为 8、偏移为 0 和 8。前者字节 4–7 为零，后者字节 12–15 为零。嵌套构造、整值复制和同步调用返回保留全部无符号位。

#### Scenario: 含填充的容量
- **WHEN** 声明顺序为 uint32、uint64、uint32
- **THEN** 因对齐空隙使第三个字段越过 16 字节，拒绝声明；不得重排以塞入寄存器。

#### Scenario: 三个坐标
- **WHEN** 查询三个 float32 的 Vector3
- **THEN** size=12，align=4，字段偏移依次为 0、4、8；不能自动导出为 C ABI。

#### Scenario: 内联的坐标对
- **WHEN** 值结构包含两个 float32 的坐标对及一个 float32 高度
- **THEN** size=12，align=4，字段偏移为 0、8；坐标对子布局改变时，外层布局哈希也改变。

#### Scenario: 单精度表达式
- **WHEN** 把整数字面量传入 float32 参数并计算 (16777216 + 1) - 16777216，所有操作数都已解析为 float32
- **THEN** 按数值转换而非位解释，逐表达式及复合赋值舍入，VM 与原生结果均为 0。

#### Scenario: 内联的定长数组
- **WHEN** 值结构声明 xy: [float32; 2]，后跟 z: float32
- **THEN** xy 内联占 8 字节，z 偏移 8，类型总大小 12、对齐 4；布局类型 ID 保留元素类型与长度，不当作动态数组。

### Requirement: R3 结构化查询
check --json、layout --json、symbols --json、ir --json 和 capabilities --json MUST 输出单个带版本的 JSON 文档。检查错误必须非零退出。查询不得运行入口、生命周期脚本或用户模块初始化。

#### Scenario: 原生能力未完成
- **WHEN** 请求不支持的引用类型布局
- **THEN** 不得猜测对象大小。能力清单区分部分支持、计划和已经实现。

### Requirement: R4 语句控制流
检查成功的函数体 MUST 降为 VM 与 Cranelift 共同消费的结构化语句 IR。IR 保留词法作用域、条件分支、循环回边及其显式目标、循环退出和返回。区间边界 MUST 由左至右各求值一次，采用检查后的整数符号比较，计数变量不得泄漏出循环。查询 MUST 从同一个语句模型投影；查询序列化不是可执行字节码，内部编号不承诺跨版本稳定。

#### Scenario: continue 与 break
- **WHEN** 运行或查询含 continue 和 break 的 while 或半开区间循环
- **THEN** while 的 continue 指向条件，区间的 continue 指向步进，break 指向其所属循环之外的后继，return 不产生后继。内层循环的跳转不退出外层。

#### Scenario: 带副作用与高位的边界
- **WHEN** 区间起止表达式依赖可观察状态，且类型为 uint64、边界跨符号位
- **THEN** 两端按源码顺序各求值一次，以无符号比较排除右端点；结束后外部同名绑定不变。

#### Scenario: 检查拒绝控制流
- **WHEN** 在循环外使用 break 或 continue，或者传入非布尔条件、非整数区间
- **THEN** 在检查期拒绝，不生成可执行语句 IR，不运行用户代码。

### Requirement: Bounded private scalar register execution

Eligible synchronous signed int64 and bool helpers MUST execute from verified private registers lowered from the checked statement, arithmetic and call facts. Verification MUST prove types, initialization, forward branches, call signatures and return paths. Unsupported paths MUST choose the existing executor before performing effects.

#### Scenario: Native and VM evaluation parity

- **WHEN** source and a WBC archive run a supported helper with branches and direct calls
- **THEN** the private VM dispatch performs the same short circuit, argument order, scalar results, and failure propagation as the checked source and native executable.

#### Scenario: Unsupported body or mode

- **WHEN** a function contains unsupported operations or executes in a mode without a register proof
- **THEN** it retains normal structured execution and does not report a register invocation.

### Requirement: R5 并发生命周期
主入口正常结束 MUST 等待已派生的任务和其后续派生任务结束，包括没有显式 Join 的 Task.Launch。等待本身不得释放仍由句柄引用的记录。

#### Scenario: 遗留任务
- **WHEN** main 派发一个延迟写出结果的任务并立即返回
- **THEN** VM 与原生程序都在最后一行结果写出后才正常退出。

### Requirement: F1 共享的显式 SIMD 指令
检查器 MUST 在名称解析与模块权限检查后，将九个现有 Simd 原语解析为带类型签名、效果分类和所属模块的 SimdOp。VM 与 Cranelift MUST 使用同一指令而非分别按函数名分派。Lane 的 0–3 字面量须成为指令立即数；普通操作数须按源码顺序且只求值一次。Load 和 Store 不在效果契约白名单内。语句控制流查询的直接 SIMD 操作数应提供 opcode；这不表示整个 CFG 已可执行。

#### Scenario: 作用域与归档保持一致
- **WHEN** 源码中有真实内置 Simd 调用，或者文件导入别名也叫 Simd
- **THEN** 仅真实原语降为共享指令并要求 Simd 权限；VM 装载和归档解码必须从已检查程序恢复该权限，不能靠删除归档头的 required 条目绕过。移动端原有 DLL、Ptr、Sys.OsExit 限制仍生效。

#### Scenario: 取通道与内存访问
- **WHEN** 取向量通道或访问 bytes 窗口
- **THEN** 非字面量或越界通道在检查期拒绝；两个执行后端使用相同的通道立即数、逐路回绕和完整 16 字节的小端范围检查，不得先写入部分数据。

### Requirement: F1 操作数、整数边界与可观测折叠
检查器 MUST 为一元、二元、短路、显式转换和同步 await 生成类型化指令。VM 与 Cranelift 只执行同一指令约定，不能在缺指令时回退为猜测源操作。整数运算和显式转换按结果位宽逐步回绕，较宽的外层表达式不能取消内层收窄。无符号比较、除法、余数、转浮点和十进制文本按无符号解释。复合赋值同样在存储前收窄。

#### Scenario: 延迟与顺序
- **WHEN** 左值已经确定布尔结果，右侧有副作用或除零
- **THEN** 右侧不求值；其余二元运算按左右顺序各求值一次；await 同步求值一次。

#### Scenario: 整数折叠不吞错
- **WHEN** 两个整数字面量或已折叠的整数子式参与加减乘除余
- **THEN** 只折叠可证明无副作用且运算成功的子式。除零保留运行时错误，MIN / -1 回绕，MIN % -1 为零。查询区分折叠值和运行时指令。

#### Scenario: 窄整数与最高位
- **WHEN** int8 127 增加 1 或把 -1 显式转成 uint64
- **THEN** 前者为 -128，后者严格大于 0，除以 10 得 1844674407370955161、余 5，并显示为 18446744073709551615。

### Requirement: F1 共享的调用操作数计划
VM 与 Cranelift MUST 共同消费检查后的调用目标和操作数。存在接收者时必须先求值接收者，再从左到右各求值一次实参。模块限定符不是运行时接收者。SIMD 通道立即数继续只在检查期使用。原生保留分析使用同一运行时操作数以跟踪可达函数。

#### Scenario: 方法与扩展接收者
- **WHEN** 求值带有副作用的接收者、两个实参和一次动态接口调用
- **THEN** 两端按接收者、第一实参、第二实参顺序逐个求值一次，调用检查解析出的具体实现或正确的接口分派目标。

#### Scenario: 目标不合法
- **WHEN** 调用无法解析、实参数量错误，或 `wang func` 启动 extern、内置函数或方法
- **THEN** 检查失败，不会先求值实参或生成原生函数。合法任务的 bool、float64、uint64 标量参数跨执行流时保留值和类型。

### Requirement: F1 共享赋值目标与写回计划
VM 与 Cranelift MUST 消费相同的已检查赋值目标及值更新指令。普通赋值必须先计算右值，再定位存储地址。复合赋值必须先定位并读取旧值，再计算右值和运算结果，最后重新定位并写回；不得合并有可观察副作用的两次定位。限定模块全局由检查解析的模块身份标识，不能当作对象接收者。类型检查拒绝非法目标；运行时错误必须在后续可观察写入前停止该语句。

#### Scenario: 两次定位选择不同下标
- **WHEN** 复合赋值的下标函数在第一次和第二次返回不同下标
- **THEN** 第一次下标只读旧值，第二次下标收到运算后的值，右值只执行一次。

#### Scenario: 计算失败
- **WHEN** 复合除法在计算阶段除以零
- **THEN** 不执行第二次定位或写入。

### Requirement: F1 数值失败边
整数除余与浮点比较 MUST 执行同一个已检查的数值规则。整数零除数在运行期失败；有符号最小值除 -1 回绕，余数为零。浮点 `< <= > >=` 遇任一 NaN 必须诊断 `cannot compare NaN`。浮点 `== !=` 保持 IEEE 结果，不触发该诊断。

#### Scenario: 运行期 NaN
- **WHEN** 已检查的有序关系两侧实参各有副作用，其中一侧在运行期生成 NaN
- **THEN** VM 与独立 Cranelift 程序按左到右各求值一次，报告诊断，并停止执行后续语句。

#### Scenario: IEEE 非错误边界
- **WHEN** 对 NaN 做相等与不等比较，比较正负零，或对无穷大与有限数排序
- **THEN** VM 与 Cranelift 都按 IEEE 定义给出结果。

### Requirement: F1 共享模式决策与结果类型
VM 与 Cranelift MUST 共享已检查的 match 分支顺序、守卫操作数与结构模式的位置计划。序列须先检查长度，再访问消除通配位置后的前后缀；不匹配的模式与失败的守卫不得执行其结果。

#### Scenario: 已按浮点检查的整数结果
- **WHEN** match 的共同结果类型为 float64，其中一个分支返回整数文字
- **THEN** 两端把文字当作已检查的浮点数值，不重复解释或转换已经浮点化的值。

#### Scenario: 重叠前后缀
- **WHEN** 一项序列依次尝试要求两个固定项的前后缀和一个固定项的后缀
- **THEN** 第一个模式先因长度不足失败，不访问越界项，随后仅在后缀命中时计算守卫和结果。

### Requirement: F1 共享构造初始化顺序
class 与值 struct 的显式初始化 MUST 使用已检查的名义类型和同一字段计划。初始化表达式 MUST 按字段声明顺序各求值一次，与字面量书写顺序无关。类仍按引用，值结构仍按值；共享计划不修改布局或构造资格。

#### Scenario: 改变书写顺序
- **WHEN** 字面量以相反的书写顺序给类字段和值字段提供带可观察副作用的表达式
- **THEN** 两端都按声明顺序执行副作用，再在各自的字段中存入已检查的值。

#### Scenario: 无效字段
- **WHEN** 字面量省略字段、重复字段或使用未知字段名
- **THEN** 检查期拒绝，不能执行初始化表达式。

### Requirement: F1 共用文本插值与缓冲区显示
VM 与 Cranelift MUST 按源码顺序各执行一次插值操作数。bytes 与 memview 转文本时必须用当前有效窗口的逐字节小写十六进制快照，不能显示句柄或要求字节为合法 UTF-8。bytes 形如 `b"00ff"`，memview 形如 `memview(2) b"00ff"`；该规约适用于 ToString、插值及直接打印。

#### Scenario: 非文本字节与窗口别名
- **WHEN** 视图覆盖包含 0x00 或 0xff 的字节，且底层缓冲随后改变
- **THEN** 两端都展示视图的相同长度和字节；旧文本不随缓冲改变，新文本反映新的快照，而不是地址。

### Requirement: F1 原生文本需有已检查表示
Cranelift 的 ToString MUST 按检查类型使用与插值相同的文本渲染。已支持的数组和列表按元素输出。对尚无原生文本表示的类型 MUST 在构建时明确拒绝，不得把底层句柄解释为整数、不产生 VM 回退。VM 的现有显示范围不变。

#### Scenario: 列表与类对象
- **WHEN** 分别请求整数列表及类对象的 ToString
- **THEN** 两端格式化列表元素；对尚无原生表示的类对象，VM 保持已有显示，Cranelift 明确构建失败，不以地址代替内容。

### Requirement: F1 共用序列构造与索引读取
VM 与 Cranelift MUST 使用检查后的序列元素类型和索引存储类别。列表和数组初始化从左到右各一次。读取索引必须先求值接收者，再求值索引，各一次。字节和视图使用各自有效窗口。具体 List 的可观察类型为 `list`，具体数组为 `array`；不能仅因构造使用同样的括号或底层槽位而混淆。只读或擦除值的原生动态类型查询不在此保证范围。

#### Scenario: 字面量构造与动态类型恢复
- **WHEN** 一个具体 List 从字面量或既有合法别名取得
- **THEN** 类型查询为 `list`；已有可见的共享存储不被复制。数组类型查询为 `array`。

#### Scenario: 索引顺序
- **WHEN** 读取索引的 receiver 与 index 都有副作用，或只覆盖一个字节窗口
- **THEN** receiver 先计算，index 后计算，二者各一次，窗口外访问拒绝。

### Requirement: F1 原生浮点余数
VM 与 Cranelift MUST 支持已检查的 float64、float32 `%` 与 `%=`，采用向零截断商的余数，保留被除数符号，包括有符号零。有限值与无穷除数返回原值；零除数、无穷被除数或任一 NaN 返回正向安静 NaN，而不是整数除零错误。保持 float32 运算边界的现有舍入。独立原生不依赖 CRT 的浮点余数函数。

#### Scenario: 极大与次正规数
- **WHEN** 两个有限操作数相差很大的二进制指数，或者结果为次正规数
- **THEN** 不先计算一个可能溢出的浮点商；两端结果与精确二进制截断余数一致。

#### Scenario: 非有限值与有符号零
- **WHEN** 用负数得到零余数，或者用零除数、无穷值或 NaN
- **THEN** 两端保留负零，并按浮点规则返回原值或标准安静 NaN。

### Requirement: F1 Checked field reads

VM 与 Cranelift MUST 从当前已检查项目共享类字段、值字段、限定全局和枚举常量的读取计划。实例接收者只求值一次；静态限定符不求值。值字段继续按已验证布局读取；类仍保持引用语义，原生仍拒绝引用已裁切模块。读取计划不增加可写权限，不跨热加载保存模块编号或字段槽位。

#### Scenario: Same short name with distinct declarations
- **WHEN** two modules expose a same-named class/enum with different field positions or values
- **THEN** both backends use the checked owner and preserve receiver effects and reference aliasing.

#### Scenario: New checked project renumbers modules or fields
- **WHEN** VM reload changes import or class declaration order
- **THEN** reads use the new checked identity and the existing valid migrated state.

#### Scenario: Pruned static owner
- **WHEN** a reachable qualified global or enum constant belongs to an excluded module
- **THEN** Cranelift refuses the reference instead of silently including or inlining it.

### Requirement: Local exact-commit CI

Windows 优先阶段的稳定开发批次 MUST 在本机 Windows x64 对同一候选提交验证，不依赖自动 GitHub Actions。Windows 功能完成后再验 Linux x86_64 musl 和其他适用平台；正式发布仍需各目标的真实证据。

#### Scenario: Clean Linux candidate
- **WHEN** 维护者用 Kiri 或获准的 Linux x86_64 Docker 上下文验证给定提交
- **THEN** 容器从该提交的归档构建，不挂载工作树或 Docker socket；下载锁定依赖后断网；实际运行静态 musl CLI 和严格 Cranelift 产物。

#### Scenario: Case identity or target mismatch
- **WHEN** 静态链接检查不成立、原生不支持任何应运行的用例、执行失败或用例集合与发现不符
- **THEN** 验证以非零状态退出，不产生成功结果，不把 Smoke、Linux 或旧提交冒充完整签收。

### Requirement: F1 Checked scalar sequence equality

VM 与 Cranelift MUST 对完全相同的具体 Array/List 形状使用同一等值计划，包括由两者嵌套且以布尔、整数、名义枚举、浮点或字符串为叶的类型。两侧从左到右各求值一次；每层先检查同一存储，再比较长度和对应元素。不等值只对最终相等结果取反。比较深度从外层的 0 开始，超过 32 的节点视为不等，且不读取该节点。在原生端，完全相同的具体序列形状若有不支持的叶类型，MUST 显式拒绝，不得回退到比较地址。

#### Scenario: Independent allocation and mutation

- **WHEN** 分开分配的同类型数组或列表有相同长度和元素
- **THEN** 两端都判断相等；改变任一元素、次序或长度会改变结果。

#### Scenario: Floating signed zero and NaN

- **WHEN** 不同内层存储的对应元素是正零和负零，或任一为 NaN
- **THEN** 零按 IEEE 等值，NaN 不相等；同一内层存储仍通过别名检查。

#### Scenario: Checked structural depth

- **WHEN** 具体序列在深度 32 以内持有同一存储或相同的空序列，或需要继续比较更深的节点
- **THEN** 两端同样应用别名和空序列规则，同样在深度 32 之后停止；原生生成的代码深度有界。

#### Scenario: Unsupported native leaf

- **WHEN** 默认原生构建遇到完全相同的具体序列类型，但比较所需的叶类型未受支持
- **THEN** 构建报告显式不支持，而不是输出以指针比较冒充等值的程序。

### Requirement: SIMD layout introspection separates lane type from data shape

The logical layout query MUST report the real size and alignment of both SIMD128 types, element type, lane count and lane byte offsets. Equal size, alignment and layout fingerprint MUST NOT replace type identity or imply a public ABI.

#### Scenario: Query float and integer Vector128 payloads

- **WHEN** a source-only query inspects `int32x4` and `float32x4`
- **THEN** both report 16 bytes, 16-byte alignment, and offsets 0/4/8/12 with different type IDs and element types
- **AND** the query does not run the loaded program

### Requirement: Checked register ranges and local writes

Eligible synchronous scalar helpers SHALL execute signed int64 exclusive ranges and checked local scalar stores in the private register VM. The VM SHALL admit only guarded induction backedges with private range state and typed register operands definitely initialized along every reaching edge. No public bytecode input or ABI is added.

#### Scenario: Signed range, shadowing and transfers

- **WHEN** source and its WBC archive execute a supported signed int64 range with local copies, writes, guarded break/continue and nested scopes
- **THEN** both perform the same ordered bound and body effects and produce the same results as the checked Windows PE, including empty/descending ranges and a bound equal to the largest int64.

#### Scenario: Loop operand fails

- **WHEN** a checked scalar operation traps after earlier effects in a range
- **THEN** the VM and native executable stop before later operands or iterations, and already-executed effects are not repeated.

#### Scenario: An edge or mode is not proven

- **WHEN** a private program contains a mismatched backedge, bypasses its guard, or can read a register missing an incoming write
- **THEN** validation rejects that program before dispatch.
- **AND WHEN** ordinary source uses a valid unsupported construct or is invoked in an excluded mode
- **THEN** it stays structured without a register invocation.

### Requirement: Checked register while guards and lexical loop edges

Eligible synchronous scalar helpers SHALL execute typed Bool while guards and their bodies in the private register VM. Each iteration SHALL execute the guard from its header, observe ordered effects and branch on a fresh verified Bool. A private backedge SHALL target the designated guard header, not an arbitrary instruction. The proof SHALL check definite writes at all joins and prohibit bypass into the condition or body.

#### Scenario: Guard evaluation and loop transfers

- **WHEN** an eligible while guard reads mutable scalar locals or calls checked scalar helpers
- **THEN** source, WBC archive and native execution evaluate the condition once per attempted iteration in short-circuit order, including the final false check unless a prior break or return exited.
- **AND** nested counted and while loops resume or exit only their checked lexical destinations.

#### Scenario: Guard failure

- **WHEN** a checked scalar operation traps in a subsequent guard evaluation
- **THEN** earlier effects remain visible, but later guard operands, body effects and iterations do not run or replay.

#### Scenario: Guard path not proven

- **WHEN** private instructions can bypass the guard, reuse a stale condition, cross loop regions or read a register missing a reaching write
- **THEN** verification rejects that program before dispatch.
- **AND** unsupported source and excluded modes remain on the existing typed structured path.

### Requirement: Exact-width unsigned register execution

Eligible synchronous Wang scalar helpers SHALL execute same-width uint8, uint16, uint32 and uint64 binary arithmetic and comparisons in the verified private register tier. Arithmetic SHALL retain its checked width and existing wrap/trap contract. Each register's semantic type and canonical word SHALL be preserved across every typed call and return; uint64 comparisons and arithmetic SHALL use all word bits as unsigned.

#### Scenario: Words at each unsigned width

- **WHEN** a helper performs same-width unsigned operations and returns their values
- **THEN** source, WBC archive and native execution agree on exact wrap, division, remainder and ordering, including a uint64 value above int64 maximum.

#### Scenario: Unsigned trap after an effect

- **WHEN** a preceding operand has an effect and a later unsigned operation divides by zero
- **THEN** the effect occurs once, later operands do not execute, and the error is not retried.

#### Scenario: Unsupported conversion or invalid word

- **WHEN** checked source needs an unproved conversion or a host supplies a noncanonical register ingress word
- **THEN** the private register frame is not entered.
- **AND WHEN** a malformed private program disagrees with its checked width, value kind or constant carrier
- **THEN** it is not verified.

### Requirement: Exact-width narrow signed register execution

Eligible synchronous Wang scalar helpers SHALL use the verified private register path for same-width int8, int16 and int32 binary arithmetic and comparisons. The operations SHALL preserve canonical signed words, signed ordering, exact wrap, existing arithmetic traps and the checked source span.

#### Scenario: Narrow signed machine boundary

- **WHEN** checked code adds, subtracts, multiplies, divides, takes a remainder, or compares two operands of the same narrow signed width
- **THEN** source, WBC archive and native execution agree on width wrap, negative comparisons and the signed minimum divided/taken modulo minus one.
- **AND** chained remainder keeps the parsed association and the sign of its dividend.

#### Scenario: Traps and unproved values

- **WHEN** a checked signed operation divides by zero after a preceding effect
- **THEN** that effect occurs once, the existing trap names the checked operation, and later operands do not run.
- **AND WHEN** a private call or return uses a wrong tag or noncanonical word, or lowering cannot prove equal widths
- **THEN** execution does not treat that word as a valid narrow register operand.

### Requirement: Direct private scalar register leaf calls

In ordinary synchronous mode an eligible same-module register call to an independently verified call-free scalar body SHALL copy exact canonical words between private frames without a boxed argument vector or return. It SHALL share the existing stack, call-depth, tracing, profiling and failure behavior. A target that does not pass this proof SHALL use its checked ordinary call path before being invoked, with no retry after effects or failure.

#### Scenario: Private word edge and ordinary siblings

- **WHEN** checked code evaluates scalar arguments with ordered effects and calls a verified same-module leaf through an eligible register caller
- **THEN** source, WBC archive, and fresh native execution preserve results and effects, and actual VM observation distinguishes the direct word edge from the bridged calls.

#### Scenario: Failure and depth

- **WHEN** the leaf has a checked trap or the normal call-depth limit prevents entering it
- **THEN** the existing diagnostics and observations are preserved, arguments and leaf are not retried, and no private frame is left allocated to the active call stack.

#### Scenario: Missing independent leaf proof

- **WHEN** the target is imported, has private calls of its own, needs structured execution, or the mode excludes register execution
- **THEN** its existing route remains unchanged.

### Requirement: Immutable packed local POD record arrays

One explicit immutable outer-local array of a checked POD record, with one through eight rows, SHALL occupy the exact contiguous payload. The base and stride SHALL honor the record's four- or eight-byte alignment. Each initializer SHALL produce the same nominal checked record in source order. Signed reads SHALL check bounds before addressing and return a value copy.

#### Scenario: Alignment is a storage obligation
- **WHEN** a row uses eight-byte alignment directly or through a child
- **THEN** a VM or Win64 row uses independently verified eight-aligned storage with an exact 8- or 16-byte stride.
- **AND** a 3-word parent frame, frame reuse, or a failing index cannot change that alignment or write a row.

#### Scenario: Nested record stride and measured storage
- **WHEN** source, a WBC archive and the default Windows native executable index two and eight nested 12-byte Point records
- **THEN** the shared plan reports row stride 12, alignment 4 and payloads 24 and 96, with the same results and evaluation order and no per-element allocation.

#### Scenario: Out of bounds and rejected operations
- **WHEN** a signed index is below zero or not below the fixed extent
- **THEN** the operation fails before a read, with no subsequent effect.
- **AND WHEN** code attempts whole-array use, escape, a write through the immutable place, unsupported binding or a non-POD element
- **THEN** the checker rejects it rather than selecting general array storage.

### Requirement: Replace checked packed local rows by value

An explicit bounded synchronous packed local declared with `var` SHALL allow replacing a whole row only with a value of its exact nominal record type. A plain replacement SHALL evaluate the complete RHS, then the signed direct index once, check bounds and only then copy the row's checked words. Reads SHALL remain independent value copies; the place is neither an array value nor a reference.

#### Scenario: Replace one packed row without aliasing

- **WHEN** a three-word record replaces a valid element in a two-row packed local
- **THEN** VM and Cranelift change only that row without per-element object allocation, retaining the 12-byte stride and unaffected previous copies.

#### Scenario: Preserve the observable failure order

- **WHEN** RHS evaluation fails or a later signed index is invalid
- **THEN** no word is changed, a failing RHS never calls the index operand, and an invalid index is checked after exactly one RHS and one index evaluation.

### Requirement: Execute bounded exact scalar matches in checked register programs

An eligible register function MAY lower a checked match with exact bool or concrete integer operands, value-type-identical scalar results, optional checked Boolean guards and a final unguarded wildcard. It SHALL evaluate the subject once, test patterns in source order, evaluate a guard only after its pattern matches, and execute just the winning result. All incoming result edges SHALL initialize the join; unsupported forms SHALL retain the existing path before effects.

#### Scenario: Ordered guarded action routing

- **WHEN** a synchronous integer action selector matches, fails its first guard then succeeds at a later arm
- **THEN** source and WBC archives execute the checked register path and reproduce native effects and result, without rerunning any passed operand.

#### Scenario: Trap in the selected path

- **WHEN** an eligible matching guard or selected result fails
- **THEN** the original failure stops evaluation without executing a later arm or retrying in the structured VM.

### Requirement: Enum declaration and signature type identity

In `wang-symbols/1`, an enum declaration's `type_id` MUST be the same checked type key that a reference to that declaration uses in a function signature. The existing declaration kind, `symbol_id`, module qualification and source range MUST remain unchanged.

#### Scenario: Named payload enum in both signature positions
- **WHEN** a synchronous function accepts and returns a named payload enum
- **THEN** both positions use the declaration's `payload-enum` type key and its symbol kind remains `enum`

#### Scenario: Distinct declarations with the same short name
- **WHEN** two imported source modules declare named payload enums and the entry declares an integral enum with the same short name
- **THEN** each declaration retains its own module-qualified type key even if unused
- **AND** the integral declaration retains the `enum` type category

#### Scenario: Invalid payload declaration
- **WHEN** the checker rejects an unsupported payload lane
- **THEN** the query reports the original source diagnostic instead of synthesizing a usable declaration

### Requirement: Bounded local incremental check sessions

An explicit `check --json --session` MUST revalidate a fixed local project for each request without executing it or acquiring dependencies.

#### Scenario: Recheck edited local inputs

- **WHEN** a client sends a complete `wang-check-session/1` check frame for a supported local input
- **THEN** the compiler MUST rediscover and validate the project, selected profile, current graph, import permissions and consumed locks before considering any reuse
- **AND** each response MUST be one flushed `wang-check/1` line with the same result and ordered diagnostics as the corresponding one-shot local query, including any requested ownership check
- **AND** changed sources, signatures, layouts, effective authorization or lock bytes MUST invalidate an incompatible checked result

#### Scenario: Failed checks are not stale successes

- **WHEN** a request encounters a failed check or discovers a different package root or input kind
- **THEN** the response MUST report that failure, not a retained result, and a subsequent valid check may recover
- **AND** the session MUST reject Git or mixed Git/path resolution on every traversed edge before acquisition, including inside local dependencies
- **AND** it MUST NOT run user code, hooks or plugins, or publish artifacts or package-cache entries

#### Scenario: Bounded explicit transport

- **WHEN** the client submits an invalid or unversioned frame, more than 256 bytes including its newline, or more than 128 checks
- **THEN** the session MUST flush one versioned protocol error and stop with status 2, without performing that request
- **AND** a normal quit or clean EOF MUST end without an extra document and return 1 if any project check failed, otherwise 0
- **AND** a command without the explicit session option MUST retain its existing single-query behavior

### Requirement: Integer arithmetic before a widening consumer

For two independently typed scalar integers of the same signedness, a wider destination MUST NOT widen the binary arithmetic itself. The checked operation MUST use the wider of the operand widths, then widen its completed result for the consumer.

#### Scenario: Typed arithmetic crosses a wider boundary

- **WHEN** a return, binding, argument or enclosing operation consumes an addition, subtraction, multiplication, division or remainder at a wider same-family width
- **THEN** the checked instruction retains the arithmetic width before the outer conversion
- **AND** adding int8 values 127 and 1 and returning int64 gives -128, just as storing the sum in an inferred local first does

#### Scenario: A wider operand or an untyped literal is not a narrow pair

- **WHEN** one operand is explicitly widened or a literal takes an integer type from its context
- **THEN** the existing common-width and literal range rules still apply
- **AND** an implicit narrowing or a signed/unsigned mismatch remains a checker error

### Requirement: Shared acyclic scalar execution graph in default Win64 native code

Default self-linked Win64 builds with plugins off SHALL use the VM's verified graph for eligible ordinary synchronous functions with exact bool or integer slots, forward-only edges and no calls. Lowering SHALL preserve checked branch order, local definitions, numeric width and existing failure rules. Bodies or modes outside this and other verified graph rules SHALL use existing lowering before emission. The graph SHALL NOT become a public bytecode, archive or ABI format.

#### Scenario: A short-circuit branch reaches an eligible integer operation

- **GIVEN** an eligible checked scalar function with a Boolean guard, typed arithmetic and local assignments
- **WHEN** it is compiled to a fresh default plugin-free Win64 image
- **THEN** the native function uses the verified graph edges, skips the unselected operand and preserves the checked width and selected return.

#### Scenario: A checked graph contains an unproved call or a backedge

- **WHEN** the graph has a call not admitted by another verified native graph rule, a loop edge, or no admitted scalar proof
- **THEN** the native compiler selects the existing structured path before emitting any graph instructions.

### Requirement: Same-module scalar calls in the shared native graph

Default self-linked Win64 code with plugins off SHALL consume checked same-module direct scalar calls from an eligible forward graph. Argument and return slots SHALL retain their original bool or exact integer types and native ABI. Synchronous native test helpers SHALL check the existing failure status before using a result. Unproved targets, bodies or modes SHALL keep structured lowering before emission.

#### Scenario: The graph invokes an ordinary checked scalar target

- **WHEN** the checked graph reaches a same-module call with a uniquely declared native target and matching scalar ABI
- **THEN** it passes each already evaluated argument once in checked order and receives the ordinary result
- **AND** a target whose body requires structured lowering keeps its existing body.

#### Scenario: The native case status signals failure after a scalar call

- **WHEN** an eligible native-test helper reaches a call with an existing failure indication
- **THEN** the helper takes the existing checked test exit without using the placeholder result or evaluating the next operand
- **AND** the annotated case entry keeps its existing failure protocol.

#### Scenario: A scalar call graph is outside the native slice

- **WHEN** a graph reaches an imported call, needs a loop or conversion or belongs to an unsupported execution mode
- **THEN** native lowering uses its ordinary fallback before emitting graph instructions.

### Requirement: Checked local packed binary32 lists

An explicitly typed immutable outer local `PackedList<float32>` initialized by `List.NewPackedFloat32(capacity)` SHALL own a zero-length packed list. Its direct immutable local aliases MUST denote the same owner. Only a concrete binary32 list is admitted; generic sequences and raw buffers SHALL retain their existing types and behavior.

#### Scenario: Opt in to dense binary32 elements
- **WHEN** an ordinary synchronous function creates a list with capacity eight and pushes eight values
- **THEN** Len and Capacity both report eight, and the eight four-byte elements occupy consecutive little-endian lanes separate from a four-byte length prefix
- **AND** numeric stores and loads follow Math.Float32ToBits and Math.Float32FromBits, including both zero signs and the existing canonical numeric NaN

#### Scenario: One owner survives growth
- **WHEN** an alias pushes the ninth element
- **THEN** all bindings observe length nine and capacity sixteen, Set through either alias updates the same row, and prior scalar reads remain independent
- **AND** the operands are evaluated once before inspecting or replacing storage, and a refused reservation changes neither count, contents nor capacity

#### Scenario: Finite limits and visibility
- **WHEN** capacity is zero, growth starts at one; subsequent growth doubles up to 536870910 elements
- **THEN** TryPush returns false at the limit or if the required reservation fails, and Get and Set require a signed index in the logical extent
- **AND** construction requires a valid capacity and the existing List and Bytes capabilities; this internal byte storage is not a source-level byte buffer

#### Scenario: No implicit storage conversion
- **WHEN** a user requests another element type or tries to rebind, erase, pass, return, borrow or otherwise expose a packed owner or its aliases
- **THEN** the checker rejects the use before execution; it does not select generic list slots, dynamic boxing or a raw view

### Requirement: Restricted lexical read windows over packed binary32

An explicitly typed `PackedRead<float32>` bound by immutable `let` with `owner.ReadSpan(start, count)` in a nested local block SHALL be a non-escaping read-only window of the exact checked owner. Only one window of that owner may be live. Neither this value nor a raw view of its storage is available to the generic runtime.

#### Scenario: Logical element bounds
- **WHEN** creating a window on a current length N
- **THEN** start and count are signed int32 element counts, evaluated once in that order before validating `0 <= start <= N` and `0 <= count <= N - start`
- **AND** Len returns count, Get uses a relative checked index, and a zero-count window at the end is valid without a lane read

#### Scenario: Preserve the checked owner's exclusivity
- **WHEN** this block or a nested block uses the owner or one of its ordinary aliases
- **THEN** Len, Capacity and Get remain available but both Set and TryPush are rejected until lexical exit, even if appending would not grow
- **AND** leaving by falling through, return or loop jump ends the loan; an independent function's privately created owner is unaffected

#### Scenario: Views never become values
- **WHEN** the window is assigned, passed, returned, cast, stored, used as a byte buffer, or crosses an asynchronous boundary
- **THEN** the compiler refuses it rather than materializing a reference or generic object; read Get returns an ordinary binary32 scalar copy

### Requirement: Exclusive lexical write windows over packed binary32

An immutable `let` of exact type `PackedWrite<float32>` may bind `owner.WriteSpan(start, count)` in a checked nested synchronous block. It SHALL exclusively loan that packed owner until lexical exit, with no escaping value, backing address, or ABI. This does not alter ordinary List or existing PackedRead permissions.

#### Scenario: Acquire and edit checked elements
- **WHEN** acquiring an exclusive window over N elements
- **THEN** start and count are int32 element counts evaluated once left to right, with `0 <= start <= N` and `0 <= count <= N - start`; an empty end window is valid
- **AND** ordinary lane operations are limited to Len, Get and Set; Get returns a scalar and Set evaluates index then value once before validating the relative index and replacing one binary32 lane
- **AND** rejected bounds do not change any lane, length or capacity; already evaluated argument effects are not undone

#### Scenario: The canonical owner is reserved
- **WHEN** the write window is live, including inside nested blocks
- **THEN** the owner and every alias reject Len, Capacity, Get, Set, TryPush and any additional window; a live read window also prevents acquiring a write window
- **AND** normal exit, return, error, break or continue end the exited lexical loan; a separately created owner in another function remains independent

#### Scenario: No value or backing escape
- **WHEN** a write window is rebound, aliased, cast, stored, passed, returned, used as a byte buffer, or carried across async or ABI boundaries
- **THEN** the checker refuses the use rather than creating a general view value, pointer or runtime reflection carrier

### Requirement: Two independent local packed binary32 owners

A checked ordinary synchronous free function MAY create up to two separately owned outer `PackedList<float32>` instances. Each constructor MUST have independent storage and a fixed checked identity within its current invocation. Direct aliases preserve that identity. Each owner may have one live packed window independently of the other. This does not admit arbitrary owners, generic lists, escaping borrows or a public ABI.

#### Scenario: Separate backings in the same invocation
- **WHEN** a function creates position and velocity lists and directly aliases each
- **THEN** reads, writes, length, capacity and growth apply only to the corresponding owner
- **AND** growth reloads that owner's storage and preserves the other owner's contents, capacity and live window
- **AND** on normal function exit both owned backings are released in reverse creation order; aliases and windows never release storage

#### Scenario: Two independent lexical intervals
- **WHEN** the position owner has an exclusive write window and the velocity owner has a read window, or the owners swap roles
- **THEN** both windows operate on their checked ranges with the existing evaluation and bounds rules
- **AND** same-owner conflicts still reject access through any alias; exiting one block ends only its own loans and preserves outer loans

#### Scenario: Refuse wider ownership
- **WHEN** a function declares a third packed owner, tries to acquire a second live window on the same owner, or tries to store or pass a packed owner or window
- **THEN** the checker rejects the program without adding any raw address, general handle or fallback to ordinary List

### Requirement: Bounded lexical reborrow of a packed write window

A checked direct `PackedWrite<float32>` MAY lend one smaller or equal window to another immutable `PackedWrite<float32>` in a strictly nested block. Only the child SHALL be active. It names the very same checked owner without an address, extra backing or new type. The parent is restored on child block exit. No deeper chain or cross-call transfer is admitted.

#### Scenario: Bounds relative to the parent
- **WHEN** a direct active write window lends a child with `WriteSpan(start, count)`
- **THEN** both signed int32 operands are evaluated once left to right with the parent still active
- **AND** the range must satisfy `0 <= start <= parent.Len()` and `0 <= count <= parent.Len() - start` before translation to the owner
- **AND** an empty end range is valid and gives the child the same exclusive permissions without a lane read or write

#### Scenario: Temporarily suspend only the parent
- **WHEN** the child is live
- **THEN** only the child may access that owner's borrowed lanes, and neither the parent nor owner aliases may be used
- **AND** exit, including a loop jump or early return, ends the child and restores the enclosing loan where still in scope; a distinct owner's current loan is unaffected

#### Scenario: Reject unsupported widening or escape
- **WHEN** attempting a same-block, nested-again, inactive, non-write or unproved parent, or an escaping child
- **THEN** the checker rejects it rather than constructing a view value, upgrading authority or retaining a pointer

### Requirement: Atomic range copy between two checked packed windows

An active `PackedWrite<float32>` MAY call `CopyFrom(reader, dstStart, srcStart, count)` with a named active `PackedRead<float32>` of a different local owner in the same synchronous frame. The implementation MUST validate both complete ranges before a write. The reader is a checked place, not a first-class argument. Neither window or its backing is retained or exposed.

#### Scenario: Preserve both logical extents
- **WHEN** the three signed int32 scalar operands are supplied
- **THEN** they are evaluated once from left to right while both loans stay live
- **AND** each relative start and the full count must fit its logical window, and both translated ranges must fit the actual owner lengths before copying
- **AND** a range miss returns false with both owners unchanged; zero count succeeds without reading or writing a lane only if both empty ranges fit

#### Scenario: Transfer existing binary32 words
- **WHEN** both ranges fit on independently allocated owners
- **THEN** the destination lanes receive the corresponding existing binary32 words, including signed zero, subnormal and canonical numeric NaN
- **AND** no lane outside the destination changes, the source is untouched, lengths/capacities stay fixed and the transfer itself needs no allocation, callback or extra ownership token

#### Scenario: An unproved window is not an operand
- **WHEN** the source or destination is not active, the source is not a named read loan, ownership is not independent, or the operation would cross a task or value boundary
- **THEN** the checker rejects the call rather than forwarding a generic view or allowing the suspended parent to act

### Requirement: F1 二进制正规底数整数幂
VM 与 Cranelift 对已有 `Math.Pow(a, b)` MUST 一次从左到右求值。若 a 是 binary64 正规值 ±2^e（e 为整数），且 b 为 [-2048, 2048] 内的精确整数，则结果按精确指数构造。其余输入保持各后端原有求幂路径。

#### Scenario: 正规结果、次正规结果与溢出
- **WHEN** a 的绝对值为 2^e、b 为约定范围内整数 n
- **THEN** 使用 k=e×n。-1022≤k≤1023 为正规数，-1074≤k<-1022 为精确次正规数，k>1023 为无穷。不先对负幂计算可能溢出的正幂。

#### Scenario: 下溢、符号与不适用条件
- **WHEN** k 低于 -1074，或者结果为零、无穷或有限值且 a 为负
- **THEN** 在 k=-1075 的中点向偶数零舍入，更小也为零。所有结果仅在底数为负且 n 为奇数时保留负号。零、次正规、绝对值并非二的整数次幂或非有限的底数，以及分数、越界或非有限指数，均不进入该子域。

### Requirement: F1 受检定宽整数移位

`Math.ShiftLeft` 和 `Math.ShiftRight` MUST 接收已定型的有符号或无符号 8、16、32、64 位整数与字面量计数。计数须在 0 至该位宽减一之间，含两端。VM 与 Cranelift 共用已检查的移位证据，仅将首操作数求值一次；保持 Math 模块授权。动态计数、越界计数及非整数首操作数在检查期拒绝。

#### Scenario: 定宽位移与结果扩大
- **WHEN** 已定型整数进行移位并被更宽的上下文接收
- **THEN** 左移先截到原位宽，有符号右移补符号位，无符号右移补零；移位零位返回原值，事后才按普通规则扩大结果。

#### Scenario: 计数不取模
- **WHEN** 传入负数、等于或大于原位宽的计数，或不是直接整数字面量的计数
- **THEN** 检查拒绝而不是交给目标机器对位数取模。

### Requirement: One signed exclusive range in the shared native graph

Default self-linked Win64 builds with plugins off SHALL consume one admitted call-free signed int64 exclusive range from the verified scalar graph. Bounds SHALL be captured once in checked order. The native cancellation check SHALL run only on the accepted iteration edge, with the existing typed stop return. The checked latch SHALL advance the hidden cursor once. Range bodies outside this slice, including in test mode, SHALL use existing lowering before emission.

#### Scenario: A signed range has an accepted and an exhausted edge

- **WHEN** the checked range compares its cursor to its captured signed limit
- **THEN** only the true edge checks existing cancellation before executing the body
- **AND** exhaustion exits without polling or advancing.

#### Scenario: A checked lexical transfer uses the correct target

- **WHEN** an admitted range body continues or breaks
- **THEN** continue goes through the single incrementing latch, whereas break goes straight to the exit without an increment.

#### Scenario: A loop is not in the native range slice

- **WHEN** the graph needs a nested loop, while, a call, recoverable arithmetic or another unsupported shape or mode
- **THEN** the native compiler chooses the prior path before emitting graph instructions.

### Requirement: Typed early returns from an admitted native scalar range

Inside an already admitted Win64 scalar range, verified int64 return edges SHALL terminate with their own checked result. A selected return SHALL skip later body operations, the range latch, and the post-range result. The accepted-iteration cancellation poll and its typed stop edge SHALL remain unchanged. Loops or results outside the existing range proof SHALL keep their prior lowering before emission.

#### Scenario: Two checked guards return distinct scalar results

- **WHEN** the admitted loop selects a normal return in either of two guards
- **THEN** it returns that guard's checked scalar value without entering the latch or post-range exit
- **AND** an unselected guard does not evaluate its return expression.

#### Scenario: The existing range proof ends or does not apply

- **WHEN** the loop exhausts, breaks, or its accepted iteration requests cancellation
- **THEN** its existing post-range result or typed cancellation result remains distinct from an in-body return.

#### Scenario: A returning loop has no verified native range plan

- **WHEN** a loop lacks the required latch, has an ownership obligation, or otherwise falls outside the existing slice
- **THEN** native lowering uses the previous path before emitting any graph instructions.

### Requirement: F1 显式 binary32 融合乘加

普通已检查的 `Math.Fma32(a,b,c)` MUST 接收三个 `float32` 值，各求值一次且从左到右。有限操作数按精确 a×b+c 一次舍入到 binary32，采用最近偶数、渐进下溢，溢出为带符号无穷；结果先成为 `float32` 再接受上下文提升。它保持现有 Math 授权，不改变普通乘加或 effect 资格。

#### Scenario: 只在最后舍入
- **WHEN** 精确乘积与 c 相消，或 c 使精确和越过 binary32 的舍入中点
- **THEN** VM 与 Cranelift MUST 按未舍入的乘积求和，最后舍入一次，不先把中间结果舍入到 binary32 或 binary64

#### Scenario: 零的符号与最小正规边界
- **WHEN** 有限乘积与 c 精确抵消、两项均为带符号的零，或舍入到零或由次正规进位为正规
- **THEN** 精确抵消为正零；两个负零相加保留负零，其余零和为正零；非零结果下溢到零保留其精确符号，进位遵循最近偶数

#### Scenario: 无穷与规范 NaN
- **WHEN** 输入是任意 NaN、零乘无穷，或无穷乘积与相反符号的无穷相加
- **THEN** MUST 返回正 quiet NaN，binary32 位为 `0x7fc00000`；其余无穷按 IEEE 符号规则保留

### Requirement: Explicit integer casts in a verified scalar graph

A verified forward, call-free scalar graph SHALL execute admitted explicit primitive integer casts in the VM and ordinary Win64 self-linking. The selected edge SHALL convert the initialized operand once at its written target width and signedness. Unsupported operand types or contexts SHALL retain existing lowering before emission; no cast adds a trap or checkpoint.

#### Scenario: Narrowing survives an explicit wider result

- **WHEN** a selected branch narrows a wider integer and then explicitly widens that narrowed value
- **THEN** the result preserves the bits and sign of the first conversion
- **AND** the unselected branch does not perform its conversion.

#### Scenario: A full-width cast changes interpretation, not bits

- **WHEN** an admitted explicit cast switches signedness between two 64-bit integer types
- **THEN** the returned value preserves the bits and has the checked target interpretation.

#### Scenario: The graph cannot preserve the cast contract

- **WHEN** an explicit conversion has no supported operand type or exact written target, or the candidate combines it with an unadmitted control or numeric-failure path
- **THEN** that function retains the previous executor without emitting any scalar graph instructions.
