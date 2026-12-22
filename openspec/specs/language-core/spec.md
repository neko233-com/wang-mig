# language-core — 词法、语法、模块与程序入口

## Purpose

> 范围：`.wang` 源文件的词法结构、顶层声明、语句、表达式、`import`、`fn main` 入口。
> 不含：类型推断细节（见 [`../type-system-generics/spec.md`](../type-system-generics/spec.md)）、注解语义（见 [`../annotations-reflection/spec.md`](../annotations-reflection/spec.md)）、执行语义（见 [`../interpreter/spec.md`](../interpreter/spec.md)）。
> 实现：`crates/wang-core/src/lexer.rs`、`parser.rs`、`ast.rs`、`loader.rs`。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-file | 源文件与编码 | [implemented] |
| R2-lex-comments | 注释 | [implemented] |
| R3-lex-keywords | 29 个保留拼写；`go` 不是关键字 | [implemented] |
| R4-lex-strings | 字符串、插值、raw string | [implemented] |
| R4a-string-units | 不可变 UTF-8 与标量位置 | [Windows x64 受检入口已验](../../changes/check-string-scalar-contract/verification.md)；[公开路径文本](../../changes/require-utf8-win64-fs-paths/verification.md)返回合法 UTF-8，仍用窄 API 的入口要求无损投影，否则拒绝；不含递归删除的内部遍历。 |
| R5-lex-numbers | 数字字面量 | [implemented] |
| R6-decl-items | 顶层项 | [implemented] |
| R6a-type-names | 数值内建类型全称，不兼容短名 | [implemented] |
| R7-decl-class | class/struct 与成员 | [implemented] / 方法 [partial] |
| R8-decl-global | 全局 `let` / `var` / `hot var` | [implemented] |
| R9-decl-annot | 注解位置 | [implemented] |
| R10-stmt | 语句集合 | [implemented] |
| R11-expr | 表达式与优先级 | [implemented] |
| R12-import | 模块导入 | [implemented] |
| R13-entry | `fn main` 与退出码 | [implemented] |
| R14-diagnostics | 诊断格式 | [implemented] |
| R15-coroutine-stmt | `wang` 语句（可选 `func` 标记） | [implemented]（基础） |
| R16-val-alias | `val` 作为 `let` 的关键字别名（不可变绑定） | [implemented] |

---

## Requirements

### Requirement: R1-file — 源文件与编码 [implemented]

Wang 源文件 MUST 使用扩展名 `.wang`，内容 MUST 为 UTF-8 文本，单文件 MAY 独立运行。

- 依据：`crates/wang-core/src/manifest.rs`（`Project::discover` 单文件模式）、`source.rs`
- 约束：直接指定文件时，入口仍是该文件；继承最近的上级清单（含所在目录），仅在未发现清单的独立文件模式下用文件名 stem 作为包名；无 `main` 时报错而非静默成功。

#### Scenario: R1-file 场景
- **Given** 文件 `examples/Hello.wang` 存在且含 `fn main()`，**When** 执行 `wang run examples/Hello.wang`，**Then** 退出码 0 且 stdout 含 `hello wang, total = 10`。
- **Given** 目录 `D` 内有 `.wang` 文件但无 `wang.toml` 也无 `src/main.wang`，**When** 执行 `wang check D`，**Then** 退出码非 0，stderr 含 `is not a Wang package: missing wang.toml or src/main.wang`。

### Requirement: R2-lex-comments — 注释 [implemented]

实现 MUST 支持 `//` 行注释与 `/* ... */` 块注释，块注释未闭合 MUST 报 `unterminated block comment`。

- 依据：`crates/wang-core/src/lexer.rs`
- 约束：块注释 MUST 支持跨行；注释内容 MUST NOT 参与语法分析。

#### Scenario: R2-lex-comments 场景
- **Given** 源文件含 `/* a\nb */`，**When** 执行 `wang check`，**Then** 通过且该区间不产生语句。
- **Given** 源文件末尾有未闭合 `/*`，**When** 执行 `wang check`，**Then** 诊断含 `unterminated block comment`。

### Requirement: R3-lex-keywords — 关键字集合 [implemented]

词法分析器 MUST 区分大小写，且只保留下列 29 个拼写：

```
as async await break class continue else enum extern false fn for hot if
implements import in interface let new pub readonly return struct true val var wang while
```

- 依据：`crates/wang-core/src/lexer.rs`（`TokenKind` 映射与 `TokenKind::describe`）
- `val` 与 `let` 共用一个 token，均为不可变绑定。`async` 与 `await` 是两个独立 token；`await` 只在 async 上下文合法。
- `func` 与 `match` 仅由语法在特定位置识别；`go`、`self`、`nil`、`null` 都保持标识符。`self` 是方法内的隐式绑定。

#### Scenario: R3-lex-keywords 场景
- **WHEN** 解析顶层的 `hot var` 或 `enum`
- **THEN** 分别识别为热更全局声明或枚举声明，而非变量名。
- **WHEN** 解析 `let async = 1;` 或用任何其他保留拼写作局部变量名
- **THEN** 在该词的位置报预期变量名；相似大小写、前缀与后缀不视为同一词。
- **WHEN** 在普通函数中使用 `await` 表达式
- **THEN** 检查时拒绝并指出需要 `async fn`。

### Requirement: Nominal integer enum constants
The checker MUST register all enum declarations before resolving signatures, require at least one explicitly valued variant, and reject duplicate names and values. VM, WBC lowering/runtime and Cranelift MUST use the same signed integer representation for a resolved constant without executing its qualifier.

#### Scenario: Forward and imported access
- **WHEN** a function uses a later local enum or an exported enum through `alias.Type.Variant`
- **THEN** resolve the constant at the use site, preserve its module-qualified type through parameters and returns and display the declared integer value

#### Scenario: Closed type errors
- **WHEN** a variant is absent, a private enum is accessed across modules, an enum global has no initializer, or an integer or another enum is assigned to an enum
- **THEN** reject the program at check time; an instance cannot be used as the enum qualifier

#### Scenario: Hot scalar enum reload
- **WHEN** a preserved scalar enum no longer has the same type, member name and integer value
- **THEN** reject the swap without replacing the running module

### Requirement: R4-lex-strings — 字符串、插值、raw string [implemented]

字符串字面量 MUST 支持 `"..."` 形式，其中 `{expr}` MUST 按表达式求值并插入；`r"..."` 与 `r#"..."#` MUST 作为 raw string 处理，既不插值也不处理转义。

- 依据：`crates/wang-core/src/lexer.rs`（`StrPart`）、`ast.rs`（`StrSeg`）
- 约束：插值表达式 MUST 是完整表达式，允许嵌套调用与嵌套字符串（如 `"{scores.get("wang")}"`）；`{` 后无法构成表达式时 MUST 报词法/语法诊断而非运行期 panic。

#### Scenario: R4-lex-strings 场景
- **Given** `let name = "wang"; Io.Println("hello {name}")`，**When** 运行，**Then** 输出 `hello wang`。
- **Given** `let s = r#"{"a":1}"#;`，**When** 运行并 `Json.Parse(s)`，**Then** 解析成功且 `{` 不被当作插值。
- **Given** `let s = r"a\nb";`，**When** 输出，**Then** `\n` 保留为两个字符而非换行。

### Requirement: R4a-string-units — 不可变 UTF-8 与标量位置

Wang `string` MUST 表示不可变的合法 UTF-8。改变变量绑定、追加文本或修改可写字节缓冲，不得改写已发布的字符串。下标读写不能隐式选择字符串的索引单位。相等性和有序比较 MUST 使用原文，按无符号 UTF-8 字节的字典序，公共前缀相同则较短者在前，不在 NUL 处停止，不做大小写折叠或 Unicode 归一化。

#### Scenario: 组合附标和连接符没有隐藏的合并

