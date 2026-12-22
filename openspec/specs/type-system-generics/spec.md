# type-system-generics — 类型、容器泛型、字面量消解与整数回绕

## Purpose

> 范围：类型名解析、内置容器泛型、字面量类型在检查期的消解、整数收窄与回绕、`new Type { ... }` 字面量字段校验。
> 不含：词法与声明语法（见 [`../language-core/spec.md`](../language-core/spec.md)）、注解元数据（见 [`../annotations-reflection/spec.md`](../annotations-reflection/spec.md)）、运行时值表示（见 [`../interpreter/spec.md`](../interpreter/spec.md)）。
> 实现：`crates/wang-core/src/types.rs`、`crates/wang-core/src/checker.rs`。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-primitive-types | 原始类型全表 | [implemented] |
| R2-container-types | 容器泛型与结构体类型 | [implemented] |
| R3-literal-types | LitInt / LitFloat 仅检查期存在 | [implemented] |
| R4-integer-wrap | 整数收窄与回绕语义 | [implemented] |
| R4a-compound-operands | 数值复合赋值操作数 | [partial] |
| R4b-contextual-sign | 浮点二元运算的字面量取负 | [partial] |
| R5-let-inference | `let` 类型推断 | [implemented] |
| R6-struct-literal | 结构体字面量字段完整性校验 | [implemented] |
| R7-method-param-ty | 方法参数类型参与运算 | [implemented]（截至 2026-12-06 21:25，缺回归测试） |
| R8-user-generic-class | 用户自定义泛型 class | [partial]（单只读字段、局部构造推断） |
| R9-user-generic-function | 用户自定义泛型函数 | [partial]（返回裸槽位的普通自由函数默认检查并实例化） |
| R10-any | 顶层 `any` 与显式下转 | [implemented] |
| R11-readonly-field | `readonly` 字段 | [implemented] |
| R12-read-only-collections | `ReadOnlyList/Map/Set` 契约 | [implemented] |

---

## Requirements

### Requirement: Checked explicit binary32 conversions
An explicit `as float32` on a checked scalar integer or floating-point operand MUST evaluate the operand once and round to IEEE-754 binary32 in round-to-nearest, ties-to-even mode before any surrounding binary64 widening. Signed and unsigned integer conversions MUST use the original integer, not a rounded binary64 intermediate. Existing numeric bit observers canonicalize NaN; payloads are not promised.

#### Scenario: Narrowing before widening
- **WHEN** a binary64 argument exactly halfway between 1 and the next binary32 value is cast to float32 in a binary64 return, assignment or call context
- **THEN** the observable widened value is 1, and a value just above the halfway point rounds up.

#### Scenario: Integer midpoint with distinct exact values
- **WHEN** signed or unsigned 64-bit operands are one integer above a binary32 halfway point that cannot be distinguished after first rounding to binary64
- **THEN** source VM, WBC archive runtime and Windows native code round the original integer to the upper binary32 value, without changing the rounding of exact ties or operands below the tie.

#### Scenario: Existing rejected inputs
- **WHEN** a Boolean or a string is cast to float32
- **THEN** the ordinary checker rejects it before execution.

### Requirement: Single rounding for integer literals in a binary32 context

An integer literal already resolved to float32 MUST round its exact signed integer to IEEE binary32, nearest with ties to even, before widening to any execution carrier. This rule applies to scalar slots and to each `Simd.Float32x4` argument. A value actually stored as float64 MUST retain binary64 semantics when later cast to float32.

#### Scenario: Opposite sides of consecutive ties
- **WHEN** 9007199791611905 and 9007200865353727 initialize float32 slots or lanes
- **THEN** both yield bits `0x5a000001`, as for a direct int64 conversion. The exact halfway literals 9007199791611904 and 9007200865353728 yield `0x5a000000` and `0x5a000002`.

#### Scenario: Explicitly retaining the intermediate
- **WHEN** the same two non-tie integers initialize float64 slots before an explicit cast to float32
- **THEN** the wider slots have rounded to the halfway values, so the casts yield `0x5a000000` and `0x5a000002`.

#### Scenario: No extra integer contexts
- **WHEN** the positive literal 9223372036854775808 is used directly as a float32 lane without a uint64 context
- **THEN** the checker still rejects the magnitude with `E_INT_LITERAL_RANGE` before execution.

### Requirement: Checked binary32 scalar arithmetic

Checked scalar binary32 `+`, `-`, `*` and `/` MUST execute in binary32 before a wider consumer sees the result. Operands are evaluated once in source order. Existing literal context and mixed binary32/binary64 promotion stay unchanged. Operators MUST NOT fuse or reassociate the checked operation tree.

#### Scenario: Explicitly typed narrow producers and a wide consumer
- **WHEN** the two operands independently have type float32 and the result is returned, passed, bound or used by a wider arithmetic operation
- **THEN** the consumer receives the already rounded binary32 result widened to binary64. An operation with a true binary64 operand still runs in binary64.

#### Scenario: Per-operation rounding and exact edge values
- **WHEN** typed binary32 expressions multiply and then add, or encounter a binary32 subnormal, signed zero, overflow or NaN
- **THEN** operators round separately, respect IEEE signed zero and overflow, and keep existing canonical NaN bit observation.

#### Scenario: Existing contextual literals
- **WHEN** the surrounding type assigns a type to an untyped numeric literal
- **THEN** this does not change existing literal inference or add a new promotion rule for unsized results.

### Requirement: Packed int32 vector values
The checker MUST distinguish int32x4 values from scalars. Each vector MUST contain four int32 lanes with a 16-byte payload and alignment. VM arithmetic MUST wrap per lane and Cranelift MUST lower the same operations to native vector IR. Values copy on assignment, argument passing and return. No implicit scalar conversion is permitted. Vector fields, globals, boxing, collections, interface, extern, entry and task slots are forbidden.

#### Scenario: Vector arithmetic
- **WHEN** a program calls Simd.Int32x4 and applies Simd.Add, Simd.Sub or Simd.Mul
- **THEN** Simd.Lane reads the new signed lane without modifying any input, and Simd.SizeOf and Simd.AlignOf report 16.

#### Scenario: Invalid lane
- **WHEN** Simd.Lane uses a nonliteral index or an index outside 0 through 3
- **THEN** type checking fails before execution.

### Requirement: Bounded nested value structs

A value struct MAY embed other value structs up to sixteen levels and four total int32 or float32 leaves. Checked layout MUST preserve declaration order, four-byte alignment and inline offsets. Construction, selection, assignment and calls MUST copy by value. Cycles, unsupported field types and larger shapes MUST be rejected before execution.