- **WHEN** 读取 `"e\u{301}\0👩\u{200d}💻x"` 的长度、匹配位置或空分隔符拆分结果
- **THEN** `Len()` 为 7，`AsBytes().Len()` 为 16，`IndexOf("💻")` 为 5，`IndexOf("é")` 为 −1，拆分得到七个元素，其中 NUL 与 U+200D 各占一个标量
- **AND** `Substr(4, 1)` 只返回 U+200D；这些位置不是 UTF-16 码元或字素簇序号

#### Scenario: 显式复制与共享的边界

- **WHEN** 将字符串分别用 `AsBytes()`、`Bytes.FromString` 转换，取半开字节区间的 `Slice` 和 `View().Sub`，先从缓冲和视图取得 `AsString()` 再改写视图
- **THEN** 原缓冲可见改写，但原文、两份字符串快照、另一次转换和拷贝切片不变；`var` 允许重新绑定字符串但不允许用 `s[i]` 读取或写入

#### Scenario: 起点、长度和不完整字节窗口

- **WHEN** 对标量长度为 n 的字符串调用 `Substr(start, len)`
- **THEN** `0 <= start <= n` 且 `len >= 0` 时最多取剩余标量，起点为 n 时返回空串；负参数或起点大于 n 必须报错
- **AND** 字节切片和视图使用半开字节边界，不得倒置或越界；非法 UTF-8 调用 `AsString()` MUST 依 stdlib-bytes 报相对窗口的首个坏序列起始字节，不得借用窗外字节、返回前缀或替换字符

### Requirement: R5-lex-numbers — 数字字面量 [implemented]

MUST 支持十进制整数、带小数点的浮点、指数形式；`..` MUST 被识别为区间运算符，不得被解析为小数点。

- 依据：`crates/wang-core/src/lexer.rs`
- 约束：整数字面量 MUST 在检查期保留 `LitInt` 精度信息，再按目标类型收窄。

#### Scenario: R5-lex-numbers 场景
- **Given** `for i in 0..5 { }`，**When** 解析，**Then** 得到 `Range(0, 5)` 且循环执行 5 次。
- **Given** `let x = 1.5e3;`，**When** 运行并输出，**Then** 值为 `1500`。

### Requirement: R6-decl-items — 顶层项 [implemented]

模块 MUST 区分六类顶层项：函数（含 `async fn`、`extern` 声明）、值结构／类、枚举、接口、全局及导入。其它顶层 token MUST 报以 `expected an item` 开头的错误并给出实际 token。

- 依据：`crates/wang-core/src/parser.rs`（`parse_item`）、`ast.rs`（`Item`）
- 约束：`pub` MUST 可出现在注解之前或之后，两种顺序等价。

#### Scenario: R6-decl-items 场景
- **Given** 顶层出现 `123`，**When** 检查，**Then** 诊断以 `expected an item` 开头并给出实际 token。
- **Given** `@version(\"1\") pub fn f() {}` 与 `pub @version(\"1\") fn f() {}`，**When** 检查，**Then** 两者都通过且注解都挂在 `f` 上。

### Requirement: R6a-type-names — Go 风格类型名 [implemented]

数值内建类型 MUST 使用规范拼写：`int`、`int8`、`int16`、`int32`、`int64`、`uint`、`uint8`、`uint16`、`uint32`、`uint64`、`byte`、`rune`、`float`、`float32`、`float64`。`int` / `uint` / `float` MUST 分别映射到 64 位有符号、64 位无符号、64 位浮点；`byte` MUST 映射到 `uint8`；`rune` MUST 映射到 `int32`。

#### Scenario: R6a-type-names 场景
- **Given** `let count: int = 42;` 与 `let small: byte = 255;`，**When** 运行并输出，**Then** 分别得到 `42` 与 `255`。
- **Given** `let count: i32 = 1;`，**When** 检查，**Then** 报 `unknown type \`i32\``，并提示全称 `int32`。
- **Given** `let p: *int = &count;`，**When** 检查，**Then** 报未知类型；指针仍为 `[planned]`，见 [`../../docs/language-reference.md`](../../../docs/language-reference.md) §4.4。

**R6a-type-names 约束与验证依据**

短名 `i8` / `i16` / `i32` / `i64` / `u8` / `u16` / `u32` / `u64` / `f32` / `f64` MUST NOT 是内建类型别名。词法仍将它们视为标识符。在未绑定的类型位置，检查器 MUST 报 `unknown type` 并提示规范拼写。

- 依据：`crates/wang-core/src/types.rs`（`Type::from_name`）、`checker.rs`（`resolve_type`）
- 约束：`byte` / `rune` 别名不得产生运行时包装或额外分配；解释器、AOT、Wasm 必须同行为。
- 约束：`int` 不是“平台位宽”动态类型，当前固定为 64 位，避免 AOT/Wasm 目标差异。
- 约束：`wang format` 不重写类型名拼写；类型名保持源码原样。

### Requirement: R7-decl-class — class / struct 与成员 [implemented]，方法体内运算 [partial]

`class` 与 `struct` MUST 解析为同一 AST 节点 `StructDecl`；类体内 MUST 支持字段（`name: Type;` 或 `readonly name: Type;`）与方法（`fn name(params) -> Ret { ... }`）。字段分隔符 MUST 只接受 `;`；字段位置写 `,` MUST 报 `field separator must be \`;\`, not \`,\``。结构体字面量 `new T { f: v, ... }` 条目之间用 `,` 分隔。

#### Scenario: 小型值结构与引用类
- **WHEN** `struct Point { x: int32; y: float32; }` 以 `new Point { x: 7, y: 2.5 }` 初始化，并经局部绑定、普通函数参数和返回值传递
- **THEN** 检查器 MUST 保留名义类型，解释器与原生后端 MUST 按字段声明顺序求值并按值复制。所有字段只读，允许 `var` 整体重新赋值；原值不受影响。`class` 的对象引用语义不变。

#### Scenario: 值结构的表示与边界
- **WHEN** 使用 `struct` 而不是 `class` 声明类型
- **THEN** AST 与检查器定义 MUST 保留 `is_value`。普通值字段支持 `int32`、`uint32`、`float32`、`uint64`、内嵌 POD 值结构和这些类型的固定数组。最多十六层，含自然对齐填充不超过 16 字节，各字段恰好初始化一次。内部四个 32 位槽位，未用槽位清零，并非外部 ABI。引用字段仅限 foundation R1 的私有局部强成员例外，不得作为内联元素。拒绝循环、泛型结构、方法、接口、字段写入、全局、普通动态容器、装箱、擦除、跨任务、入口和 FFI。值结构不参与对象反射、整值比较、打印或插值。

#### Scenario: 固定数组字段不是动态数组
- **WHEN** 值结构字段用 `[T; N]` 声明，T 为 `int32`、`uint32`、`float32`、`uint64` 或 POD 值结构
- **THEN** 只能用同样长度的数组字面量构造，用范围内的整数字面量立即索引；每个结构元素必须匹配所声明的名义类型。按实际元素步幅读取完整值；整个固定数组不得作为独立值流出字段。

#### Scenario: 无符号值字段与数组元素
- **WHEN** 用整数字面量或已有类型的表达式初始化无符号字段或元素
- **THEN** MUST 仅接受范围内的非负整数字面量或位宽不超过目标的无符号表达式。先完成源位宽运算，再零扩展；负数、有符号变量与较宽整数必须显式转换。字段和固定索引读取保留原无符号位宽。

#### Scenario: 独立局部紧密记录数组
- **WHEN** 普通同步无注解自由函数在最外层唯一一次以等长构造字面量定义 `let items: [Record; N]`，且 N 为 1–8，Record 对齐为 4 字节
- **THEN** 直接有符号下标只求值一次、先检查再按值复制，行步幅等于记录逻辑大小。整个数组不是可擦除、写入、复制或逃逸的值。