#### Scenario: Packed embedded float record

- **WHEN** a value struct contains an inline two-float32 record followed by a float32
- **THEN** its size is 12, alignment is 4, field offsets are 0 and 8, and VM and native reads preserve the nested values independently of copies.

#### Scenario: Structural layout fingerprint

- **WHEN** the shape of a nested field changes without changing the outer size or offsets
- **THEN** the outer layout fingerprint changes while existing flat layout fingerprints remain unchanged.

### Requirement: Checked fixed-length inline array fields

A value struct MAY contain immutable [T; N] fields of int32, uint32, float32, uint64 or a nominal POD record. The padded payload MUST fit 16 bytes and N MUST be 1 through 4. Construction MUST require an exact-length literal, evaluating elements once left to right. In-range literal indices MUST project the full aligned element by value without a heap array fallback.

#### Scenario: Compact grouped coordinates

- **WHEN** a value struct declares xy: [float32; 2] followed by z: float32
- **THEN** its alignment is 4, size is 12, and the inline xy occupies the first eight bytes. The VM and native code preserve by-value copy and scalar projection.

#### Scenario: Same width is not a type proof

- **WHEN** a field expects a POD record but the supplied element has a different declaration, or a local owner record is used as an element
- **THEN** the checker rejects it, even if the names, sizes or structural fingerprints agree.

#### Scenario: Whole element projection

- **WHEN** an array contains two eight-byte records or two uint64 values
- **THEN** the second value occupies its own two-word interval, the receiver is evaluated once, and a projection preserves both words, including bit 63.

#### Scenario: Checked runtime lane

- **WHEN** an otherwise admitted POD inline field is read with a nonliteral index of exact type int32
- **THEN** the receiver and index are each evaluated once, receiver first, and the existing fixed extent is checked before the element is projected by value. A runtime index outside 0 through N-1 follows the checked packed-record array index failure. This does not create a heap array, storage reference or writable field.

#### Scenario: Invalid fixed storage or read

- **WHEN** a fixed array field has an incorrect initializer count or type, is used as a whole first-class value, uses an out-of-range literal, or has a nonliteral index not of exact type int32
- **THEN** source checking rejects the use before execution; dynamic array semantics do not substitute for fixed fields.

### Requirement: R1-primitive-types — 原始类型全表 [implemented]

类型检查器 MUST 接受 `types.rs::Type::from_name` 列出的原始类型名：`void`、`bool`、`int`、`int8`、`int16`、`int32`、`int32x4`、`int64`、`uint`、`uint8`、`uint16`、`uint32`、`uint64`、`byte`、`rune`、`float`、`float32`、`float32x4`、`float64`、`string`、`json`、`any`。短名 `i8` / `i16` / `i32` / `i64` / `u8` / `u16` / `u32` / `u64` / `f32` / `f64` MUST NOT 解析；它们没有兼容别名，诊断需给出对应全称。未列出的名字 MUST 解析为错误类型并产出诊断。

#### Scenario: R1-primitive-types 场景
- **Given** 源码 `var n: int = 0;`，**When** 执行 `wang check examples\Hello.wang` 所在包，**Then** 类型解析通过。
- **Given** 源码 `var n: int32 = 0;`，**When** 检查，**Then** 类型解析通过。

**R1-primitive-types 约束与验证依据**

- 依据：`crates/wang-core/src/types.rs`（`Type::from_name`）
- 约束：`string` 是唯一字符串类型名，`str` / `text` 不是有效类型；`json` 为运行期动态值类型；`void` 不能用作变量类型与参数类型（见 R5 与 language-core R7）。

### Requirement: R2-container-types — 容器泛型与结构体类型 [implemented]

类型系统 MUST 支持以下复合类型：数组 `[T]`、`List<T>`、`Map<K, V>`、`Set<T>`、`Queue<T>`、`ReadOnlyList<T>`、`ReadOnlyMap<K, V>`、`ReadOnlySet<T>`，以及结构体类型（内部键为全限定名，形如 `m0::Vec2`）。

#### Scenario: R2-container-types 场景
- **Given** `let xs: List<int> = List.New();`，**When** 运行 `examples\Tour.wang`，**Then** 输出 `list len=5`，容器元素按 `int` 收窄。
- **Given** `let scores: Map<string, int> = Map.New(); scores.set("wang", 100);`，**When** 运行，**Then** `scores.get("wang")` 返回 `100`。
- **Given** `struct P { x: float32; y: float32; }`，**When** 检查，**Then** 结构体登记键为模块限定的 `P`，`Type::Struct(key)` 参与字面量构造校验（见 R6）。

**R2-container-types 约束与验证依据**

- 依据：`crates/wang-core/src/types.rs`（`Type::Array/List/Map/Set/Queue/Struct`）、`ast.rs`（`TypeRefKind::Named { args }`）
- 约束：泛型形参仅限上述内置容器；`Map` 必须有两个类型实参，其余容器必须有一个；结构体类型以 `key`（`模块::名`）登记到 `StructDef`。
- 约束：容器构造由内置函数 `List.New()` / `Map.New()` / `Set.New()` / `Queue.New()` 产生（见 [`../interpreter/spec.md`](../interpreter/spec.md) 内置方法分派）。

### Requirement: R3-literal-types — LitInt / LitFloat 仅检查期存在 [implemented]

`LitInt(int64)` 与 `LitFloat(u64)` MUST 只在类型检查期间携带字面量精度信息；在进入执行阶段前 MUST 消解为具体的整数/浮点类型，运行时值 MUST NOT 出现字面量类型。

- 依据：`crates/wang-core/src/types.rs`（`Type::LitInt/LitFloat`、`is_literal`）、`checker.rs`（`settle_literal`）
- 约束：无目标类型的整数字面量按 `int64` 收口；浮点按 `float64` 收口；字面量越界按 R4 的回绕/报错规则处理；`Value` 表示中不存在字面量变体（见 [`../interpreter/spec.md`](../interpreter/spec.md) R2）。

#### Scenario: R3-literal-types 场景
- **Given** `let v = 42;`，**When** 检查，**Then** 初始化表达式的字面量类型在 `declare` 前被 `settle_literal` 消解为 `int64`。
- **Given** 运行期 `Reflect.TypeOf(1)`，**When** 求值，**Then** 返回 `int64`，不返回字面量文本。

### Requirement: R4-integer-wrap — 整数收窄与回绕语义 [implemented]

有符号整数 MUST 按目标位宽做二补码回绕：`IntTy::wrap` 依次 `as i8 / as i16 / as int as int64`，`int64` 为恒等；无符号整数 MUST 按 `UIntTy::wrap` 回绕，`u64` 为恒等；越界赋值 MUST 按位截断而非 panic。

- 依据：`crates/wang-core/src/types.rs`（`IntTy::wrap`、`UIntTy::wrap`、`wrap_signed`、`wrap_unsigned`）、`checker.rs`（`coerce` 范围比较）
- 约束：检查期字面量越界按目标类型 `min()/max()` 比较并产出诊断；运行期算术结果由 `wrap` 截断到目标位宽；`float32` 值在热更保留时按 `float32` 精度比对（见 [`../hot-reload-modules/spec.md`](../hot-reload-modules/spec.md) R5）。

#### Scenario: R4-integer-wrap 场景
- **Given** `var x: i8 = 256;`，**When** 检查并运行，**Then** 存储值经二补码回绕为 `0`（`256 as i8`）。
- **Given** `var y: u8 = 255; y += 1;`，**When** 运行，**Then** 回绕为 `0`，不触发溢出 panic。

### Requirement: R4a-compound-operands — 数值复合赋值操作数 [partial]

数值 `+= -= *= /= %=` MUST 区分右侧字面量和已定型值。裸字面量按左侧数值类型检查和具化，整数目标拒绝超出其范围的字面量；浮点目标可以接受整数字面量。已定型操作数 MUST 遵守普通算术的整数/浮点、符号分界；同族不在运算前把较宽右值收窄到左侧。仅在写回时按原目标位宽回绕或舍入，不改变普通赋值、求值次数和顺序。

- 依据：`crates/wang-core/src/checker.rs`、`crates/wang-core/src/ir/store.rs`、`docs/numeric-failure-edges.md`。
- 范围：标量更新。沿用现有显式转换、字符串追加与非数字诊断；不定义移位运算、向量或跨平台浮点一致性。

#### Scenario: 字面量的目标类型和边界
- **WHEN** 用源码、WBC 归档或默认 Windows 原生程序执行 `var f: float32 = 1.5; f += 2;` 和 `var x: uint64 = 1; x += 18446744073709551615;`
- **THEN** 结果分别为 3.5 和 0。对 `uint8` 目标，`+= -1` 和 `+= 256` 均在检查时拒绝，不把越界的输入混同于算术回绕。

#### Scenario: 先运算再写回
- **WHEN** `uint8` 的 255 除以已定型的 `uint16` 值 256 并写回，或 `float32` 的 -16777216 加已定型的 `float64` 值 16777217 并写回
- **THEN** 前者得到 0 而非除零，后者得到 1；换成裸的 `16777217` 则先按 `float32` 具化，结果为正零。

#### Scenario: 检查期拒绝混族
- **WHEN** 用任一数字复合运算符混合已定型的整数与浮点，或有符号与无符号整数
- **THEN** `wang check --json` 以非零退出，在右侧操作数报告与普通算术同类的错误，提示显式转换。直接用 `=` 把较宽整数赋给较窄目标仍不合法。

### Requirement: R4b-contextual-sign — 浮点二元运算的字面量取负 [partial]

当普通二元运算的一边是已定型的 `float32` 或 `float64`，另一边是尚未定型的整数字面量及其一元负号链，且现有检查规则选定该浮点类型时，检查器 MUST 把相同上下文传到字面量和每一层取负。左右位置等价。不得先用整数取负抹去零的符号，不得扩大已定型整数的隐式转换范围。

#### Scenario: 内部类型与零符号
- **WHEN** `one` 是任一浮点宽度的 1，且无声明类型的局部变量分别接收 `one * -0`、`-0 * one`、`one * -(-0)`、`-(-(-0)) * one`
- **THEN** 结果按位依次为负零、负零、正零、负零。先将整数零取负存为整数，再显式转浮点，仍为正零。

#### Scenario: 非零与拒绝边界
- **WHEN** 字面量 `-16777217` 与 `float32` 的 1 相乘，或 `-9007199254740993` 与 `float64` 的 1 相乘
- **THEN** 结果分别为 -16777216 与 -9007199254740992。整数位置仍拒绝超宽字面量；浮点值与已定型整数算术仍需要显式转换。

### Requirement: R5-let-inference — `let` 类型推断 [implemented]

`let` / `var` 声明 MUST 允许省略类型标注；省略时类型由初始化表达式推断得出；标注时 MUST 用标注类型对初始化表达式做检查。

- 依据：`crates/wang-core/src/checker.rs`（`Stmt::Let` 分支：`declared`、`inferred`、`final_ty = settle_literal(...)`）
- 约束：初始化表达式产出 `void` MUST 报 `variable initializer cannot produce \`void\``；推断不出泛型实参 MUST 报 `cannot infer generic type arguments; add a type annotation such as \`List<int>\``；变量类型为 `void` MUST 报错。
- 约束：方法参数参与运算的现状与边界见 R7（曾存在的缺陷已修复，缺回归测试）。

#### Scenario: R5-let-inference 场景
- **Given** `let name = "wang";`，**When** 运行 `examples\Hello.wang`，**Then** `name` 推断为 `string`，插值输出 `hello wang`。
- **Given** `let xs = List.New();`（无标注），**When** 检查，**Then** 诊断要求补 `List<int>` 之类的标注，而非静默通过。

### Requirement: R6-struct-literal — 结构体字面量字段完整性校验 [implemented]

`new Type { f: v, ... }` MUST 校验字段集合：出现结构体不存在的字段 MUST 报 `struct \`<name>\` has no field \`<field>\``；缺少必填字段 MUST 报 `missing field \`<field>\` in \`<name>\` literal`；同一字段重复初始化 MUST 报 `field \`<field>\` is initialized more than once`。

- 依据：`crates/wang-core/src/checker.rs`（`ExprKind::StructLit` 分支：`seen` 查重、`def.fields` 匹配、缺字段遍历）
- 约束：每个已匹配字段的初始化值 MUST 按字段声明类型 `check_expr`；字段顺序不影响校验；带模块前缀的 `new m.Type { }` 解析规则见 language-core R11。