#### Scenario: R7-decl-class 场景
- **Given** `class A { n: int; fn get() -> int { return self.n; } }` 与 `let a = new A { n: 7 };`，**When** 运行 `Io.Println("v={a.get()}")`，**Then** 输出 `v=7`。
- **Given** `fn dbl(x: int) -> int { return x * 2; }` 位于 class 内，**When** 调用 `e.dbl(4)`，**Then** 输出 `8`；回归测试 `class_methods_dispatch_with_field_mutation` 覆盖。
- **Given** `class P { pub x: int; }`，**When** 检查，**Then** 报 `fields are public`，不得静默忽略 `pub`。
- **Given** `class Box<T> { value: T; fn get() -> T { return self.value; } }` 与 `let b: Box<int> = new Box { value: 42 };`，**When** 解释器与 AOT 分别运行，**Then** 都输出 `42`。
- **Given** `class P { x: int, y: int; }`，**When** 检查，**Then** 字段位置的 `,` 报 `field separator must be \`;\`, not \`,\``，且只产出成员级诊断，不级联无关错误。

**R7-decl-class 约束与验证依据**

- 依据：`crates/wang-core/src/parser.rs`（`parse_struct`）、`ast.rs`（`StructDecl { fields, methods }`）、`interp.rs`（`call_method` 注入 `self`）
- 约束 1：方法 MUST NOT 声明显式 `self` 参数；写 `fn m(self, x: int)` MUST 报 `expected \`:\` after parameter name`。
- 约束 2：方法可见性按名称首字母：大写 public，小写模块私有；跨模块调用小写方法 MUST 报 `method ... is private`。显式 `pub` 可把小写方法提升为 public，作为逃生口。
- 约束 3：`self` MUST 在方法体内可用，指向接收者。
- 约束 4：方法形参 MUST 参与算术、比较与字符串拼接；`fn dbl(x: int) -> int { return x * 2; }` 调用 MUST 返回数值。
- 约束 5：类 MAY 声明类型参数（`class Box<T>`、`class Pair<T, U>`）；类型擦除语义，解释器与 AOT 都必须可运行。泛型函数语法与检查见 [`../type-system-generics/spec.md`](../type-system-generics/spec.md) R9；约束/单态化不在本次范围。
- 约束 6：字段一律 public；字段声明前写 `pub` MUST 报 `fields are public`。字段前可写 `readonly`，初始化后不可赋值（见 type-system-generics R11）。
- 约束 7：字段声明以 `;` 结束；缺分隔符或写逗号 MUST 报成员级诊断（`expected \`;\` after field` / `field separator must be \`;\`, not \`,\``），并在成员级做错误恢复，不得级联出一串无关诊断。

### Requirement: R8-decl-global — 全局变量与热更全局 [implemented]

顶层 MUST 支持 `let`（不可变）、`var`（可变）、`var` 前加 `hot`（热更保留）三种全局声明，类型标注可选。

- 依据：`crates/wang-core/src/ast.rs`（`GlobalDecl { mutable, hot }`）、`parser.rs`
- 约束：`hot` MUST 只与 `var` 组合；`hot let` MUST 报 `` `hot` globals must be declared with `var` so their state can be restored ``。
- 约束：热更语义见 [`../hot-reload-modules/spec.md`](../hot-reload-modules/spec.md)。

#### Scenario: R8-decl-global 场景
- **Given** `hot var ticks: i32 = 0;`，**When** 执行 `wang run -w` 并修改其它文件，**Then** `ticks` 值保留（详见 hot-reload 规格）。
- **Given** `hot let x = 1`，**When** 检查，**Then** 诊断含 `hot` 与 `var` 的错误文案。

### Requirement: R9-decl-annot — 注解位置 [implemented]

注解 MUST 可出现在 class/struct、字段、函数、全局声明之前，形式为 `@name` 或 `@name(args)`。

- 依据：`crates/wang-core/src/parser.rs`（`parse_annotations`）、`ast.rs`（`Annotation`）
- 约束：参数值仅限 int / float / string / bool；命名参数 `k = v` 与位置参数可混用。
- 约束：`Reflect.Get(target, anno, "value")` MUST 返回命名 `value` 参数；无命名 `value` 时 MUST 回退到第一个位置参数；数字键 `"0"` / `"1"` 仍按位置读取。
- 约束：语义（反射读取、校验）见 [`../annotations-reflection/spec.md`](../annotations-reflection/spec.md)。

#### Scenario: R9-decl-annot 场景
- **Given** `@component(order = 10) class Enemy { }`，**When** 运行 `Reflect.Get("Enemy", "component", "order")`，**Then** 返回 `"10"`。
- **Given** `@tag("a", 1, true) fn f() {}`，**When** 用 `reflect` 读取位置参数，**Then** 依次得到 `a`、`1`、`true` 的字符串形式。
- **Given** `@route("/player") class Player { }`，**When** 运行 `Reflect.Get("Player", "route", "value")`，**Then** 返回 `"/player"`。

### Requirement: R10-stmt — 语句集合 [implemented]

块内 MUST 支持：`let`、`var`、赋值与复合赋值（`= += -= *= /= %=`）、表达式语句、`if/else`、`while`、`for v in a..b`、`break`、`continue`、`return [expr]`、裸块。

- 依据：`crates/wang-core/src/ast.rs`（`Stmt`、`AssignOp`）、`parser.rs`
- 约束：`for` MUST 只支持 `变量 in 起..止` 形式（左闭右开），MUST NOT 支持 for-each。
- 约束：语句分隔符 `;` MAY 省略，但 MUST NOT 因此改变语义。
- 约束：`if`、`else if` 和 `while` 的完整条件 MUST 用圆括号包裹。仅包裹部分运算对象或调用的实参不满足要求。对其余语法正确但缺少外层括号的条件，解析器 MUST 报 `E_CONDITION_PARENS`，范围从条件首个词法单元到末个词法单元，不含关键字和块。合法分组不得改变短路、求值顺序或类型检查。

#### Scenario: R10-stmt 场景
- **Given** `for i in 1..4 { total += i; }`，**When** 运行，**Then** `total` 增加 `1+2+3`。
- **Given** `for x in xs { }`（`xs` 为 List），**When** 检查，**Then** 报语法诊断（不支持 for-each）。

#### Scenario: 整个条件必须位于一对配对的圆括号内
- **WHEN** 解析 `if (a) {} else if ((b) && c()) {}` 或 `while (a || b) {}`
- **THEN** 接受这些语句，并按普通表达式规则检查条件是否为 `bool`。
- **WHEN** 解析 `if a {}`、`else if ready() {}` 中的条件或 `while (a) && (b) {}`
- **THEN** 分别在 `a`、`ready()`、`(a) && (b)` 报 `E_CONDITION_PARENS`。

### Requirement: R11-expr — 表达式与优先级 [implemented]

表达式 MUST 支持字面量、标识符、一元 `-`/`!`、二元算术/比较/逻辑、区间、调用、字段访问、下标、数组字面量、`new Type { ... }`、`as` 转换。

- 依据：`crates/wang-core/src/ast.rs`（`ExprKind`）、`parser.rs`（优先级爬升）
- 约束：优先级从高到低 MUST 为：一元 < 乘除模 < 加减 < 比较 < 相等 < 逻辑与 < 逻辑或；`..` MUST 低于比较。
- 约束：`new` 的类名 MAY 带模块前缀（`new m.Type { }`）。
- 约束：无类型标注数组字面量 MUST 按元素统一元素类型；全整数归一 `int32`，含浮点归一 `float64`；`[1, true]` / `[1, "x"]` 这类不可调和组合 MUST 在检查期报 `array elements must all have the same type`。

#### Scenario: R11-expr 场景
- **Given** `let v = 1 + 2 * 3;`，**When** 运行，**Then** `v == 7`。
- **Given** `let p = new Point { x: 1.0, y: 2.0 };`，**When** 运行 `Io.Println(p.x)`，**Then** 输出 `1`。
- **Given** `let a = [1, 2, 3];`，**When** 运行 `a[1]`，**Then** 得到 `2`。
- **Given** `let a = [1, 2.5, 3];`，**When** 运行 `a[0] + a[1]`，**Then** 得到 `3.5`。
- **Given** `let a = [1, true];`，**When** 检查，**Then** 报数组元素类型不一致。