#### Scenario: R6-struct-literal 场景
- **Given** `class Player { name: string, hp: int, }` 与 `new Player { name: "Neko" }`，**When** 检查，**Then** 诊断含 `missing field \`hp\` in \`Player\` literal`。
- **Given** `new Player { name: "Neko", hp: 100, xp: 5 }`，**When** 检查，**Then** 诊断含 `struct \`Player\` has no field \`xp\``。
- **Given** `new Player { name: "Neko", name: "Dog", hp: 1 }`，**When** 检查，**Then** 诊断含 `field \`name\` is initialized more than once`。

### Requirement: R7-method-param-ty — 方法参数类型参与运算 [implemented]（截至 2026-12-06 21:25 构建实测，缺回归测试）

方法参数在签名中保留类型标注，运行期按位置绑定值；参数参与 `*` / `+` 等算术运算已可正常求值。早前 `invalid arithmetic result type` 缺陷已修复，但方法相关回归测试尚未入库（交 v0-2 变更），本需求 MUST NOT 描述为已稳定。

- 依据：`crates/wang-core/src/checker.rs`（方法 `params` 收集，`resolve_type`）、`crates/wang-core/src/interp.rs`（`call_method` 按索引绑定参数）
- 探测命令：`target\debug\wang.exe run examples\Class.wang`
- 约束：回归测试未入库；参数与成员/字面量混用、溢出转换等边界组合未逐条实机验证。language-core R7 曾引用的同一缺陷现已修复，仍以回归测试补齐为准。

#### Scenario: R7-method-param-ty 场景
- **Given** 方法 `fn dbl(x: int) -> int { return x * 2; }` 位于 class 内，**When** 调用 `e.dbl(4)`，**Then** 返回 `8`；`fn add(a: int, b: int) -> int { return a + b; }` 调用 `add(1, 2)` 返回 `3`（21:25 基线实测）。
- **Given** `examples\Class.wang` 的 `heal` / `buff`，**When** 执行 `wang run examples\Class.wang`，**Then** 输出 `heal -> 120`、`buff -> 240`（`self.hp` 与参数 `amount` / `mult` 参与加减乘均正常）。

### Requirement: R8-user-generic-class — 由只读字段推断泛型类 [partial]

一个或两个类型参数的泛型类，每个参数恰好对应一个只读裸参数字段时，MUST 按限定声明和**类型参数声明顺序**排列的具体类型元组生成实例。字段名决定实参归属；VM 与 Cranelift MUST 按**字段声明顺序**分别求值一次，使用相同的受检具体字段和直接 getter。每个字段最多有一个无参数、无注解的同步 getter，其返回声明的槽位 MUST 与所读字段的槽位相同。未证实的类形状和动态边界 MUST 拒绝，不得按擦除对象执行。

#### Scenario: 已知字段决定对象和方法类型

- **WHEN** 用 `new Box { value: 1.25 }` 构造声明 `readonly value:T` 的类，并调用其直接 getter
- **THEN** 读取的类型为 float64，VM 和原生程序同样输出 1.25，无需返回值强制转换。

#### Scenario: 拒绝原本被擦除的类型不匹配

- **WHEN** 用 int32 字段构造对象，再把 getter 的结果赋给 bool，或把对象传给 any
- **THEN** 普通检查拒绝错误赋值与动态逃逸。

#### Scenario: 字段顺序和类型参数顺序分离

- **WHEN** `Entry<K,V>` 先声明 `payload:V` 再声明 `key:K`，构造时先写 int32 的 key 再写 bool 的 payload
- **THEN** 先求值 payload，再求值 key。实例元组为 (int32, bool)，同一声明和元组复用实例，(bool, int32) 不复用该实例。

#### Scenario: 两实参恰好同型也不能跨槽

- **WHEN** `GetKey()->K` 返回 `self.payload`，payload 的声明类型为 V，而两处实参都是 int32
- **THEN** 构造时检查报 `E_GENERIC_CLASS_DECL`，不通过恰好相同的具体类型推翻符号检查。

此范围仅限同步局部推断，允许省略 getter。显式类型实参、可变字段、同一槽位的多个字段、接口、通用方法和约束仍未完成。回归见 `generic_classes.rs`、`generic_class_pairs.rs` 和 `b04-inferred-class-pairs.test.wang`。

### Requirement: R9-user-generic-function — 用户自定义自由函数的限定类型槽

无注解自由函数声明返回自己的裸类型参数时，检查器 MUST 将参数按限定声明和序号绑定，从直接调用推断一至两个具体参数。两端 MUST 使用同一个受检实例，不能回退至擦除。未证明的签名、函数体、目标和实参 MUST 在检查期拒绝。

#### Scenario: 从独立实参推断不同槽位

- **WHEN** `fn first<T,U>(left:T,right:U)->T { return left; }` 以 `first(7,"ignored")` 调用
- **THEN** 实例的实参为 int32 和 string，VM 与 AOT 同样返回 7。

#### Scenario: 不允许把第二个槽位当作第一个返回

- **WHEN** 上述函数声明返回 T 却写成 `return right`
- **THEN** 检查器在返回表达式上报告 `E_GENERIC_SLOT`，即使实参偶然同型。

其他普通函数签名仍保留擦除。显式类型实参、约束和通用递归实例化尚未实现。回归见 `specialized_generics.rs` 和 `examples/Generics.wang`。

### Requirement: Qualified slots for ordinary checked methods

An unannotated ordinary synchronous method with a checked bare result slot
on a concrete non-generic class without interface dispatch MUST bind one or
two scalar slots by the owning declaration and their original ordinal.
The existing single-slot direct scalar equality proof may likewise be used
on this concrete receiver.

#### Scenario: Instance identity follows the owning declaration

- **WHEN** the same class and method spelling appears in two different modules,
  or the concrete tuple is opposed
- **THEN** the two call sites MUST NOT reuse the same checked instance

#### Scenario: A bare result slot cannot come from another slot

- **WHEN** a call would supply the bare result slot from a different slot
- **THEN** it is rejected, even when the inferred operands coincidentally share
  the same type

#### Scenario: Type arguments and extra parameters are refused

- **WHEN** a type parameter is written with type arguments such as `T<int32>`,
  or `@Specialize` declares more than one type parameter
- **THEN** the checker rejects the type-argument form instead of silently
  resolving it as a bare parameter, and the method contract still admits only
  one type parameter

#### Scenario: Scope of the direct-call contract

- **WHEN** the receiver is an arbitrary generic receiver, dispatch goes through
  an interface, the method recurses, or host ABI or value layout is involved
- **THEN** this checked direct-call contract does not apply

### Requirement: R10-any — 顶层 `any` 与显式下转 [partial]

语言 SHALL 把 `any` 作为用户可写的顶层动态类型：

#### Scenario: The outer runtime tag cannot restore a checked identity

- **WHEN** an explicit cast or contextual assignment tries to recover an unproven contained nominal or ownership/view type or a function signature from an erased value or slot
- **THEN** checking reports `E_ERASED_TYPE_IDENTITY` at the source operand rather than granting a type from the outer tag. Dedicated typed-channel and async-view rules keep their own diagnostics.
- Direct class/interface recovery from `any` still requires runtime evidence of the exact declaration or implementation. Concrete typed flows, byte buffers and existing scalar-only compatibility paths are not changed by this rule; it does not introduce reified runtime type tags for general aggregates.

#### Scenario: R10-any 场景
- **Given** `let boxed: any = 42; let n = boxed as int;`，**When** 运行，**Then** `n == 42`。
- **Given** `let boxed: any = 42; let s = boxed as string;`，**When** 解释器执行，**Then** 报 `cannot cast`；当前未提供动态标签的原生构建 MUST 在生成该程序前报 `E_NATIVE_ANY_STRING: cannot cast ...`。
- **Given** `let boxed: any = new Circle { ... };` 且 `Circle implements Shape`，**When** `boxed as Shape` 并调用接口方法，**Then** 动态分派成功，`Reflect.IsType(boxed, "Shape")` 为 `true`。

#### Scenario: 仅放行已证明的原生字面量

- **WHEN** 无插值字符串字面量已经在当前函数内生成，且 `any` 局部别名仍传递该字面量的同一 SSA 值
- **THEN** 原生 `as string` MUST 保留包括空串、嵌入 NUL 和非 ASCII 在内的原值。不能把寄存器宽度或类型提示当作来源证明。

#### Scenario: 原生缺少字符串来源证明

- **WHEN** 目标是 `string`，来源是未证明的 `any` 参数、字段、容器元素、改写值或其他合流值
- **THEN** 原生编译 MUST 明确拒绝，不能解释其原始字为字符串，也不能静默退回 VM。这个限制不改变普通静态 `string` 路径。

#### Scenario: 已证明的原生类实例和接口

- **WHEN** 当前函数内的普通类构造或已解析的 `Reflect.New` 产生具体实例，擦除后的局部仍持有同一 SSA 定义
- **THEN** 原生下转 MUST 只允许该实例的项目内完整类键，或该类显式实现的完整接口键。源码显式下转目标和上下文结果都必须成立；不能只比较显示名。

#### Scenario: 缺失或不匹配的原生类来源

- **WHEN** 原生 `any` 到普通类或接口的下转缺少该构造证明，或实际项目键与所需键不匹配
- **THEN** 生成对象前 MUST 报 `E_NATIVE_ANY_CLASS: cannot cast ...`，不得通过读取未知运行时字来探测类型，不得静默切换到 VM。参数、字段或不同值的合流不凭声明类型获得证明。

**R10-any 约束与验证依据**

- 任意类型 MUST 可隐式赋给 `any`。
- `any` MUST NOT 隐式赋给具体类型；必须写 `value as T`。
- `any -> T` 下转 MUST 在运行期校验真实类型；失败 MUST 抛 `cannot cast ...`，不得静默变 `0` / 空串。原生只静态证明上述字符串字面量和类构造子集；其余字符串、类或接口下转的构建期拒绝不是完整动态检查。
- `Reflect.IsType(value, "T")` SHALL 作为下转前探测；支持原始类型、容器、`ReadOnly*`、类名、接口名与 `"any"`。
- 内部泛型擦除占位 MUST 使用 `Type::TypeParam`，不得复用 `Type::Any`；`TypeParam` 保持双向兼容。

- 依据：`crates/wang-core/src/types.rs`（`Type::Any` / `Type::TypeParam`）、`checker.rs`（`assignable` / `castable`）、`interp.rs`（`cast_value` / `checked_any_cast`）、`builtins.rs`（`Reflect.IsType`）
- 回归：`any_requires_an_explicit_downcast`、`any_does_not_flow_back_implicitly`、`any_downcast_is_checked_at_runtime`；`build/design-test.wang` 与 `build/design-iface.wang` 解释器/AOT 输出一致。

### Requirement: R11-readonly-field — `readonly` 字段 [implemented]

class 字段 SHALL 支持 `readonly name: Type;`：

#### Scenario: R11-readonly-field 场景
- **Given** `class Player { readonly id: int; }` 与 `new Player { id: 7 }`，**When** 读取 `p.id`，**Then** 得到 `7`。
- **Given** 同上，**When** `p.id = 9;`，**Then** 检查期报 `field \`id\` is readonly`。

**R11-readonly-field 约束与验证依据**

- `new Class { ... }` MUST 允许初始化 readonly 字段。
- 初始化后任何赋值/复合赋值 MUST 在检查期报 `field ... is readonly`。
- 当前约束在共享 checker 完成；AOT 与解释器都不会执行非法赋值。`Reflect.FieldSet` 在解释器与 AOT 生成代码中也会拒绝 readonly 字段，与直接赋值一致。

- 依据：`ast.rs`（`FieldDecl.readonly`）、`lexer.rs`（`Readonly`）、`parser.rs`（字段解析）、`checker.rs`（`StructDef.readonly_fields` 与赋值检查）、`builtins.rs`（反射写入校验）
- 回归：`readonly_fields_are_immutable_after_construction`、`readonly_fields_cannot_be_mutated_through_reflect`。

### Requirement: R12-read-only-collections — 只读集合契约 [implemented]

语言 SHALL 提供 `ReadOnlyList<T>`、`ReadOnlyMap<K, V>`、`ReadOnlySet<T>` 作为内建只读契约：

#### Scenario: R12-read-only-collections 场景
- **Given** `let xs: List<int> = List.New(); let ro: ReadOnlyList<int> = xs;`，**When** `ro.len()` / `ro.where(is_even)`，**Then** 查询成功。
- **Given** 同上，**When** `ro.push(4);`，**Then** 检查期报 `mutates a ReadOnlyList`。
- **Given** `Map<string, int>` 赋给 `ReadOnlyMap<string, int>`，**When** `set` / `remove` / `clear`，**Then** 检查期拒绝；`get/has/keys/values` 可用。


#### Scenario: R12-read-only-collections 场景（当前已通过）
- **Given** `fn identity<T>(value: T) -> T { return value; }`，**When** `Io.Println(identity(42))`，**Then** 输出 `42`。
- **Given** `fn first<T, U>(left: T, right: U) -> T`，**When** `first(7, "ignored")`，**Then** 返回 `7`，解释器与 AOT 一致。