### Requirement: R12-import — 模块导入 [implemented]

MUST 支持 `import "相对路径.wang" as 别名;` 与 `import 包名;` 两种形式；`import` 语句 MUST 以 `;` 结束。

#### Scenario: R12-import 场景
- **Given** `helper.wang` 含 `pub fn helper() -> i32 { return 42; }` 与 `import "helper.wang" as h;`，**When** 运行 `Io.Println(h.helper())`，**Then** 输出 `42`。
- **Given** `import "helper.wang";`（无别名），**When** 调用 `helper.helper()`，**Then** 输出 `42`（别名等于文件 stem）。
- **Given** `import "helper.wang"` 后直接跟 `pub fn main() {}`，**When** 检查，**Then** 诊断含 `` expected `;` after import ``。
- **Given** 空 `wang.toml` 与 `import datetime;`，**When** 运行 `Io.Println(datetime.is_leap_year(2024))`，**Then** 输出 `true`，且不要求 `[dependencies]` 条目。

**R12-import 约束与验证依据**

- 依据：`crates/wang-core/src/loader.rs`（`ImportPath::File` / `ImportPath::Package`）、`builtin_packages.rs`、`parser.rs`
- 约束 1：文件导入路径 MUST 相对当前文件目录解析；别名缺省 MUST 为文件 stem。
- 约束 2：包导入 MUST 先查内置官方包（`builtin_packages::lookup(name)`），命中则以 `<wang-stdlib>/<name>.wang` 虚拟路径装载，**不要求** `wang.toml` 声明；未命中再查 `[dependencies]`，缺失时报 `` package `x` is not declared in wang.toml [dependencies] ``；外部依赖装载路径 MUST 是该依赖包 `package.entry`。
- 约束 3：同一文件内重复别名 MUST 报 `duplicate import alias`。
- 约束 4：缺 `;` MUST 报 `` expected `;` after import ``。

### Requirement: R13-entry — 程序入口与退出码 [implemented]

`fn main` MUST 接受零参数或一个 `[string]` 参数，返回值 MAY 为整型退出码；VM MUST 以其返回值作为进程退出码。

- 依据：`crates/wang-core/src/interp.rs`（`Vm::run`）、`crates/wang-cli/src/main.rs`（`cmd_run`）
- 约束：缺失 main MUST 报 `` no `fn main()` found in the entry module ``；参数签名非法 MUST 报 `` `main` must take zero parameters or one `[string]` parameter ``。

#### Scenario: R13-entry 场景
- **Given** 入口模块无 `main`，**When** 运行，**Then** 退出码非 0 且诊断含 `no \`fn main()\` found`。
- **Given** `fn main(args: [string]) { Io.Println(args.len()) }`，**When** 执行 `wang run x.wang -- a b`，**Then** 输出 `2`。

### Requirement: R14-diagnostics — 诊断格式 [implemented]

诊断 MUST 渲染为 `error:`/`warning:` 前缀 + 文件路径 + 行列 + 源码行 + `^` 指示，可选 `note:` 调用栈。

- 依据：`crates/wang-core/src/source.rs`（`render_diagnostics`）
- 约束：运行时错误 MUST 附带调用栈 note（`in \`Fn\` at path:line:col`）。

#### Scenario: R14-diagnostics 场景
- **Given** 运行期在 `main` 中触发 `Panic("boom")`，**When** 运行，**Then** stderr 含 `error: runtime error` 与 `in \`main\` at`。


#### Scenario: An unsupported scalar does not end lexical recovery

- **WHEN** a valid UTF-8 scalar outside a string or comment is not recognized as part of any token, in a source file or a ranged interpolation
- **THEN** emit `E_LEX_CHARACTER` for exactly that scalar's half-open source-byte span and continue with the original subsequent tokens
- **AND** end-of-input occurs only at the actual end of that lexer input; recovering later declarations or diagnostics does not make the invalid source executable
- **AND** the on-disk loader retains diagnostics and the actual read source, but does not resolve imports from a module with this error

### Requirement: R15-coroutine-stmt — `wang func` 语句 [implemented]（基础）

`wang` MUST 引入协程语句；`func` 是可选标记，`go` 不启动协程。

- 依据：`lexer.rs` 的 `TokenKind::Wang`，`parser.rs` 的 `Stmt::Spawn`。
- 约束 1：参数限可复制标量、字符串与数组；任务内通过独立 VM 执行。
- 约束 2：主程序退出前 MUST join 所有已启动协程，避免进程提前结束。
- 约束 3：wasm 目标 MUST 使用单线程 FIFO 协作队列，不得报“不可用”或静默丢弃任务。
- 约束 4：当前无取消 / 结构化生命周期 / 抢占，属 `[partial]` 边界，见 [`../coroutines/spec.md`](../coroutines/spec.md)。

#### Scenario: R15-coroutine-stmt 场景
- **Given** `fn work() { Io.Println("x"); }`，**When** 主函数使用 `wang work();` 或 `wang func work();`，**Then** 两种写法都启动任务。
- **Given** 名为 `func` 的自由函数，**When** 写 `wang func(args);`，**Then** 直接启动该函数调用，不将它当作标记。
- **Given** `go work();`，**When** 解析，**Then** 报错，`go` 仍可单独作为普通标识符。

### Requirement: R16-val-alias — `val` 作为 `let` 的关键字别名 [implemented]

`val` MUST 被词法分析为 `TokenKind::Let`，与 `let` 产生完全相同的 AST（`Stmt::Let { mutable: false }`）与检查结果；MUST NOT 引入第二套绑定语义。

#### Scenario: R16-val-alias 场景
- **Given** `fn main() { val hp = 100; Io.Println(\"{hp}\"); }`，**When** 运行，**Then** 输出 `100`。
- **Given** `val x = 1; x = 2;`，**When** `wang check`，**Then** 报错信息含 `immutable`。
- 测试：`crates/wang-core/tests/language.rs::val_is_an_immutable_binding_like_let`、`val_rejects_reassignment`。

**R16-val-alias 约束与验证依据**

- 依据：`crates/wang-core/src/lexer.rs` 关键字映射 `"val" => TokenKind::Let`；`crates/wang-core/src/parser.rs` 的 `parse_let(false)` 路径。
- 约束 1：`val` 与 `let` 一样不可重新赋值，重赋值 MUST 报 `cannot assign to immutable variable ...; use var`。
- 约束 2：可变性只存在于绑定（`var`）与参数修饰（`var`，`[planned]`）；Wang MUST NOT 引入 `&` / `&mut` 引用语法。
- 约束 3：`wang format` 只归一缩进与空行，不重写关键字；`val` / `let` 按作者写法保留，格式化不得改变语义。
- 约束 4：顶层 `val` 视为不可变全局（同 `let`）；`hot` 仍只能搭配 `var`。

### Requirement: R17-native-globals — 全局槽
Native SHALL 在入口前按 VM 顺序初始化全局槽，同一程序中全局容器只有一份，每个测试重新初始化全局状态。

#### Scenario: 跨函数状态
- **WHEN** 在不同函数中多次修改同一全局变量
- **THEN** 后续读取可观察到累计结果，下一用例不继承。

### Requirement: R18-script-entry — 独立脚本入口
仅脚本入口 SHALL 可使用顶层语句、import 和普通声明。语句原序进入隐式函数，let/var 为局部。导入模块仍用普通语法；显式 main 使用完整模块规则，不得混入自由语句。入口支持 UTF-8 BOM、首行 #!，错误指向原始行列。