**R12-read-only-collections 约束与验证依据**

- `List<T>` / `[T]` MUST 可赋给 `ReadOnlyList<T>`；`ReadOnlyList` 元素类型协变。
- 只读类型 MUST 暴露读取/查询方法，MUST 拒绝 `push/pop/set/insert/remove/clear`（Map 的 `set/remove/clear`，Set 的 `add/remove/clear`），错误文本 MUST 含 `ReadOnlyList` / `ReadOnlyMap` / `ReadOnlySet` 与 `mutates`。
- 运行时 MUST 复用同一个 `List/Map/Set` 值，不增加包装；AOT 与 Wasm 同一行为。
- 只读契约是内建类型，不是用户可声明的 `interface`；用户可声明接口仍走 `interface` 语法。

- 依据：`types.rs`（`ReadOnlyList/Map/Set`）、`checker.rs`（`assignable`、`check_method` 只读表、索引读取、`check_linq_method`）、`interp.rs` / `wang-aot/src/lib.rs` 默认值
- 回归：`read_only_collections_expose_queries_but_reject_mutation`。

### Requirement: Column-oriented int32 storage
The built-in Wang package soa MUST group rows by column in a contiguous little-endian byte buffer. Simd.Load and Simd.Store MUST accept unaligned byte offsets, check the complete 16-byte window before access and copy by value. Invalid shapes, columns, rows and lane blocks MUST fail without modifying adjacent columns.

#### Scenario: A tail is not a full vector
- **WHEN** a column of five rows is followed by another column
- **THEN** reading row four as a scalar succeeds, but a vector starting there fails even when the backing buffer has room.

### Requirement: Checked binary32 vector byte access

Simd.LoadFloat32 and Simd.StoreFloat32 MUST operate on one unaligned little-endian 16-byte range in bytes. A load MUST return a value copy; a store MUST validate the entire range before mutation. A load directly followed by a store MUST preserve all binary32 words without scalar conversion.

#### Scenario: Full-width forms check the concrete buffer

- **WHEN** the full-width Load and Store forms are used for either lane type
- **THEN** the concrete byte buffer is checked before any erased coercion, and
  the unmodified signed int32 offset is validated before payload access

#### Scenario: Widening and erasure

- **WHEN** an operand widens losslessly to int32, or an erased operand is offered
  as the buffer or the offset
- **THEN** the widening is allowed, while the erased operand does not prove the
  required type and is refused

#### Scenario: Exact lane bits

- **WHEN** an unaligned byte window contains four binary32 words including signed zero, a subnormal or a NaN payload
- **THEN** VM and native code copy the same exact words while leaving adjacent bytes unchanged.

#### Scenario: Invalid or unsupported access

- **WHEN** an access supplies an invalid offset/range, wrong value type, or an unsupported storage type
- **THEN** the operation fails before access or mutation, with no integer-vector or scalar fallback.

### Requirement: Checked binary32 vector registers

A `float32x4` value MUST have four binary32 lanes and be distinct from `int32x4` and scalar types. Checked construction, addition and multiplication MUST round lane-wise in binary32, without implicit fusion. Extraction MUST use a checked literal index from 0 through 3. Initially only local values and direct synchronous typed calls are supported.

#### Scenario: Checked vector execution

- **WHEN** the same checked program constructs float32x4 values, adds or multiplies them, and extracts a lane
- **THEN** VM and Cranelift execute the same typed operation and observe the same binary32 lane semantics.

#### Scenario: Incompatible input or escape

- **WHEN** a program supplies the wrong vector kind, a nonliteral or out-of-range lane, or an unsupported storage or conversion
- **THEN** the checker rejects it rather than using a private carrier, a boxed slot or an implicit scalar path.

### Requirement: Checked scalar generic equality returns bool without erasure

A synchronous unannotated module function with two bare operands of one type parameter and a single direct equality or inequality return of bool SHALL specialize for two identical concrete operand types: bool, a signed or unsigned integer type, binary32 or binary64. The private instance SHALL reuse ordinary checked equality and the existing instance cache and budget without an erased fallback.

#### Scenario: Equality uses the concrete representation

- **WHEN** supported predicates compare binary32 or binary64 opposite signed zeros, NaN, or same-width integer and Boolean values
- **THEN** the source VM, WBC archive and native executable agree with the equivalent non-generic checked operator.

#### Scenario: Incompatible operands are diagnosed

- **WHEN** a certified predicate is called with mixed numeric types, non-scalar operands, or the wrong checked call form
- **THEN** source checking rejects the operation with the existing specialization diagnostics.

### Requirement: Checked float32x4 comparison and whole-lane selection

Simd.LessFloat32 SHALL return int32x4 masks with -1 for true and 0 for false, using ordered binary32 comparisons and the scalar NaN error. Simd.SelectFloat32 SHALL use a zero mask lane to choose the false input and any nonzero lane to choose the true input. Each operand SHALL execute once in source order. These operations SHALL use the existing Simd policy and ordinary typed call scope, with no new ABI.

#### Scenario: Move and clamp four boxes

- **WHEN** a program compares four independently moved coordinates to their lower and upper bounds and selects lane-wise
- **THEN** source, WBC archive and native execution produce the same lanes, preserve chosen signed zero and use whole-lane selection for either negative or positive nonzero masks.

#### Scenario: An ordered comparison cannot compare NaN

- **WHEN** any lane of either checked comparison operand is NaN
- **THEN** the normal execution path reports the existing numeric error after the operands, without publishing a mask or performing later program effects.

#### Scenario: Closed typed and module boundary

- **WHEN** inputs have the wrong vector types, the Simd module is disabled, or source uses the pair in an unproved effect or scoped task contract
- **THEN** existing checking refuses it without changing the semantics of ordinary by-value addition, multiplication, lane extraction or byte access.

### Requirement: A value slot cannot be initialized with a statically void result

The checker MUST reject a statically `void` type used as an array element, an ordinary generic argument or an interface parameter, even in an otherwise unused declaration. It MUST issue a diagnostic before returning a recovery type. A missing value MUST NOT become a value via inference, a dynamic slot, a generic placeholder or a cast to `any`. A sequence mapping callback MUST produce a value.