#### Scenario: 脚本语句与退出
- **WHEN** 使用脚本入口且不显式声明 main
- **THEN** args 为字符串数组。脚本语句及 import 可在完整表达式后于换行、右花括号或 EOF 省略分号。同一行多条语句仍须分号隔开。显式 return 传递整数退出码，空返回为 0。没有脚本级 return 时，末尾未写分号的表达式回显一次（void 除外）。

#### Scenario: 正常模块不变
- **WHEN** 相同顶层语句交给 run、check 或作为 import 目标
- **THEN** 仍按普通模块处理，不隐式生成入口。

#### Scenario: 算术结果
- **WHEN** 脚本裸尾表达式或返回 any 的函数计算整数或浮点算式
- **THEN** 保留实际计算类型，不能用 any 作为算术运算类型。

### Requirement: R19-native-collections — 可变集合与快照
以解释器为基准，Cranelift MUST 为 Map、Set、Queue 实现 Clear，清空后可复用，别名看到同一状态。Map.Values 和 Set.Values 必须返回插入顺序的浅快照，后续容器增删不影响快照；只读视图可读取但不能写。Map.GetOr 在键缺失时返回传入的默认值，存在的零值不能误判成缺失。类型槽需保留浮点数和布尔值；环形队列跨尾部扩容不能丢失先入元素。

键或元素静态类型为 `bytes` 或 `memview` 时，Map 查找与更新、Set 成员操作及列表和数组的 Contains（含对应只读查询）MUST 比较当前窗口长度与全部原始字节，不按句柄判等。等键更新保留首次插入的键和位置，删除后重插追加到末尾。快照不深拷贝底层字节，也不因内容变化而重排或合并。

#### Scenario: 清空、只读访问及缺省
- **WHEN** 通过只读别名获取快照，原集合 Clear 后查询缺失键，再写入新元素
- **THEN** 快照仍保留旧元素，别名看到新集合，缺失键返回显式默认值。

#### Scenario: 队列跨界扩容
- **WHEN** 四个元素入队，移走两个，再加入超过原容量的元素
- **THEN** 出队顺序与入队顺序一致，Clear 后可正常再次入队。

#### Scenario: 二进制键与有序快照
- **WHEN** 依次插入 A、B，再用独立缓冲区中与 A 等长同内容的键更新 Map 或再次加入 Set，保存快照后用等键删除并重插
- **THEN** 更新不增项，Set 拒绝重复；原快照顺序为 A、B，重插后的顺序为 B、A。修改已移出的原键仍可从浅快照观察到，不改变快照的项数。

#### Scenario: 非零偏移与空窗口
- **WHEN** 两个不同偏移的窗口均为 00 FF 41，窗口外字节不同，并分别查询 00 FF、00 FF 42 及空窗口
- **THEN** 等长同内容的窗口命中；短前缀和尾字节不同的窗口不匹配该键。两个空窗口相等且与非空窗口不等。

### Requirement: R20-native-runtime-link — 运行时缺失诊断
Windows 自研链接器 MUST 在生成 EXE 之前拒绝未解析的内部 wang_ 符号，指出需重建的运行时资产。不得把它们错误导入 kernel32.dll。其他系统外部符号的分类不变。

#### Scenario: 使用旧的集合运行时
- **WHEN** 生成代码需要 wang_map_clear 而预编译运行时未定义它
- **THEN** 链接失败并提示更新资产，不能产生加载失败的可执行文件。

### Requirement: Contextual match expressions
Wang MUST recognize `match (subject) { pattern [if (guard)] => expression, ... }` as a value expression without reserving the identifier `match`. VM, WBC archives and Cranelift SHALL preserve a single subject evaluation, ordered pattern/guard tests, and evaluation of only the winning expression. All arms participate in type checking and retention analysis.

#### Scenario: Exhaustiveness and reachability
- **WHEN** matching a boolean or nominal enum without a wildcard
- **THEN** every value must have an unguarded arm; missing names are reported by E_MATCH_MISSING and a previously covered pattern by E_MATCH_UNREACHABLE

#### Scenario: Open domains and structural patterns
- **WHEN** matching integers, strings, arrays, lists or read-only lists
- **THEN** check constants against the subject type, require a catch-all for open domains, compare list lengths before indexing and match a single optional `..` against zero or more items without allocating a slice; `_` ignores one value

#### Scenario: Exact Boolean sequence heads
- **WHEN** the subject is an array, list, or read-only list with the exact Boolean element type
- **THEN** unguarded `[]`, `[true, ..]`, and `[false, ..]` SHALL cover the whole subject without a catch-all. The empty arm covers length zero and the complementary heads cover all nonempty lengths.
- A guarded arm SHALL NOT contribute to this coverage. This rule SHALL NOT infer coverage for nested patterns, suffix patterns, or other positions.

#### Scenario: Condition, fallback and result
- **WHEN** a matched pattern has a false boolean guard
- **THEN** continue with the next arm; guard-only coverage is insufficient, guard and branch effects cannot be speculated, and all results must fit one non-void type

#### Scenario: Infer an empty scalar Option from checked sibling arms
- **WHEN** a valid match has no expected type and all result arms other than direct builtin None independently agree on one exact scalar Option type
- **THEN** direct checked builtin zero-argument None arms adopt that type regardless of source order, with no change to the original runtime evaluation order
- **AND** a match consisting only of bare None keeps the bool default; conflicting concrete payloads, overridden calls, malformed calls, and invalid guards retain their ordinary checks

#### Scenario: Compatibility and tooling
- **WHEN** using a function named `match` without a following arm block
- **THEN** retain ordinary call semantics, and index references inside subject, variant patterns, guards and arm results as normal source references

### Requirement: Checked full-width integer literals

Integer source magnitudes up to uint64::MAX MUST be decoded losslessly. A positive magnitude above int64::MAX MUST require a checked uint64 context. Bare untyped integers retain signed defaults. Unary minus of exactly 9223372036854775808 MUST express int64::MIN. Both execution paths MUST use the checked integer bits.

#### Scenario: Checked uint64

- **WHEN** a high decimal, hexadecimal or binary magnitude has a checked uint64 context
- **THEN** VM and Cranelift use the same value without signed overflow or floating conversion.

#### Scenario: Signed minimum

- **WHEN** the source uses `-9223372036854775808`
- **THEN** it denotes int64::MIN and participates in ordinary checked signed arithmetic.

#### Scenario: Invalid integer magnitude

- **WHEN** an integer exceeds uint64::MAX, or a high positive magnitude lacks uint64 context
- **THEN** checking reports an integer range diagnostic at the source instead of inferring uint64 or truncating the value.

### Requirement: String Trim uses Unicode White_Space across backends

VM and native String.Trim MUST remove only the leading and trailing Unicode 17.0 White_Space scalars, independent of locale. It MUST preserve all interior bytes and other boundary scalars, including NUL, zero-width space and U+FEFF. An empty or all-White_Space string MUST yield an empty string.

#### Scenario: Trim Unicode boundaries without rewriting the payload

- **WHEN** a string starts and ends with Unicode White_Space and contains combining scalars or embedded NUL
- **THEN** VM and Cranelift trim the same boundaries and preserve the exact UTF-8 payload

### Requirement: Strict signed decimal text conversions

String.ToInt/ParseI32 and String.ToI64/ParseI64 MUST evaluate their text
once, trim only boundary Unicode White_Space, parse an optional ASCII
sign and a complete nonempty ASCII decimal digit sequence, and check the
signed width. Invalid input MUST fail instead of returning a prefix,
zero or a wrapped value. The exact signed minimum MUST be accepted.

#### Scenario: Matching results on sign, width and Unicode boundaries
- **WHEN** a representable signed decimal is surrounded by Unicode White_Space
- **THEN** the method and builtin at the same width yield the same signed value in VM and native.

#### Scenario: Invalid suffix, hidden byte and overflow
- **WHEN** the input has no digits, an invalid suffix, an embedded NUL, or an out-of-range magnitude
- **THEN** ordinary execution fails with a width-specific parse diagnostic. Float parsing and checked task-failure admission are unchanged.

### Requirement: Keep packed local mutation narrow

Only direct simple assignment of a same-nominal whole record to an indexed `var` packed local SHALL be accepted. The checker SHALL NOT accept writes through `let`, compound row assignment, field-of-row writes, passing or erasing the whole place, counted capacities beyond eight, or annotation/async/scoped failure promises not supported by the checked packed layout.

#### Scenario: Refuse aggregate escape or indirect mutation

- **WHEN** a program writes a field of `rows[signedIndex]`, tries to replace a row of `let rows`, or uses the complete `var rows` as an argument
- **THEN** the checker reports a source diagnostic before source, archive or native execution.

### Requirement: Math.Round binary64 edge semantics

`Math.Round` MUST round the original binary64 value to the nearest integer-valued float, with halfway cases away from zero. It MUST preserve signed zero, produce negative zero for negative inputs rounded to zero, and pass through integral and nonfinite values. NaN payload preservation is not promised.

#### Scenario: Adjacent values around a half-integer
- **WHEN** the input is exactly 0.5 or its immediately smaller binary64 neighbor, with either sign
- **THEN** exact ties round away from zero and adjacent values toward zero produce the corresponding signed zero.

#### Scenario: Already integral and nonfinite inputs
- **WHEN** the input is already integral above the last fractional binary64 binade, signed zero, infinity or NaN
- **THEN** its value remains unchanged, with the existing canonical NaN bit observation.

### Requirement: Numeric binary64 extrema on VM and standalone Win64

VM and standalone Win64 `Math.Min` and `Math.Max` on float64 MUST return the numeric operand for one NaN in either position. Two NaNs MUST give NaN with canonical `Math.Float64ToBits` observation, not a guaranteed sign or payload. Mixed zeros give -0 for Min and +0 for Max. All other numeric pairs retain their extrema. Ordered comparisons and SIMD are unchanged.

#### Scenario: Missing samples do not erase numeric bounds
- **WHEN** an ordered fold includes a NaN before and after the samples 12 and -3
- **THEN** the resulting bounds are -3 and 12; an all-NaN pair observes `0x7ff8000000000000` through `Math.Float64ToBits` for both functions

#### Scenario: Signed zero tie and adjacent samples
- **WHEN** either order of positive and negative zero is passed to both functions
- **THEN** their minimum bits are `0x8000000000000000` and maximum bits are `0`; replacing negative zero with the smallest negative subnormal selects that subnormal as minimum

#### Scenario: Infinities, equal inputs and exact operands
- **WHEN** operands include infinities, equal finite values, same-sign zeros or the boundary between normal and subnormal numbers
- **THEN** both operations select the expected numeric operand without rounding or changing its sign

### Requirement: Exact scalar match in checked byte-window readers

A checked read-window reader SHALL admit a Boolean or concrete integer match with exact scalar pattern and result types, Boolean guards and a final unguarded wildcard. Its proof SHALL check the complete subject, patterns and all guards and results, including branches that cannot execute. Existing restrictions on the owner, receiver and read-only operations SHALL remain unchanged.

#### Scenario: Decode a borrowed byte tag

- **WHEN** a checked reader evaluates a guarded match of the first byte of a nonzero-offset window
- **THEN** source, WBC archive and native execution choose the same arm and same window-relative byte without copying the backing payload.

#### Scenario: Unselected arms still have no additional effects

- **WHEN** a guard or result reads global state, delegates the view or otherwise uses an operation outside the existing reader proof, even on a constant-false branch
- **THEN** checking rejects the reader without executing any arm.

### Requirement: Private named int32 payload enums

A same-module value enum with explicit parenthesized unit and int32 cases SHALL retain its nominal declaration identity in constructors, matching, and ordinary private synchronous locals, calls and returns. Checked match SHALL test a declared case before binding its payload; only unguarded cases add exhaustiveness coverage. Other enum declarations, Option and Result SHALL keep their own identity.

#### Scenario: Private motion transition

- **WHEN** ordinary local values transition through an idle case and a moving case with an int32 payload
- **THEN** source, WBC archive and default Windows PE preserve zero versus the unit case, int32 sign, lazy guard order and selected result.

#### Scenario: Scope and nominal type refusal

- **WHEN** code uses an identically shaped other enum, erases or stores a payload enum in a container, exposes it to a task or host, or omits a declared case without a wildcard
- **THEN** checking refuses the unsupported use; a guarded case does not establish coverage.

### Requirement: Direct source-file imports of named payload enums

A source-visible named payload enum SHALL be usable through a checked relative source-file import in the project. Qualified type names, case constructors and case patterns SHALL identify the loaded declaration, not the alias or declaration shape. The VM and native backend SHALL consume the same checked case. Calls carrying named enum values SHALL obey the source-only checked call restriction below; no host or native export ABI is introduced.

#### Scenario: State shared by independent source modules

- **WHEN** gameplay modules import the same source enum under distinct aliases and construct or match its cases locally
- **THEN** the aliases have one declaration identity, selected payloads bind after the tag check, and source, WBC archive and default Windows PE agree on output and guard order.

#### Scenario: Provenance and privacy remain closed

- **WHEN** a named case is requested through a private declaration, a package or otherwise unproven edge, an ambiguous WBC archive module graph, or a different declaration with the same cases
- **THEN** no named case may be checked by that use. Ordinary integral enum semantics remain unchanged; legacy source archive alias resolution has been removed.

#### Scenario: Native product exclusions

- **WHEN** a retained constructor or payload pattern belongs to a source module excluded from the native product
- **THEN** lowering reports the excluded owner instead of embedding the case descriptor; merely referencing the imported type does not itself retain unrelated functions.

### Requirement: Source-only direct calls carrying named payload enums

An unannotated synchronous source-public free function SHALL admit one supported named payload enum family in its checked signature, with other slots Boolean or numeric. A cross-file call SHALL prove a direct local quoted import of the function and visibility of the exact enum on both sides. The checked call SHALL pass by value without providing host, FFI, native export, task, callable-value or erased access.

#### Scenario: Third-module motion transitions

- **WHEN** a caller and its imported transition function each directly import the same state declaration, and the caller passes and receives it through a resolved Wang source call
- **THEN** source, WBC archive and default Windows PE evaluate explicit operands once in order and preserve the original value, the selected transition and its signed payload. A return-only factory uses the same rule.

#### Scenario: No implicit enum re-export

- **WHEN** the caller lacks a proven direct import of the owner, uses a package/unproven alias, or passes or expects a different same-shaped enum
- **THEN** checking refuses the call or mismatched operand, with no executable or archive produced by the rejected build.

#### Scenario: Source-public is not host-public

- **WHEN** an existing C embedding call attempts to invoke a published Wang source signature carrying a named enum
- **THEN** it returns the existing unsupported-value status before invoking the body or touching the output. Native linkage remains local to the compiled product; an uncalled declaration is not a retention root.

### Requirement: Exact Boolean and uint32 case payloads

A named value enum SHALL accept explicit unit cases and exact bool, int32, or uint32 payload cases in its existing private carrier. It SHALL check constructor arity and types, numeric literal range, and the nominal case before binding a typed payload. This SHALL not widen storage, erasure, package, task, host, FFI or archive contracts.

#### Scenario: Unobserved and false sensor samples differ

- **WHEN** a named enum carries a unit pending state and a sampled bool, including false
- **THEN** source, WBC archive and default Windows PE distinguish their tags and bind a Boolean only after the matched case test; a guarded match keeps its normal lazy order and requires unguarded exhaustiveness.

#### Scenario: All contact-layer bits survive a call

- **WHEN** a source-public checked call transfers and returns a named state carrying a uint32 contact-layer mask
- **THEN** zero, bit 31 and the max uint32 value retain their original type and value, while an existing int32 case still preserves its signed minimum.

#### Scenario: Wrong widths and carriers are refused