#### Scenario: An apparent value is absent
- **WHEN** a field has type `[void]`, a generic argument in `Map<string, void>` has no value, or a `void` call supplies an inferred array element, an explicit `any` slot or return, a strong owner, an arena slot or a dynamic field
- **THEN** checking MUST fail with `E_VOID_VALUE` at the offending type or producer. A typed `Option` payload still has its own restrictions and diagnostics.

#### Scenario: Every path has a value
- **WHEN** one arm omits a required field, a function returns a value on only one of several reachable branches or only inside a possibly empty loop, or a match omits `Option.None()`
- **THEN** the existing constructor, return or match checks MUST reject the incomplete program; a written `void` expression under `any` is not a substitute for a value.

#### Scenario: Statements and absence are distinct
- **WHEN** a script with no explicit return ends in a semicolon-free `void` call
- **THEN** only the synthesized script echo return MAY consume that no-result expression without echoing an extra value. Explicit returns in source functions remain checked. Void statements, valid dynamic values, initialized containers, and exhaustive matches distinguishing `Some(0)` from `None()` MUST retain their meanings.

### Requirement: Definite value returns on proven control edges

After checking all statements, an unannotated synchronous non-generic module function MAY additionally establish a required return by following proven Boolean edges. The proof MUST consider both outcomes of an unknown branch. A loop cannot prove a return merely by not terminating. Existing return checks and generic declaration proofs MUST remain available independently.

#### Scenario: A required value on every reachable edge
- **WHEN** a literal Boolean, negation or left-to-right short circuit determines an if edge or proves entry into a while whose first iteration always returns a value
- **THEN** the checker MUST accept a complete return without a dummy fallback; every expression, constructor, return and match arm still has to type-check, including skipped ones.

#### Scenario: A jump is not a return
- **WHEN** the only return depends on a potentially empty loop, follows a possible break or continue in the same iteration, or requires another iteration
- **THEN** the additional proof MUST NOT certify the result. A break leaves only its own loop. A reachable continue, a backedge, an unknown while condition or a for range is outside this proof.

### Requirement: Packed int32 vector mask pipeline

Ordinary checked calls to `Simd.LessInt32`, `Simd.SelectInt32` and `Simd.MaskBits` MUST use concrete int32x4 inputs evaluated once in source order. Signed comparison produces -1 or 0 per lane. Selection copies the whole true lane for any nonzero mask and the false lane for zero. MaskBits returns uint32 with bit i set exactly for nonzero lane i, where lane zero maps to the least significant bit. Simd policy and existing effect restrictions still apply.

#### Scenario: Signed compare can become a scalar decision
- **WHEN** four signed integer lanes compare below, equal to or above their corresponding inputs
- **THEN** only strictly smaller lanes obtain -1; a mask compressed from that vector has just those lane bits set, with all bits 4 through 31 zero

#### Scenario: Masks are not sign bits or blends
- **WHEN** a mask contains a mix of positive, negative and zero lanes, including even positive values
- **THEN** every nonzero lane is true for both operations; selection copies an entire lane and MaskBits does not use only the input lane's sign, least significant bit or byte order

#### Scenario: Native registers remain packed
- **WHEN** an ordinary checked Win64 native call feeds a predicate result through the mask pipeline
- **THEN** it uses packed vector comparisons and selection, then a vector-to-scalar mask operation, with no implicit lane extraction, allocation, or runtime helper. No additional task, FFI, effect, or storage shapes are admitted.

### Requirement: Checked binary32 vector prefix windows

`Simd.LoadFloat32Tail` and `Simd.StoreFloat32Tail` MUST evaluate their concrete operands once in source order. Offset is a byte offset, lane count is int32 in 0..4, and the whole requested little-endian prefix MUST fit the logical bytes length before any payload access. Loads fill unused lanes with positive zero, and stores do not touch bytes outside the requested prefix.

#### Scenario: Exact end and empty windows
- **WHEN** a requested prefix reaches logical byte end, or a zero-count request starts there
- **THEN** the request succeeds; a zero-width load returns four positive-zero words and neither zero-width operation accesses payload

#### Scenario: Unaligned raw values and a suffix canary
- **WHEN** a byte-granular prefix contains signed zero, a subnormal, infinity or a NaN payload
- **THEN** only active lane words are loaded or stored, bit-for-bit in source order, and the destination prefix and suffix outside the requested interval remain untouched

#### Scenario: Count or logical range failure
- **WHEN** a dynamic count is outside 0..4, or the requested prefix is not contained in logical length even if backing capacity would suffice
- **THEN** the operation fails without a partial store; a returning native reporter must not reach the payload access blocks

#### Scenario: True native full width and bounded partial width
- **WHEN** the default Win64 backend lowers a checked prefix operation
- **THEN** count 4 uses an actual packed 16-byte vector memory operation, and counts 1 through 3 use only their exact byte widths to build or read the packed register, with no speculative full-vector access

### Requirement: Explicit SIMD binary32 arithmetic with canonical NaN words

`Simd.AddFloat32Canonical`, `Simd.SubFloat32Canonical`, `Simd.MulFloat32Canonical` and `Simd.DivFloat32Canonical` MUST take concrete `float32x4` values once in source order. Each lane rounds as its separate binary32 operation in the default environment. Arithmetic NaN MUST produce `0x7fc00000` in raw storage; every other computed word MUST remain unchanged. The ordinary operations, raw copies and effect eligibility MUST remain unchanged.

#### Scenario: Raw storage after explicit arithmetic
- **WHEN** input lanes contain NaN payloads or the arithmetic produces a NaN, mixed with signed zeros, subnormals, finite results and infinities
- **THEN** a raw store writes the positive quiet NaN word in exactly the NaN result lanes and the arithmetic result word in every other lane

#### Scenario: Explicit operation boundaries and raw copy
- **WHEN** the checked program separately multiplies then adds with the canonical operations, or transports an untouched value through vector selection, loads and stores
- **THEN** the arithmetic does not fuse and the transport preserves the selected original words including any NaN payload; existing ordinary arithmetic does not acquire a canonical-NaN promise

#### Scenario: Ordered subtraction and IEEE division
- **WHEN** the checked vector operands contain signed zeros or infinities, or the quotient is subnormal
- **THEN** subtraction and division preserve operand order, IEEE signed zeros/infinities and gradual underflow; a division by zero has IEEE results per lane, not an integer-division error

#### Scenario: Checked scope and true packing
- **WHEN** the program calls any of the four names in an unproved annotation or asynchronous context, or lowers an admitted call through default Win64 AMD64
- **THEN** invalid checked scopes are refused and admitted native calls retain packed arithmetic and packed result bit selection, without allocation or boxed/scalar lane transport