- **WHEN** source supplies a Boolean case with an integer, a uint32 case with a typed value of another width or a negative or out-of-range literal, or declares an unsupported payload type
- **THEN** the checker rejects the source before either backend can evaluate a case.

### Requirement: Resolved sequence callbacks during global initialization

A reachable built-in sequence query with a direct checked synchronous Wang callback MUST include the callback in the existing required-global read analysis. The check MUST use the receiver type and the callback's resolved identity, not the text of a function name.

#### Scenario: A query can observe a later required value

- **WHEN** an array, List or ReadOnlyList query invokes a named predicate or transform that may reach an unready required global
- **THEN** Where, Map, Any, All, Count and First report E_GLOBAL_INIT_ORDER at the initiating query or enclosing initializer call, with the read and declaration locations

#### Scenario: Holding a callback is not a call

- **WHEN** a function is only referenced, a callback is not supplied, the query is statically skipped or the same name resolves to a different function
- **THEN** the checker does not add an invocation of the uncalled function
- **AND** queries after initialization keep their existing evaluation order

### Requirement: Empty global byte-buffer defaults

Before evaluating explicit initializers, native execution MUST provide each retained byte-buffer global a valid empty buffer just as the VM does. A later explicit initializer MUST replace the slot without invalidating an earlier retained reference or view of the default.

#### Scenario: Reading an empty buffer before and after another initializer

- **WHEN** an earlier initializer takes a view of a later byte-buffer slot and the later slot is then assigned a one-byte payload
- **THEN** the view retains length zero, the initialized slot exposes its one byte and a separate buffer without an initializer remains empty
- **AND** an optional lookup distinguishes a stored zero from the absence of an element

#### Scenario: A byte view is not a byte buffer

- **WHEN** a query attempts to read a required memview before its initializer completes
- **THEN** the empty byte-buffer default does not provide an implicit view or change the required-global diagnostic

### Requirement: Proven interface receivers during global initialization

A synchronous interface call on an immutable global with a checked class identity MUST contribute only the selected implementation to the required-global read check. This MUST NOT change runtime dispatch.

#### Scenario: Direct or aliased receiver reaches a later required value

- **WHEN** the receiver comes from a checked class constructor or a chain of earlier immutable globals and the selected implementation may read an uninitialized required global
- **THEN** the checker reports E_GLOBAL_INIT_ORDER at the initiating call with the reader and required declaration
- **AND** the existing receiver and argument checks still precede the implementation body

#### Scenario: Another implementation or a different binding has the same selector

- **WHEN** only a different implementation, an uncalled method or a skipped call would observe an unready global
- **THEN** this rule adds no such edge
- **AND** a name, a static interface alone or a mutable binding never proves a concrete receiver

### Requirement: Immutable local query targets in global initialization

The checker MUST follow an invoked synchronous query callback through immutable local aliases of a resolved named function. An alias alone MUST NOT add a call.

#### Scenario: Reachable query reads an unready required global

- **WHEN** a global initializer reaches a sequence query with one or more proven local aliases of a named callback that can read a required global before its initialization completes
- **THEN** the checker reports E_GLOBAL_INIT_ORDER at the initiating call with notes for the actual reader and the required declaration

#### Scenario: Scope and reachability limit the invocation

- **WHEN** an alias is shadowed, its scope ends, or the query is skipped or uses a known empty immediate receiver
- **THEN** the checker does not attribute a call to the hidden, expired or uninvoked function
- **AND** a mutable or unknown binding cannot prove a target from its name or its earlier value

### Requirement: Direct helper interface arguments during global initialization

The checker MUST preserve a proven immutable global receiver for one direct synchronous helper call. Distinct parameter positions or concrete classes MUST NOT share incompatible readiness facts.

#### Scenario: Separate calls reach different methods through the same helper

- **WHEN** an ordinary direct helper takes an interface argument from a proven immutable class or interface global and calls a method on that unshadowed parameter
- **THEN** the checker follows only the checked implementation of the selected method for this argument position
- **AND** a reachable read of an unready required global reports E_GLOBAL_INIT_ORDER at the initiating call with the actual reader and required declaration

#### Scenario: An ordinary extension uses the direct call's checked operands

- **WHEN** an unannotated ordinary synchronous Wang extension resolves to a checked source function and the actual operand proves the matching interface formal
- **THEN** the checker uses the same proof as a direct call, with the extension receiver in formal zero followed by the explicit arguments in source order
- **AND** a premature read in those operands precedes a read through the selected implementation
- **AND** this extension rule adds no proof for annotated targets or otherwise unsupported inputs

#### Scenario: A binding or invocation does not prove the implementation

- **WHEN** the argument is mutable, hot, forwarded from another parameter or otherwise unproven, or a local hides the parameter
- **THEN** this rule infers no implementation from an earlier value, the interface name or another invocation
- **AND** existing argument checks, lexical reachability and runtime dispatch remain unchanged

### Requirement: Adjacent mutable interface dispatch during cold initialization

The checker MUST use a proven adjacent global store for the first direct helper reached after a passive cold prefix. It MUST NOT reuse that mutable receiver identity for another expression or invocation.

#### Scenario: The stored class selects a premature reader

- **WHEN** the first non-passive initializer directly invokes an ordinary zero-argument synchronous helper whose entire checked body assigns a fresh literal-field class to a non-hot mutable interface global and returns a method call on that exact slot with only literal arguments
- **THEN** after checking the receiver read, the checker follows that class’s explicitly implemented selector for this root alone
- **AND** a premature required-global read reports E_GLOBAL_INIT_ORDER at the initiating call with the actual reader and declaration, not another implementation

#### Scenario: Adjacency or cold isolation is not established

- **WHEN** an earlier initializer can invoke code, a hot slot intervenes, the receiver and store have different checked identities, or the call is skipped or not in the exact straight-line shape
- **THEN** this rule supplies no implementation and preserves the existing readiness checks

### Requirement: Cold initialization of dynamic globals

A global whose own checked type is `any` MUST have an explicit initializer. It MUST NOT be treated as ready until its initializer finishes. The ordinary cold readiness and reachability rules apply; the contents of a dynamic value do not create a new static call edge.

#### Scenario: No implicit dynamic value
- **WHEN** a top-level `let`, `val`, `var` or `hot var` of type `any` omits its initial value
- **THEN** the checker reports `E_GLOBAL_INIT_REQUIRED` at the declaration, even if it is unused or written later

#### Scenario: Reading the same slot or a later dynamic slot
- **WHEN** an initializer reads such a slot directly or through a resolved synchronous call before it is ready
- **THEN** the checker reports `E_GLOBAL_INIT_ORDER` at the triggering read or call and identifies the declaration and, for an indirect read, the actual reader

#### Scenario: An explicit zero is a value
- **WHEN** a later initializer uses an earlier dynamic slot holding zero, or reads a valid empty collection of dynamic elements
- **THEN** the checker accepts those dependencies and does not treat a skipped branch or a shadowing local as a read of a later global

### Requirement: Readiness of global function values

The cold initialization checker MUST require a global whose own checked type is a function to finish initialization before a reachable read of that slot. Reading a function value does not itself imply a call.

#### Scenario: A helper copies an unready function
- **WHEN** a global initializer reaches a resolved synchronous helper that reads a later function global, even through another synchronous helper
- **THEN** the checker reports `E_GLOBAL_INIT_ORDER` at the initiating call, with the actual reader and declaration locations

#### Scenario: An empty sequence still needs its query argument
- **WHEN** a reachable query takes a not-yet-ready global function value as its argument
- **THEN** the same readiness rule applies even if the receiver is known empty and the callback will not run

#### Scenario: Already initialized and non-reading paths
- **WHEN** the read follows initialization, or a skipped operand or a local binding avoids the global read
- **THEN** this rule does not reject the dependency or infer the target of a dynamic call
- **AND** a direct read whose type has not yet been inferred still follows the existing `E_GLOBAL_INFERENCE` rule

### Requirement: Local interface dispatch during cold initialization

A reachable synchronous interface call on a lexical local tracked from a fully checked class construction or fixed nominal source MUST contribute the checked implementations possible at that call to cold global read analysis. A tracked local with an open candidate set MUST use the full checked implementation set for the resolved interface selector. This rule does not award a proof to unrelated dynamic or external calls.

#### Scenario: Collect only the reaching assignments
- **WHEN** a cold initializer reaches a helper that selects a local receiver on branches or through a loop
- **THEN** the checker joins reachable definitions by lexical binding, preserving a possible zero iteration, without carrying returned or shadowed locals past their scope
- **AND** any candidate reading a required global too early is reported as `E_GLOBAL_INIT_ORDER` at the initiating call with the reader and declaration notes

#### Scenario: A tracked input cannot be resolved
- **WHEN** another possible assignment provides a receiver of unknown nominal identity
- **THEN** the checker does not use the previous assignment as a proof or discard the call edge; it conservatively checks all implemented methods of that exact interface selector

#### Scenario: All possible readers have initialized dependencies
- **WHEN** the tracked implementations only read already initialized globals on reachable edges
- **THEN** initialization remains valid and runtime dispatch still chooses the actual object's method

#### Scenario: Choose an interface local with a Boolean value match
- **WHEN** a cold helper's interface local receives a checked exhaustive Boolean match with two unguarded arms, and each reachable arm is a complete checked class literal with scalar literal fields
- **THEN** only exact implemented classes from the reachable arms contribute method read edges; a proven Boolean value can exclude only the arm it cannot take
- **AND** the existing subject and operand reads still precede dispatch, and a guarded shape or any unproved reachable arm adds no new receiver fact

### Requirement: Source-owned global callbacks in cold sequence queries

A reachable checked sequence query MUST include the exact synchronous source target of a proved immutable non-hot function global, or an earlier same-type immutable alias, once that slot is initialized. The checker MUST distinguish a proved invocation, no invocation and an unproven invocation. This step does not forbid unrelated opaque calls or extend native callback support.

#### Scenario: A ready callback reads another global
- **WHEN** cold initialization runs a query with a ready source-owned callback that can read another required global before it is ready
- **THEN** report `E_GLOBAL_INIT_ORDER` at the initiating read or call with the actual reader and declaration notes

#### Scenario: A callback is used as a value or the query will not call it
- **WHEN** a callback is copied, or a query has no callback or an immediately constructed empty receiver
- **THEN** check the operands that execute, including readiness of a callback value read, without invoking its body in the readiness analysis

#### Scenario: No source identity proof
- **WHEN** the callback source is mutable, hot, external, erased or otherwise unproven
- **THEN** this rule adds no inferred target and does not change the acceptance policy for that unproven invocation

### Requirement: Checked synchronous cold-prefix facts

Cold initialization analysis MAY add evidence from a bounded checked prefix that keeps the actual nominal receiver and proved Boolean together. It MUST respect the loaded declaration order and normal operand, assignment and return edges. An unproved continuation MUST NOT publish state or authorize another call edge. This proof does not replace existing diagnostics or impose a general policy on opaque calls.

#### Scenario: A certified receiver reads through an applicable guard
- **WHEN** a normal checked store selects an interface implementation and a proved Boolean in that same cold state determines the edge
- **THEN** the checker follows that implementation and branch, reporting `E_GLOBAL_INIT_ORDER` at the initiating call if the taken edge reads an unready required global

#### Scenario: Unknown inputs, aliases and effects
- **WHEN** a continuation cannot be proved, an earlier effect may change state, or a source belongs to a different qualified slot
- **THEN** the checker does not transfer its facts across that boundary or change the existing rules for unproved calls

#### Scenario: A small range completes before a later cold read
- **WHEN** the cold-prefix analysis reaches a checked exclusive `int32` or `int64` range with direct literal bounds representable at that width
- **THEN** the proof MAY follow the range; it MUST prove the operands in order, preserve the induction and body scopes and real early returns, and spend at most eight range iterations across the root
- **AND** the proof checks the complete bound against its remaining budget before entering; a possible early break is not an exception
- **AND** a reached break or continue MUST match the current checked loop identity and leave the iteration scopes before exiting or taking exactly one step, respectively
- **AND** its normal state participates in the existing cold-prefix proof, with an empty range contributing no body effects and a return exiting its function
- **AND** unsupported bounds, effects, transfers and budget exhaustion form unproved edges; the checker MUST NOT publish provisional root writes for an unproved path

### Requirement: Fresh literal interface arguments during cold initialization

For a proven direct synchronous call reached during cold initialization, the checker MUST track an immediate complete class literal with checked scalar literal fields when it is coerced to an interface explicitly implemented by that class. The identity belongs only to that operand and invocation. Normal argument reads precede method readiness checks.

#### Scenario: The selected implementation reads a later required global

- **WHEN** a direct initializer helper invokes an interface method on the proven formal before a required global used by that implementation has initialized
- **THEN** the checker reports `E_GLOBAL_INIT_ORDER` at the initiating call, with the actual reader and declaration locations.

#### Scenario: The argument does not observe the later global

- **WHEN** arguments and the actual reachable implementation only read ready values, or a branch or lexical shadow prevents the method read
- **THEN** the checker does not infer another implementation or change normal runtime dispatch.

#### Scenario: No immediate literal-construction proof

- **WHEN** an operand is opaque, forwarded, not an immediate checked constructor, or has a generic, annotated or resource-bearing construction
- **THEN** this rule adds no receiver evidence and retains previous checks.

### Requirement: Passing tracked local interfaces during cold initialization

At a reachable checked statement-expression call to an ordinary synchronous Wang function with one interface parameter, cold global read analysis MUST follow each class from a proved closed set for the exact local argument. It MUST preserve normal operand and initialization order. This rule adds no proof for open candidates, inherited formals, or unproved call sites.

#### Scenario: Follow the possible implementations through one helper
- **WHEN** the direct call has one bare checked local argument with the exact formal interface type, a dominating ordinary declaration and a nonempty closed set of implementing classes
- **THEN** the checker examines one invocation context for each class while preserving the existing callee's lexical binding and read rules
- **AND** a possible early read of a required global reports `E_GLOBAL_INIT_ORDER` at the initiating call, retaining the reader and declaration notes

#### Scenario: Keep only definitions that reach this call
- **WHEN** an assignment is in a proven empty loop, occurs on a returning path that cannot reach the call, or belongs to a different same-name declaration
- **THEN** the assignment does not affect the argument at this call
- **AND** the newly declared name does not hide the outer declaration inside the new binding's initializer

#### Scenario: Do not widen unrelated call shapes
- **WHEN** the argument's declaration or exact interface implementations are not proved, the only known identity is an inherited formal, or the operation needs a special, generic, external, asynchronous or multi-argument call
- **THEN** this rule adds no invocation proof and leaves existing checking in place

### Requirement: A checked binary32 score has a recoverable Result

For ordinary checked synchronous Wang, `Result<float32, int32>` SHALL reuse the existing packed scalar Result carrier. Matching and `Result.Try` SHALL preserve the selected payload, exact error type, and ordinary return cleanup. Equality SHALL compare tags first and use IEEE equality on `Ok` or int32 equality on `Err`. Other float Result layouts and existing ownership and ABI exclusions stay unchanged.

#### Scenario: Compare only the active score variant

- **WHEN** ordinary locals hold `Ok(+0)`, `Ok(-0)`, `Ok(NaN)`, and `Err(0)`
- **THEN** the zeros compare equal without changing either value's bits, NaN does not compare equal to itself, and `Ok(0)` differs from `Err(0)`

#### Scenario: The numeric and bit interfaces use the same score

- **WHEN** `soa_float.dot` and `soa_float.dot_bits` receive two ordinary float32 row windows
- **THEN** both retain the same left-fold reduction, bounds error precedence and read-only input. The first returns the numeric score; the second applies the existing float32-to-bits conversion only on success.