### Requirement: Checked raw binary32 vector register transport

Simd.Float32x4ToRawBits and Simd.Float32x4FromRawBits MUST evaluate one concrete float32x4 or int32x4 operand respectively, once, and return the other vector type by value. Lane i preserves all 32 bits. No conversion, rounding, NaN normalization or lane permutation is allowed. The explicit calls do not extend casts or effect authority.

#### Scenario: Independent integer words become binary32 lanes
- **WHEN** an ordinary checked program passes four signed integer lane words including negative zero and a noncanonical NaN word
- **THEN** storing the resulting float32x4 through the existing raw vector window produces exactly those words in lane order

#### Scenario: Independently loaded binary32 words become integers
- **WHEN** an ordinary checked program loads four raw binary32 words and then uses Float32x4ToRawBits
- **THEN** each returned int32x4 lane holds the original word, with the usual signed lane interpretation available to integer comparisons and masks

#### Scenario: Native transport is packed and by value
- **WHEN** the default Win64 backend lowers either exact checked call
- **THEN** it reinterprets the same packed 128-bit register, without a floating operation, scalar lane transport, memory buffer, allocation or boxing

#### Scenario: Raw transport does not widen the general language
- **WHEN** source attempts the operations with an incompatible or erased type, denied Simd module, or unproved effect or async context
- **THEN** the program remains statically refused, and ordinary as casts still do not reinterpret the vector types

### Requirement: Explicit checked SIMD32 lane order

Simd.PermuteInt32 and Simd.PermuteFloat32 MUST take one exact vector by value and four literal selectors in 0..3. The vector MUST evaluate once; destination lane i copies the entire source lane named by selector i. Repeated selectors are valid. The operations MUST NOT introduce numeric conversions, memory buffers, runtime selectors, or additional effect authority.

#### Scenario: Nontrivial integer reorder and repetition
- **WHEN** a caller names source lanes in a changed order or repeats a source lane
- **THEN** the result has the stated lane order, while the original vector remains unchanged

#### Scenario: Raw binary32 lane words survive
- **WHEN** a binary32 input contains signed zero, subnormal values, infinities or NaN payloads
- **THEN** the selected output words are bit-exact in lane order, including when a NaN lane is repeated

#### Scenario: Actual default Win64 packed lowering
- **WHEN** the default Win64 backend lowers either admitted permutation
- **THEN** it uses the sole packed source and whole 32-bit immediate selection groups, not scalar extraction and rebuild or a CPU extension beyond the target baseline

#### Scenario: No dynamic or unauthorized selectors
- **WHEN** invalid or nonliteral selectors, erased sources, disabled Simd authority or unproved scopes are checked
- **THEN** the operation is refused without a runtime fallback

### Requirement: Explicit checked SIMD packed int32 words

The eight explicit SIMD word operations MUST take concrete int32x4 values in ordinary synchronous code, evaluate vector inputs once in source order, and act independently on each 32-bit word. Shift counts MUST be literals from 0 to 31. Default Win64 MUST use packed lowering without requiring extensions beyond SSE2. Existing Simd authority and effect restrictions MUST remain.

#### Scenario: Independent word logic and arbitrary bitfields
- **WHEN** BitAndInt32, BitOrInt32, BitXorInt32 or BitNotInt32 receives packed words, including high bits
- **THEN** it applies the indicated operation within each lane without changing lane order
- **WHEN** BitSelectInt32 receives a mask and two packed inputs
- **THEN** each one bit selects the corresponding bit of the first input and each zero bit selects that bit of the second; SelectInt32 retains its zero/nonzero whole-lane rule

#### Scenario: Static shifts have explicit signedness and width
- **WHEN** ShiftLeftInt32, ShiftRightLogicalInt32 or ShiftRightArithmeticInt32 receives a literal count in 0..31
- **THEN** all lanes shift by that count, respectively discarding left overflow, zero-filling right, or sign-filling right; count zero preserves the original lane

#### Scenario: No fallback for unsupported word operations
- **WHEN** a count is out of range or not a literal, an input is not concrete int32x4, Simd is denied, or an unproved scope is checked
- **THEN** the checker refuses the operation without wrapping the count, boxing values, or changing float, cast, scope or effect policy

#### Scenario: Packed native execution
- **WHEN** ordinary Win64 AOT code lowers these operations
- **THEN** it works on packed words without scalar lane extraction/reconstruction or an allocated buffer, and the shift count is not an executable source operand

### Requirement: Explicit SIMD Int32 extrema and clamp

In the existing ordinary integer-mask scope, Simd.MinInt32, Simd.MaxInt32 and Simd.ClampInt32 MUST evaluate concrete int32x4 operands once in source order and return one int32x4. Each lane uses signed ordering; clamp is min(max(value, lo), hi). Win64 MUST use packed lowering without requiring SSE4.1. Simd authority, pruning and effect restrictions MUST remain unchanged.

#### Scenario: Signed values and inverted bounds

- **WHEN** operands contain negative words, signed extrema, equal bounds or a lower bound above its upper bound
- **THEN** each lane follows the signed composition without overflow, trap, bound swapping, or dependency on other lanes, and an inverted lane returns its upper argument

#### Scenario: A small packed atlas sample has a scalar remainder

- **WHEN** a caller clips four coordinates together and handles the last one to three coordinates separately before using its checked byte copy
- **THEN** the packed coordinate results match signed scalar clipping without modifying the existing copy checks or neighboring bytes

### Requirement: Exact checked extension receiver for inferred generic classes

After ordinary extension resolution selects a candidate, the checker MUST reject the call with `E_GENERIC_CLASS_TARGET` if the implicit receiver and the first parameter have different checked types and either type contains an inferred readonly generic class instance. The check MUST NOT change candidate discovery or authorize an otherwise unsupported receiver.

#### Scenario: Implicit receiver cannot cross the existing dynamic boundary

- **WHEN** an inferred readonly generic class instance is used as the receiver of a selected extension whose first parameter is `any`
- **THEN** checking MUST reject the call with `E_GENERIC_CLASS_TARGET`, just as for passing that instance to the same parameter in an ordinary direct call

#### Scenario: Scoped class identities and ordinary scalar extensions are preserved

- **WHEN** two modules each define a readonly generic class with the same short name, both are instantiated with `int32`, and a scalar returned by a checked getter is passed to an ordinary scalar-compatible extension
- **THEN** the checked instances and their getters MUST retain distinct declaration origins, and the scalar extension MUST keep its ordinary resolution
