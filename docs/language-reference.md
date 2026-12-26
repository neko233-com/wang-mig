# Wang 语言参考手册

> **语言版本：1.0.5**，与 [workspace 版本](../Cargo.toml)一致，可用 `wang version` 核对；发布变化见 [CHANGELOG.md](../CHANGELOG.md) 与 `wang changelog`。业务包版本、注解元数据与宿主 ABI 独立编号。版本号不等于所有后端均已验收；见[稳定性计划](../PLAN.md)和[缺口清单](roadmap.md)。
>
> 状态口径：`[implemented]` 表示解析、检查、解释执行链路已通并有源码/实机依据；`[partial]` 表示链路部分打通、存在已知缺陷；`[planned]` 表示仅为规划，当前不能编译运行。
> 状态时间锚点：**截至 2026-12-06 21:25 构建实测**。源码正在并行推进，每条状态后附可复跑的探测命令；不要把当前状态读成永久结论，也不写"稳定 / 生产可用"。
> 源码依据：`crates/wang-core/src/lexer.rs`、`parser.rs`、`ast.rs`、`types.rs`、`checker.rs`、`interp.rs`。
> 配套文档：[`./packages.md`](./packages.md)（包与依赖）、[`./stdlib.md`](./stdlib.md)（标准库）、[`./style-guide.md`](./style-guide.md)（风格指南）、[`./hot-reload.md`](./hot-reload.md)（热重载）。规格见 [`../openspec/specs/language-core/spec.md`](../openspec/specs/language-core/spec.md)。

## 脚本入口 [implemented]

`wang script` 允许在入口文件直接写语句。完整语句可在换行、右花括号或文件末尾省略分号。未写脚本级 return 时，末尾未以分号结束的表达式回显非 void 结果；有 return 时按整数退出码处理。隐式入口提供 `args: [string]`，逐行模式还提供 `line: string`、`lineNo: int`。普通模块不变。返回 any 时保留表达式的实际计算类型，避免整数、浮点算式被当作无类型运算。示例和边界见 [Wang Script](script.md)。

## 1. 文件与包

一个 Wang 程序由一个入口文件和若干被导入的模块组成。

- **直接指定文件**：`wang run` / `wang check` 以指定的 `.wang` 文件为入口，从文件所在目录向上查找最近的 `wang.toml`，继承它的包名、依赖、模块授权和同目录的锁文件。从子目录只写文件名也遵守同一规则。最近的清单损坏时直接报错；只有一路都没有清单，才用文件所在目录作合成包根、文件名去掉扩展名作包名。
- **包模式**：目录下存在 `wang.toml`；或没有 `wang.toml` 但存在 `src/main.wang` / `main.wang`，此时按匿名包处理。
- 指定带清单的包目录时，入口由 `wang.toml` 的 `package.entry` 指定，默认 `src/main.wang`。包的字段与依赖规则见 [`./packages.md`](./packages.md)。

最小可运行程序：

```wang
fn main() {
    Io.Println("hello wang");
}
```

## 2. 词法

### 2.1 注释

- 行注释：`//` 到行尾。
- 块注释：`/* ... */`，支持嵌套；未闭合报 `unterminated block comment`。

```wang
// 这是一行注释
/* 块注释
   可以跨多行 */
```

### 2.2 标识符

标识符以 `_` 或字母开头，后接 `_` 或字母数字。导入别名同样必须是合法标识符（`loader.rs` 的 `is_valid_identifier`）。

### 2.3 数字

- 源码可包含一个开头的 UTF-8 BOM；格式化保留它，绝对字节区间仍指原文件，第一行列号不计编码标记。源码区间按 UTF-8 字节计，过深语法、不完整的 Unicode 转义及非有限的浮点字面量在前端拒绝。见[输入边界](input-robustness.md)。
- 十进制整数字面量；支持 `0x` 十六进制、`0b` 二进制；数字中间可用 `_` 分隔（词法阶段剔除）。
- 浮点：带小数点（`.5`、`3.14`）或指数（`1e3`、`2.5E-2`）。
- `..` 是区间运算符；单个 `.` 后必须跟数字才被当作小数起点，避免与区间冲突。

```wang
let a = 42;
let b = 0xFF;
let c = 0b1010;
let d = 3.14;
let e = 1e-3;
```

### 2.4 字符串与插值

对非空的 `old`，`s.Replace(old, replacement)` 从左至右替换所有不重叠的匹配，返回新字符串，不修改 `s`。替换结果不会被再次扫描。允许空替换串，原生结果不受 4096 字节临时缓冲区限制。空搜索串的跨后端一致性未保证。

普通字符串 `"..."`：

- 支持转义：`\n` `\t` `\r` `\0` `\\` `\"` `\{` `\}`，以及 Unicode 转义 `\u{...}`。
- 普通字符串与字节字面量的非法转义只标出从反斜杠开始、实际读到的转义部分。缺少花括号时不吞下后续字符；插值内嵌套字面量仍按原文件定位。
- 插值：`{expr}`，花括号内是完整表达式（可调用函数、访问字段、索引）。
- 插值表达式内可嵌套字符串字面量。
- 插值、`ToString` 及直接打印对于 bytes 和 memview 使用小写十六进制的[缓冲区快照](checked-buffer-text.md)，不会显示内存地址。
- `Bytes.WithReadWindow(owner, start, end, reader)` 可读取独立分配且尚未暴露的局部字节缓冲区，不复制范围内的字节。读取函数仅同步获得只读窗口并返回 `int32`，不能保存或返回窗口。读取器可用带无守卫 `_` 兜底的受检整型或布尔 `match`；检查涵盖所有分支。范围与证明边界见[受检只读字节窗口](scoped-read-window.md)。

```wang
let name = "wang";
let scores: Map<string, int> = Map.New();
scores.set("wang", 100);
Io.Println("hello {name}, score={scores.get("wang")}");
```

### 2.5 Raw string

Raw string 前缀 `r"..."` 或 `r#"..."#`：**不插值、不处理转义**，适合内嵌 JSON / YAML / shader 片段。`#` 数量决定闭合引号形式。

```wang
let json = r#"{"name": "wang", "tags": ["dev", "game"]}"#;
let shader = r"vec3 p = position;";
```

### 2.6 运算符与标点

除关键字外的词法符号：

```
+  -  *  /  %  ==  !=  <  <=  >  >=  &&  ||  !
=  +=  -=  *=  /=  %=  ->  .  ,  :  ;  (  )  [  ]  {  }  ..  as
```

- 逻辑与/或只有 `&&` / `||`；单独的 `&` / `|` 会报错并提示改用 `&&` / `||`。
- 语句分隔：**表达式语句、`let` / `var` / `return` / `import` 语句必须以 `;` 结尾**。缺分号报错（实机）：`expected \`;\` after expression; found \`}\``；`import` 缺分号报 `expected \`;\` after import; found \`fn\``。
- 探测命令：`target\debug\wang.exe run examples\Hello.wang`（带分号可运行）；把函数体内 `Io.Println(...)` 后的 `;` 删掉复跑即见上述缺分号报错。

## 3. 关键字表

下表为 `lexer.rs` 的全部 **29** 个区分大小写的保留拼写。`val` 与 `let` 共用一个 token。

| 关键字 | 语义 | 状态 |
|---|---|---|
| `fn` | 声明函数 / 方法 | `[implemented]` |
| `enum` | 显式整数枚举，见 §4.7 | `[partial]` 双后端待集中验收 |
| `async` | 标记异步函数（顶层函数与类内方法均可） | `[implemented]`，见 §13 |
| `await` | 异步求值表达式前缀，仅在 async 上下文合法 | `[implemented]`，见 §13 |
| `struct` | 声明按值复制、字段只读的小型数值结构，见 §5.3 | `[partial]` |
| `class` | 声明引用类型，可定义字段与方法 | `[implemented]` |
| `interface` | 声明接口，见 §5.3.1 | `[implemented]` |
| `implements` | 声明类实现接口，见 §5.3.1 | `[implemented]` |
| `extern` | 声明外部函数（无函数体，以 `;` 结束） | `[implemented]` |
| `pub` | 标记顶层项跨模块可见 | `[implemented]` |
| `let` | 声明不可变绑定 | `[implemented]` |
| `val` | `let` 的同义关键字（Kotlin 风格），不可变绑定 | `[implemented]` |
| `var` | 声明可变绑定 | `[implemented]` |
| `hot` | 标记热更全局（只能搭配 `var`） | `[implemented]`，见 [`./hot-reload.md`](./hot-reload.md) |
| `if` | 条件分支 | `[implemented]` |
| `else` | 条件分支否则 | `[implemented]` |
| `while` | 条件循环 | `[implemented]` |
| `for` | 区间循环，搭配 `in` | `[implemented]` |
| `in` | `for` 区间分隔符 | `[implemented]` |
| `break` | 跳出循环 | `[implemented]` |
| `continue` | 进入下一轮循环 | `[implemented]` |
| `return` | 返回函数 | `[implemented]` |
| `true` | 布尔字面量真 | `[implemented]` |
| `false` | 布尔字面量假 | `[implemented]` |
| `new` | 构造结构体实例 | `[implemented]` |
| `as` | 类型转换关键字（见 §7.6） | `[implemented]` |
| `import` | 导入文件 / 包 | `[implemented]` |
| `wang` | 启动协程；`func` 是可选的上下文标记 | `[implemented]`（基础，见 §12） |
| `readonly` | 只读字段修饰符（见 §5.4） | `[implemented]` |

**非保留字**：`go`、`func`、`match`、`impl`、`trait`、`switch`、`nil`、`null` 与 `self`。`func` 和 `match` 只在对应语法上下文发挥作用；`self` 是方法体内隐式绑定的名字。

## 4. 类型系统

### 4.1 原始类型

| 类型 | 说明 |
|---|---|
| `void` | 无返回值 / 无结果 |
| `bool` | 布尔 |
| `int` `int8` `int16` `int32` `int64` | 有符号整数；`int` 为 64 位 |
| `int32x4` | 四路有符号整数向量，不隐式转换为标量；见文末「定长向量与列布局」 |
| `float32x4` | 四路 IEEE binary32 浮点向量，与整数向量和标量不同型；见文末「定长向量与列布局」 |
| `uint` `uint8` `uint16` `uint32` `uint64` | 无符号整数；`uint` 为 64 位 |
| `byte` | `uint8` 的别名 |
| `byte[]` / `bytes` | 可变字节缓冲，按引用传递；不是普通数组 `[byte]`。只有 byte 支持后缀空方括号。见 [binary](binary.md) |
| `rune` | `int32` 的别名，表示 Unicode 码点 |
| `float` `float32` `float64` | `float` 为 64 位。传给浮点参数的整数字面量按数值转换；已定型的 `float32` 四则运算按步舍入，再进行外层 `float64` 提升，不延迟到存储；既有复合赋值仍按写回类型舍入。见[数值语义](numeric-failure-edges.md)。 |
| `string` | UTF-8 字符串 |
| `json` | 动态 JSON 值（见 [`./stdlib.md`](./stdlib.md)） |
| `any` | 动态类型：可装箱值可隐式装入，取出必须显式 `as` 下转 |

数值内建类型不提供 `i8` / `i16` / `i32` / `i64` / `u8` / `u16` / `u32` / `u64` / `f32` / `f64` 等短名别名。这些拼写仍是普通标识符，在未绑定的类型位置报 `unknown type` 并提示规范名称（如 `i64` → `int64`）。源码运行和原生构建使用同一套类型解析。

### 4.2 复合类型

| 写法 | 说明 |
|---|---|
| `[T]` | 定长风格数组，字面量 `[1, 2, 3]` |
| `List<T>` | 可变列表，`List.New()` 构造 |
| [`PackedList<T>`](packed-float32-list.md) | 局部紧密列表；这里只接受 `float32`、`int32` 或 `uint32`，用显式 `let` 和对应的 `List.NewPackedFloat32`、`List.NewPackedInt32` 或 `List.NewPackedUInt32` 建立，不与普通列表互转 |
| [`PackedRead<T>` / `PackedWrite<T>`](packed-float32-list.md) | 这里只接受 `float32`、`int32` 或 `uint32`，且必须与所有者一致。只允许普通同步函数嵌套块中的局部只读 / 独占写窗口，不是可传递的值类型 |
| `Map<K, V>` | 键值映射，`Map.New()` 构造 |
| `Set<T>` | 去重集合，`Set.New()` 构造 |
| `Queue<T>` | 先进先出队列，`Queue.New()` 构造 |
| `ReadOnlyList<T>` | 只读列表契约；`List<T>` / `[T]` 可赋值进来，拒绝 `push/pop/set/insert/remove/clear` |
| `ReadOnlyMap<K, V>` | 只读映射契约；`Map<K, V>` 可赋值进来，拒绝 `set/remove/clear` |
| `ReadOnlySet<T>` | 只读集合契约；`Set<T>` 可赋值进来，拒绝 `add/remove/clear` |
| 类型名 | 用户声明的 `class`、`struct`、接口或枚举，按声明身份区分 |

**名称与类型键。** 两个模块可以各自声明 `Point`。即使显示名、字段和布局相同，它们也不是同一类型。`wang symbols` 中的 `qualified_name`（如 `m0::Point`）用于在本次工程内定位声明；`type_id` 是类型键，区分类型类别、限定声明，并递归编码容器元素、键值或函数签名中的类型。不要把显示名当作类型键，也不要将模块编号、类型键或布局指纹当作跨构建稳定的存档 ID。见[语言基础](foundation.md)。

### 4.3 字面量类型与泛型边界

- 整数字面量 `LitInt`、浮点字面量 `LitFloat` **只存在于类型检查期**，检查结束前解析到具体数值类型，不会出现在运行时。
- 十进制、十六进制和二进制整数字面量最高可写到 `18446744073709551615`。超过 `int64` 最大值的正数字面量需要已检查的 `uint64` 上下文，例如 `let mask: uint64 = 0xffff_ffff_ffff_ffff;` 或 `18446744073709551615 as uint64`。没有此上下文时不会自动推断无符号类型；超范围报 `E_INT_LITERAL_RANGE`。普通默认整数仍为有符号类型；`-9223372036854775808` 与 `-0x8000_0000_0000_0000` 都是 `int64` 最小值。
- 无注解自由函数若返回自己的裸类型参数，直接调用按限定声明、槽位和实参具体类型实例化，不再擦除；支持一至两个参数槽位和少量受检函数体。其余普通函数签名仍使用旧的 `TypeParam`，与用户显式的 `any` 不同。
- `@Specialize` 仍支持限定的自由函数、具体类方法及受检单参数转发。普通自由函数可独立推断两个参数槽，也可用单类型参数执行同型整数加、减、乘、除、余，或以普通受检操作比较两个完全同型标量并返回 `bool`，见[受检泛型实例](specialized-scalar-generics.md)。不支持显式 `identity<int>(...)` 写法；支持普通自由函数单一、推断的标称接口约束，详见[限定接口约束](specialized-scalar-generics.md#限定接口约束)；其余通用约束、单态化和任意泛型方法仍待做。内置容器 `List/Map/Set/Queue` 有独立类型参数。
- 泛型 class 可以有一至两个类型参数，从 `new` 的同名条目分别推断每个参数唯一对应的 `readonly` 字段类型；字段及可选的直接 getter 不做擦除。对象仅限同步局部使用，不支持显式 `Box<int>`、动态恢复、容器、持久化或反射构造。见[泛型类实例](specialized-scalar-generics.md#从只读字段推断泛型类)。
- 所有权句柄类型 `rc<T>` / `arc<T>` / `weak<T>` / `arenaref<T>` 有独立类型参数；`rc<T>` 不能隐式传给 `arc<T>` 形参（检查期报错）。语义见 [`ownership.md`](./ownership.md)。

```wang
class Box<T> {
    readonly value: T;

    fn get() -> T {
        return self.value;
    }
}

fn identity<T>(value: T) -> T {
    return value;
}

fn first<T, U>(left: T, right: U) -> T {
    return left;
}

fn main() {
    let b = new Box { value: 42 };
    Io.Println(b.get());
    Io.Println(identity(42));
    Io.Println(first(7, "ignored"));

    let xs: List<int> = List.New();
    let m: Map<string, int> = Map.New();
}
```

### 4.4 指针

分两类，别混：

**`ptr`（FFI 用，`[partial]`）** —— 裸地址，只为调 DLL 存在：

- 类型名 `ptr`，空指针写作 `ptr()`（值为 0）
- 设计用途只有一条：把地址交给 `extern "xxx.dll"` 里的函数，或从 COM 对象读 vtable 槽
- `Ptr.StoreI32` 和 `Ptr.StoreI64` 写入整数，`Ptr.StorePtr` 写入指针，`Ptr.StoreF64` 写入浮点数或转换整数。值参数按表达式实际类型检查，允许负数字面量。完整限制见 [FFI](ffi.md)；未接线的函数调用必须报错，不得静默返回 0。
- 生命周期由调用方负责，编译器不跟踪；空指针解引用必须显式报错
- **只能出现在 FFI 绑定层文件**（`*_bindings.wang`），业务代码不得出现裸指针运算（见 `docs/readability.md` R5）

**Go 风格指针 `*T`（`[planned]`）** —— 取址 `&value`、解引用 `*pointer`、`new(T)` **尚未实现**，不得在文档、库 API 或发布说明里写成可用。

这不是补一条语法就能完成：指针要同时回答四个问题——本地变量取址后的生命周期、空值如何表示、运行时如何追踪指向栈/堆的引用、AOT/Wasm 多后端如何保持一致。直接把 Go 指针语义塞进现有 VM 会产生"写指针不改变原变量"之类的假语义。

在 `*T` 模型定稿前，推荐用 `class` 的引用语义承载共享可变对象。布尔缺失值可用下文的 `Option<bool>`；引用类型的 Optional 和 `*T` 仍属独立规格，不应把空指针当成有效类。

### 4.5 `any` 动态类型 `[partial]`

`any` 是显式的顶层动态类型，不是泛型擦除的内部占位符。规则：

- 类实例等可装箱的值可隐式赋给 `any`：`let boxed: any = player;`。值结构和 SIMD 向量不能装入 `any`，也不能通过 `as` 从 `any` 取出。
- `any` 不能隐式流回具体类型：`let hp: int = boxed;` 是类型错误。
- 下转必须显式 `as`：`let player = boxed as Player;`
- 语言要求下转校验真实类型，失败报 `cannot cast ...`，不能静默变成 `0` 或空值。VM 在运行时检查。
- 下转前可用 `Reflect.TypeOf(value)` 或 `Reflect.IsType(value, "Player")` 探测。

**原生限制**：当前原生 `any as string` 只接受同一函数中实际构造的无插值字符串字面量（含空串）和仍指向同一编译器内部值的局部别名。例如 `let a: any = "ok"; let b: any = a; let s = b as string;`。类型检查通过不等于可以原生构建。参数、容器取值、重新赋为非文本或不同值的分支合流不能提供此证明，原生构建报 `E_NATIVE_ANY_STRING: cannot cast ...`。需要跨这些边界保留字符串时，用明确的 `string`；依赖动态检查时显式使用 VM。此限制不改变普通字符串调用，也不表示其他下转或 Wasm 已实现同样检查。

**整数下转**：`let box: any = 42; let n = box as int;` 保留原值。只有能无损表示为写明的目标整数类型时，才按目标的有符号性恢复。比如 `let b: uint8 = 255; let erased: any = b; let score = erased as int16;` 后，`score` 可直接与 `int16` 比较。即使结果变量为 `int64`，`as int8` 仍要求原值在 −128 到 127 之间。负数不能从 `any` 恢复为无符号数。普通静态整数显式转换仍可截断。

原生编译器只接受当前函数内可追溯到整数字面量的局部值，以及仍指向同一内部值的直接局部别名。负数可先写 `let low: int8 = -128;`，无符号值先用具体无符号类型绑定，再赋给 `any`。参数、字段、容器读出、调用返回值、计算结果、改写或不同值的合流不能提供该证明。无法证明时原生构建报 `E_NATIVE_ANY_INT: cannot cast ...`。需要动态检查时请使用 VM。

**原生类和接口下转**：`any as Player` 只接受当前函数中已证明的普通类构造结果，例如 `let a: any = new Player { name: "Neko" }; let p = a as Player;`。原生已解析并允许构造的 `Reflect.New("Player") as Player` 以及仍传递同一内部值的局部别名也适用。如果目标是接口，该具体类必须显式实现它。以项目内的完整类型身份为准，不凭短名、布局或字段相似性判断。

参数、字段、容器读取、跨函数返回和不同值合流后的动态来源无法提供这个证明，即使运行时碰巧同类，也会在生成原生对象前报 `E_NATIVE_ANY_CLASS: cannot cast ...`。将类或接口引用保留为静态类型；需要一般动态分派前的下转检查时显式使用 VM。这不改变静态接口调用、VM 的动态检查或 `any as string` 的限制。

**原生类和接口探测**：`Reflect.IsType(a, "Player")` 只接受同一函数内已证明的普通非泛型类构造值（含已解析的 `Reflect.New` 和同一内部值的直接别名），且第二项必须是唯一类名或接口名的字符串字面量。匹配依据是类身份或声明的接口，不是同名或同形；即使已知不匹配，也会计算第一项一次。探测不授予下转权限。控制流或断言可能使后续读取变成新的块参数；同名局部不能替代来源证明。动态选择器、未知名、内置标签及无法证明来源的普通值不在这条原生路径内（`E_NATIVE_IS_TYPE`）；需要这些用法请显式使用 VM。参见[同名订单类示例](../tests/fixtures/NativeNominalProbe.wang)。

以下是语言和 VM 语义示例，不是原生动态类型支持清单。

```wang
class Player {
    name: string;
}

fn main() {
    let boxed: any = new Player { name: "Neko" };
    if (Reflect.IsType(boxed, "Player")) {
        let player = boxed as Player;
        Io.Println(player.name);
    }

    let number: any = 41;
    Io.Println((number as int) + 1);
}
```

`Reflect.IsType` 支持原始类型名、`List` / `Map` / `Set` / `Queue`、`ReadOnly*`、类名、接口名与 `"any"`。接口判断按类的 `implements` 声明，不做结构化匹配。

剩余擦除路径使用与 `any` 分离的 `Type::TypeParam`。默认受检的自由函数使用限定 `GenericSlot`，槽位之间不能转换，也不接受来自 `any` 或擦除 `TypeParam` 的推断。

外层运行时标签不能证明容器或引用中的类型。检查器拒绝从擦除值恢复未经证明的内部名义类型、借用／所有权类型或函数签名（`E_ERASED_TYPE_IDENTITY`）；例如，不能仅凭 `any` 中的列表标签将其恢复为 `List<Packet>`。请从创建到使用保留原有具体类型。直接 `any` → 普通类或接口仍使用运行时的声明身份检查；原有字节、标量和仅含标量的集合通路不因此改变。通道和异步视图仍各有专用诊断。这不是给任意泛型容器增加运行时类型标签。

### 4.6 只读集合接口 `[implemented]`

`ReadOnlyList<T>`、`ReadOnlyMap<K, V>`、`ReadOnlySet<T>` 是内建只读契约类型。它们不复制底层容器，只限制调用面：

```wang
fn average(values: ReadOnlyList<int>) -> float64 {
    var total: int = 0;
    for i in 0..values.len() {
        total += values[i];
    }
    return total as float64 / values.len() as float64;
}

fn main() {
    let xs: List<int> = List.New();
    xs.push(10);
    xs.push(20);
    let view: ReadOnlyList<int> = xs;
    Io.Println(average(view));
}
```

- `List<T>` / `[T]` 可赋给 `ReadOnlyList<T>`；`ReadOnlyList` 元素类型协变。
- 读取面：`len/get/contains/join/where/map/any/all/count/first` 与索引 `values[i]`。
- `push/pop/set/insert/remove/clear` 在只读类型上直接编译错误：`mutates a ReadOnlyList`。
- 可变列表的常用面：`Add`（`Push` 的别名）、`AddRange(other)`（把另一列表的元素追加进来，`AddRange(self)` 按调用前的长度追加一趟）、`Insert(i, v)`、`RemoveAt(i)`（`Remove` 的别名）、`RemoveValue(v)`（删除第一个等值元素，返回是否删到）、`Swap(i, j)`、`Reverse()`、`Fill(v)`（只改写已有元素，长度不变）、`Truncate(n)`（`n <= 0` 清空，超过长度是无操作）、`Clear()`。
- 与元素无关的读取面：`IsEmpty()`、`Last()`、`IndexOf(v)`（找不到返回 `-1`）、`CountOf(v)`。`First()`、`Count(pred)`、`First(pred)` 仍是查询面语义，`Count` 不接受元素值，按值计数请用 `CountOf`。
- 判等口径与 `Contains` 一致：`IndexOf` / `CountOf` / `RemoveValue` 不会和 `Contains` 给出互相矛盾的结论。数字、枚举、`string` 按值比较；`class` / `record` 元素在 VM 上按字段值判等（与 `==` 一致），Win64 AOT 对这种元素直接拒绝编译（后端只能做身份比较），不会静默给出与 VM 不同的答案。
- 这些方法在 VM 与 Win64 AOT 上同语义；AOT 走 `wang_list_*` 运行时，不在解释器里兜底。
- `Map<K, V>` 可直接赋给相同键值类型的 `ReadOnlyMap<K, V>`，保留 `Len/Get/GetOr/Has/Keys/Values`。`Set<T>` 可赋给同元素类型的 `ReadOnlySet<T>`，保留 `Len/Has/Values`。这两种视图共享原容器，不允许反向赋值或写入。
- `Map.GetOr(key, fallback)` 仅在键不存在时返回默认值；值为零、空串或 false 仍算命中。`Map.Keys()`、`Map.Values()` 和 `Set.Values()` 按插入顺序生成独立的浅快照，不随原容器增删而改变。`Clear()` 清空原集合，保留可用句柄和别名，队列重新入队仍按 FIFO 读取。
- `bytes` 或 `memview` 作键或元素时，`Map` 的键查找、`Set` 的成员判定以及列表和数组的 `Contains` 按当前范围的长度和字节内容判等，包含零字节；窗口外的数据不参与。等键更新不换键、不挪位置；删除重插排到末尾。快照只固定成员与顺序，底层字节仍共享，不会自动合并后来变成等值的成员。要保持键稳定，请勿在存放期间改写它，必要时先用原缓冲区的 `Slice` 复制对应范围。

```wang
let m: Map<string, int> = Map.New();
m.Set("a", 0);
let view: ReadOnlyMap<string, int> = m;
let saved = view.Values();
AssertEq(view.GetOr("a", 9), 0);
m.Clear();
AssertEq(view.GetOr("a", 9), 9);
AssertEq(saved[0], 0);
```
- 运行时仍是同一个 `List` / `Map` / `Set` 值，无额外包装；只读是编译期契约，zero-cost。

### 4.7 显式整数枚举 [partial]

```wang
enum EnumAxis { X = 0, Y = 1, Z = 2 }

fn horizontal(axis: EnumAxis) -> bool {
    return axis == EnumAxis.X;
}

fn main() {
    Io.Println(horizontal(EnumAxis.X));
    Io.Println(EnumAxis.Z);
}
```

**命名约定：自定义枚举统一使用 `Enum` 前缀**，例如 `EnumResult`、`EnumOrderState`、`EnumAxis`。强前缀能一眼区分“枚举这种特殊的类”与普通 `class` 以及内建标量和式类型 `Result` / `Option`，避免同名冲突；官方示例、模板和新代码都采用这一写法，不保留无前缀或与内建名同名的旧写法示例。编译器仍按原有规则检查类型名，前缀是官方风格约定而非语法强制。

每个成员必须显式指定整数，名称和值在同一枚举内均不能重复。成员之间用逗号，末尾逗号可省略。函数可以在枚举声明之前引用它。大写开头或显式 `pub` 的类型可从其他模块使用，例如 `let a: geom.EnumAxis = geom.EnumAxis.Y;`。

同一枚举可用 `==` / `!=` 比较；不同枚举即使值相同也不能直接比较、赋值，不能直接传整数代替枚举。全局枚举变量必须初始化。上例预期输出 `true` 与 `2`，显示的是整数而非名称。热更保留标量枚举时，原类型、成员名和值必须一致，否则回滚。带数据的变体、模式穷尽检查和跨 FFI 传递不在此范围。

**命名载荷枚举。** 用括号声明无载荷变体，或带单个 `bool`、`int8`/`int16`/`int32`、`uint8`/`uint16`/`uint32` 标量的变体：

```wang
enum EnumMotion { Idle(), Move(int32) }

fn distance(value: EnumMotion) -> int32 {
    return match (value) {
        EnumMotion.Idle() => 0,
        EnumMotion.Move(ticks) => ticks,
    };
}
```

用 `EnumMotion.Idle()`、`EnumMotion.Move(4)` 构造；`EnumMotion.Move(0)` 与无载荷的 `Idle()` 是不同变体。每个声明可有 2–16 个变体，至少一个无载荷、一个恰好含受支持的标量载荷；不能与整数枚举的 `= 值` 声明混写。只能传入准确类型，整数文字也必须适合声明的位宽（如 `int8` 接受 `-128..127`、`uint8` 接受 `0..255`）；`false` 不等于无载荷，`uint32` 可保存 `4294967295`。64 位整数、浮点和字符串载荷仍不支持。匹配时先检查变体，再把载荷绑定为其准确类型或用 `_` 忽略。见[类型化载荷实机证据](../openspec/changes/type-named-enum-bool-uint32-payloads/verification.md)。守卫为真才会选中分支，带守卫的分支不计入穷尽覆盖；分支类型必须满足原有匹配约束。

普通同步自由函数可以用局部变量持有枚举。源码可见的顶层同步自由函数也可通过项目内的直接文件导入按值传递命名载荷枚举，其他值槽仅支持布尔值或数字标量。返回标量或无返回值时，参数最多可用两种不同的命名载荷枚举；返回载荷枚举时，整条签名仍只允许一种。调用方和定义函数的模块都必须直接看到签名中每种枚举的声明；即使调用只返回该枚举，也不会隐式转导类型。例如在 `physics.wang` 中声明 `pub fn step(s: model.EnumMotion, delta: int32) -> model.EnumMotion` 后，另一个文件须直接导入 `physics.wang` 和声明 `EnumMotion` 的文件，才可调用 `physics.step(...)`。源码可见不等于宿主或 FFI 导出；函数值、任务及带注解的这类签名仍不支持。见[跨文件调用实机证据](../openspec/changes/call-source-public-payload-enums/verification.md)。

项目中的普通文件可用 `import "motion.wang" as game;` 导入源码可见的枚举（声明名首字母大写或显式 `pub`），写 `game.EnumMotion`、`game.EnumMotion.Move(4)` 或 `game.EnumMotion.Move(speed)` 模式。两个别名指向同一声明时是同一类型；包导入、遮蔽的表达式别名和无法证明的文件边界不支持此用法。原生构建若裁掉定义模块，保留的此枚举构造或模式会报错。见[跨源码模块实机证据](../openspec/changes/import-local-named-payload-enums/verification.md)。

同形不同声明仍是不同类型。不支持装箱、显式类型转化、整值比较、集合、字段、全局、任务捕获、宿主、持久化或 FFI。内部携带方式不是公开 ABI。见 [Windows 实机证据](../openspec/changes/execute-private-named-payload-enums/verification.md)。

### 4.8 数值网格吸附的惯用写法

浮点吸附到 0.5 网格（编辑器 gizmo、关卡摆放都用这个）：

```wang
fn snap(v: float64, step: float64) -> float64 {
    let q = v / step;
    let r = Math.Round(q);
    return r * step;
}

fn snap_half(v: float64) -> float64 {
    return snap(v, 0.5);
}
```

注意：`Math.Round` 取最近整数，恰好半整数时远离零，并保留有符号零。源码 VM、`.wanglib` VM 与 Win64 PE 已核对半整数邻值的精确位模式；**不要用 `(v * 2) as int64` 取整再除**，负数的截断方向与 `round` 不同，会产生 -0.5 的漂移。

## 5. 声明

### 5.1 函数

```wang
fn add(a: int, b: int) -> int {
    return a + b;
}

pub fn greet(name: string) -> string {
    return "hi {name}";
}
```

- 参数必须写类型；返回类型用 `-> Type` 标注，无返回值可省略（等价 `void`）。
- 跨模块导出需要 `pub`（见 §9）。
- `fn bump(var item: Item)` 在一次直接同步调用中独占借用浅层类；只有它自己的字段可读写，整个句柄不可保留、返回或转交。调用者从独立构造得到的未暴露局部对象仍归调用者，返回后可再次使用。同一调用先复制字段再借用可以，借用之后的实参继续访问这个对象会被普通检查拒绝。详见[显式 var](ownership-model.md#显式-var-限定子集)。
- `fn consume(take item: Item)` 对这一形参显式转移类句柄；普通参数和名为 `take` 的参数仍是原行为。只支持直接、同步、非泛型、无注解的模块级函数及只含标量、枚举或字符串字段的具体类。实参须是未暴露的全新局部值、已取得所有权的形式参数，或直接构造值。按参数从左到右取得，每取得一个局部值，之后就不能再读取它，直到该绑定重新赋值。普通检查、VM 和原生编译都执行此契约。详见[所有权模型](ownership-model.md#显式-take-限定子集)。

### 5.2 外部函数 `extern fn`

`extern fn` 没有函数体，声明以分号结束，用于绑定宿主 / 原生能力：

```wang
extern fn native_add(a: int, b: int) -> int;
```

### 5.3 类与结构体

**共享对象用 `class`，独立数值副本用 `struct`。** 两者都用 `new T { ... }` 构造，但绑定、传参和返回时，前者传递对象引用，后者复制字段值。以下例子可保存为 `point.wang` 配合 §18 的查询命令使用。

```wang
struct Vector3 {
    x: float32;
    y: float32;
    z: float32;
}

fn shift(p: Vector3) -> Vector3 {
    return new Vector3 { x: p.x + 1.0, y: p.y, z: p.z };
}

fn main() {
    let p = new Vector3 { x: 1.0, y: 2.0, z: 3.0 };
    var q = p;
    q = shift(q);
    Io.Println(p.x);  // 1.0
    Io.Println(q.x);  // 2.0
}
```

值结构目前支持以下范围：

- 纯数据（POD）值结构可嵌套其他 POD 值结构，最多 16 层。可用 `int32`、`uint32`、`float32`、`uint64` 和下述固定数组，总大小（含对齐填充）为 4–16 字节；不接受循环或引用。构造时必须显式初始化每个字段且仅一次。初始化表达式按字段声明顺序求值，即使字面量中的顺序不同。
- 仅有两种含强引用的局部值布局：私有、非泛型，两个字段依次是 `uint32` 和 `Arc<int64>`，或都是 `Arc<int64>`。二者大小 16、对齐 8、偏移 0 和 8，不是 POD，不能嵌入、装箱、跨函数传值或放入数组。每个强成员须直接来自 `Arc.New` 或由它初始化且不改绑的局部变量。仅可直接调用成员的 `Get()` 或用 `Downgrade()` 初始化局部弱引用。
- 每份副本按字段分别持有强引用。若同一局部 `Arc` 初始化两个成员，构造后强引用数由 1 变 3，复制后变 5。整值替换先取得全部新成员再释放旧成员；第二个初始化表达式发生可恢复错误时，释放已取得的第一个成员，不发布半个值。正常离域和提前返回均按声明逆序释放当前强成员，不承诺进程致命终止时的清理。见[完整示例](../tests/OwnedArcPair.test.wang)。
- 字段公开且只读。`var q` 可以整体重新赋值，不能写 `q.x = 2.0;`。按字段比较或打印；整值比较、打印、插值、装箱和反射构造不支持。
- POD 结构可作局部值和普通同步非泛型函数的参数或返回值。不能声明方法、泛型结构或实现接口；不能存入类字段、全局、普通动态集合或泛型，也不能经入口、任务、接口、异步或外部函数签名传递。
- 逻辑布局按声明顺序排布。32 位字段大小、对齐均为 4 字节，`uint64` 为 8 字节。内嵌结构使用自身的大小和对齐。字段向上对齐，结构按最大字段对齐补齐尾部，空隙与尾部填充均为零。`struct Header { tag: uint32; count: uint64; }` 偏移 0、8，大小 16，对齐 8；调换声明次序后偏移仍是 0、8，但填充改在尾部。`Vector3` 的三个字段偏移分别为 0、4、8，大小为 12 字节。嵌套 `Point { xy: Vec2; z: float32; }`（`Vec2` 有两个 `float32`）大小也是 12 字节，直接字段偏移为 0、8。`wang layout --json` 的嵌套字段带 `nested_layout_hash`，表示当前子布局；外层指纹随子布局改变，不受导入顺序影响。后端寄存器中未用字节不计入大小；这不是 C ABI 或序列化格式。

无符号字段与数组元素只接受范围内的非负整数字面量或位宽不超过目标的无符号表达式。较窄的无符号运算先按自身位宽完成，再零扩展。要改变符号或截断，须显式转换，例如 `(-1) as uint32`。

固定数组字段可以写成 `xy: [float32; 2];`、`ids: [int32; 2];`、`bits: [uint32; 2];`、`words: [uint64; 2];` 或 `points: [Pair; 2];`（`Pair` 是两个 32 位字段组成的 POD 值结构）。元素数固定为 1–4，连同其他字段和填充仍不能超过 16 字节。用长度完全一致的字面量初始化，例如 `new Point { xy: [1.0, 2.0], z: 3.0 }`；按声明顺序初始化字段，数组元素从左到右各求值一次。可用 `point.xy[1]` 读取，字面量越界仍在检查时拒绝。也支持 `point.xy[axis]`，其中非字面量索引的类型必须恰为 `int32`。先对接收者、再对索引各求值一次，运行时只在索引位于 `0 <= axis < N` 时返回该元素的值副本，越界走紧密值数组索引错误。不能把整个字段单独传递、装箱或写入。普通 `[T]` 仍是原来的动态数组，不会参与此内联布局。

例如由 `xy: [float32; 2]` 和 `z: float32` 组成的值结构大小为 12 字节、对齐 4、字段偏移 0 和 8，`wang layout --json` 中 `xy` 的 `type_id` 是 `fixed-array<float32,2>`。见 [Windows VM/原生回归用例](../tests/FixedValueArrayFields.test.wang)。

数组对齐与单个元素相同。元素步幅是元素的完整大小，包含其自身的尾部填充。上面的 `words` 与 `points` 都占 16 字节，第二个元素均位于偏移 8；但 `words` 对齐 8，`points` 对齐 4。`edge.points[1]` 按值取出完整的 `Pair`，可以继续读 `.x`。另一个模块中同名同布局的声明不能混用。嵌套元素的 `nested_layout_hash` 是子结构指纹，不是身份凭证。见[多字元素用例](../tests/FixedPodStride.test.wang)。

普通同步、无注解、非泛型自由函数的最外层还能声明一个紧密记录数组，例如：

```wang
struct Cell { x: int32; }
fn first(index: int) -> int32 {
    let cells: [Cell; 2] = [new Cell { x: 7 }, new Cell { x: 9 }];
    return cells[index].x;
}
```

数量必须在 1–8，等长字面量中的每项必须是同一名义值结构的构造式。紧密行只支持 4 字节对齐的结构；含 `uint64` 的记录（包括嵌套）不能作为行。按行从左到右求值，直接有符号下标只求值一次、先检查再读，得到普通值副本。整个数组不是表达式值，不能整体读取、传递、装箱、逃逸或赋值；不允许嵌套声明、异步或受检任务失败作用域。记录步幅用它的逻辑大小，而不是四槽调用载体：12 字节的 Point 两行只占 24 字节有效载荷，八行 96 字节。Windows 原生在栈上放置紧密行，VM 重用裸 32 位词缓冲区，不创建逐元素对象。不是通用容器或公开 ABI。见[实机证据](../openspec/changes/local-packed-pod-record-arrays/verification.md)。

用 `var` 代替 `let` 时可按值替换一整行：`cells[index] = new Cell { x: 11 };`。这与普通 Wang 赋值顺序一致：先完整求右侧的同一名义记录值，再求一次有符号下标；检查范围后才写入整行。其他行和之前读出的副本不变。不支持 `let` 行替换、复合赋值、行字段写入或任何行引用。见[替换及失败顺序实机证据](../openspec/changes/replace-packed-pod-record-rows/verification.md)。

如果需要共享状态、方法、引用字段或递归数据结构，请改用类：

```wang
class Point {
    x: float64;
    y: float64;
}

@component(priority = 10)
class Player {
    @json(name = "player_name")
    name: string;
    hp: int;

    fn heal(amount: int) -> int {
        self.hp += amount;
        return self.hp;
    }
}
```

字段声明以 `;` 结束，初始化条目之间用 `,` 分隔。 类和值结构的显式初始化表达式都按字段声明顺序各求值一次，和字面量中书写顺序无关。见[共用构造初始化计划](checked-constructor-execution.md)。

自引用类型（如树节点、双向关系）可直接写 `class Node { children: List<Node>; }`：检查器先登记类型名再解析字段类型，因此 `List<Node>` / `Node` 字段在同类内可见。示例见 `examples/MemoryModel.wang`。

#### 5.3.1 接口 `interface` 与 `implements`

```wang
interface Shape {
    fn area() -> float64;
}

class Circle implements Shape {
    radius: float64;

    fn area() -> float64 {
        return 3.14159 * self.radius * self.radius;
    }
}

fn measure(shape: Shape) -> float64 {
    return shape.area();
}
```

- 接口方法只写签名，带函数体是编译错误。
- `implements A, B` 支持多个接口；跨模块写 `alias.Interface`。
- 类必须实现接口声明的全部方法，参数与返回类型必须一致。
- 只有显式 `implements` 的类值才能赋给接口参数；这是名义接口，不是 Go 的结构化匹配。
- 接口调用按运行时类动态分派；解释器与原生后端均有支持。
- 接口不能 `new`，没有字段。完整规则见 [`./interface.md`](./interface.md)。

### 5.4 字段

- 字段写法 `name: Type`，每个字段以分号 `;` 结束。字段位置写逗号 `,` 报 `field separator must be \`;\`, not \`,\``；缺结束符报 `` expected `;` after field ``。
- 字段可挂注解（`FieldDecl.annotations`）。非泛型类可选择使用 `@WangSchema`、`@WangField` 和 `@WangReservedField` 声明[热更稳定字段 ID](./hot-reload.md#稳定字段-id显式声明的版本化-schema)，不改变字段内存布局或原生 ABI。
- 字段访问：`p.name`；索引访问见 §8.4。
- 字段默认公开，类字段默认可写，值结构字段始终只读。字段前写 `pub` 会显式报错（不支持字段可见性），方法前的 `pub` 可省略。
- 不可变字段写 `readonly name: Type;`。`new Class { ... }` 初始化允许赋值，之后任何赋值（含复合赋值）检查期报 `field ... is readonly`。
- `readonly` 是编译期约束；需要对外暴露只读视图时优先用 `ReadOnlyList` / `ReadOnlyMap` / `ReadOnlySet` 或返回副本。


### 5.5 方法 `[implemented]`

> 状态：`[implemented]`（2026-12-06 回归测试 `class_methods_dispatch_with_field_mutation` 已入库，覆盖 `self.field` 修改和连续方法调用）。
> 探测命令：`target\debug\wang.exe run examples\Class.wang`；回归测试见 `crates/wang-core/tests/language.rs`。

```wang
class A {
    n: int;

    fn describe() -> string {
        return "A n={self.n}";
    }
}

class Calc {
    n: int;

    fn dbl(x: int) -> int {
        return x * 2;
    }

    fn add(a: int, b: int) -> int {
        return a + b;
    }
}
```

规则：

- **隐式 `self`**：方法体内直接可用 `self`，**不写显式 `self` 参数**；把 `self` 列为形参将报错 `` `self` is implicit in methods and cannot be a parameter ``。
- **方法默认 public**：解析器强制 `method.is_pub = true`，便于包对外暴露行为；方法上即使写 `pub` 也不改变这一点。
- 方法调用：`a.describe()`；解释器在方法作用域第 0 层注入 `self`（`interp.rs`）。
- 方法形参参与算术（`x * 2`、`a + b` 等）实机通过；`self.field` 读写、带类型局部变量、字符串拼接均通过，且已由回归测试覆盖。

规格见 [`../openspec/specs/language-core/spec.md`](../openspec/specs/language-core/spec.md)。

### 5.6 全局变量

```wang
let CONFIG = 1;              // 全局不可变
var counter: int = 0;        // 全局可变
hot var hot_cfg: int = 0;    // 热更全局，必须 var
pub var shared: int = 0;     // 跨模块可见
```

- `hot` 只能搭配 `var`；写成 `hot let` 报错：`` `hot` globals must be declared with `var` so their state can be restored ``。
- **迁移：全局 `any` 不能再省略初值。** 例如，只有业务初值确实是零时才把 `var score: any;` 改为 `var score: any = 0;`。没有初值时报 `E_GLOBAL_INIT_REQUIRED`，之后在 `main` 中赋值不能代替初始化。冷启动的 `hot var` 也适用。初始化完成前，直接或通过同步函数读取自身或稍后的 `any` 全局会报 `E_GLOBAL_INIT_ORDER`；应先初始化依赖或把读取延后。空的 `List<any>` 和 `Map<string, any>` 仍有集合默认值，JSON null 和已有动态查询的缺失结果不变。参见[全局初始化顺序示例](../tests/InitializedAnyGlobals.test.wang)。
- **全局 `ptr` 必须显式初始化。** 零地址是合法值，写成 `Ptr.Null()`；省略初值报 `E_GLOBAL_INIT_REQUIRED`。冷初始化期间读取未就绪的 `ptr`（包括直接自读和读取声明较晚的全局）报 `E_GLOBAL_INIT_ORDER`。已就绪的 `ptr` 可以复制，`int32` 等类型的现有默认值不变。这条规则不提供解引用、FFI 或所有权保证。见[正常样本](../tests/fixtures/CheckedGlobalPointerInitialization.wang)。
- hot 全局在热重载时保留旧值，机制与边界见 [`./hot-reload.md`](./hot-reload.md)。
- 显式标量或集合类型的全局可以使用已有的类型默认值。`memview`、`Channel<T>`、`Task`、`Cancellation` 和显式所有权/arena 句柄没有合法默认实例，必须写初始化表达式，否则普通检查报 `E_GLOBAL_INIT_REQUIRED`。枚举和引用类的全局仍须按原规则初始化。局部 `let/val/var` 一直要求初始化表达式；普通 `new` 构造必须给出每个字段。这些类型声明规则不改变反射构造。

当全局初始化式可能直接或经静态解析的同步辅助函数读取尚未完成初始化的句柄、类或枚举全局时，普通检查报 `E_GLOBAL_INIT_ORDER`。全局类型推导遵循同一装载顺序。读取类型还未确定的全局时报 `E_GLOBAL_INFERENCE`；可将被读取的声明提前，或为其标注类型（提前读取仍须满足初始化检查）。

冷初始化检查可以沿带同一受检宽度的两个 `int32` 或 `int64` 字面量边界的小 `for` 区间继续证明。空区间不走循环体；匹配当前循环的 `continue` 离开当前作用域并前进一步，`break` 离开循环，`return` 结束函数。单个全局初始化仍最多跟踪八次区间迭代，不能用提前 `break` 放行超限区间。非字面量边界、未证效果和未匹配的转移仍保持原有保守处理。这个限制只针对冷初始化证明，不限制普通 `for` 的运行。

数组、`List` 或 `ReadOnlyList` 的 `Where`、`Map`、`Any`、`All`、`Count`、`First` 若直接传入具名同步函数，检查器也沿这条调用边检查。检查器不把单独保存函数名当成调用，也不假设可变集合一定为空。可把依赖的声明提前，或把查询移入入口函数。

这类查询也会检查来自已初始化的不可变、非热更全局槽的具名同步函数，包括按装载顺序建立的同型不可变别名。传入 `Count(predicate)` 或 `Map(transform)` 时，若该函数会读到尚未就绪的全局，仍报 `E_GLOBAL_INIT_ORDER`。仅复制函数值、不传回调，或使用当场构造的空集合，不会去检查回调体的读取；实际执行的实参读取仍要检查。可变、热更或来源无法证明的调用维持现有规则；这里没有增加原生函数值调用。

若 `inspect` 需要全局函数值 `predicate`，请先写 `let predicate = positive;`，再写 `let observed = inspect();`。在 `inspect` 中，`let copy = predicate;` 已经读取了全局值；`rows.Count(predicate)` 即使面对空集合也会先读取实参。提前读取未就绪的函数全局会报 `E_GLOBAL_INIT_ORDER`。这条规则只检查取值，不把复制当成调用，也不新增原生回调支持。

全局初始化调用的辅助函数里，`let predicate = matches_size; let copy = predicate; rows.Count(copy);` 也会检查 `matches_size` 的读取。局部副本保留绑定时的目标；内层同名声明不会改变先前副本。检查器不会仅凭 `var` 的初值或参数名猜测目标。这条检查不改变原生后端对回调写法的限制。

对全局 `let` 上的同步接口调用，若能从已检查的类构造式或更早的不可改绑全局别名确定具体类，检查器只沿该类对应的方法检查，不会因为另一个实现读了较晚的全局就拒绝当前调用。将被读取的声明提前，或把调用推迟到入口函数。若普通同步函数的接口形参直接接收上述已知具体类的全局 `let`，检查器也会沿该形参未被遮蔽时调用的具体方法检查，但不把这个证明继续传给下一层形参。`var`、热更槽、参数、工厂返回值等动态来源不能仅凭接口名推定实现。运行时仍按对象的实际类分派。

冷启动时，若此前只有非热更的默认值、纯字面量、直接全局读取或字段全为字面量的类构造，检查器还会检查首次调用的一种形式：整个初始化式直接调用普通无参同步函数，函数只给一个非热更接口 `var` 赋新对象（字段均为字面量），紧接着返回该槽的方法调用（无参或仅字面量参数）。此时只为本次调用检查刚写入的类和所选方法，不沿用该槽原来的类。此前若已有其他调用，不能仅凭两句相邻推断接收者。

冷启动调用同步辅助函数时，若辅助函数用已检查的类构造或稳定来源初始化局部接口变量，检查器也会追踪该变量经分支和循环后可能调用的实现。分支提前返回、内层同名局部和可能零次执行的循环不会把其中的赋值当作外部变量必有的新值。某条候选路径若无法确定具体类，则按该已解析接口方法的所有受检实现检查。提前读取报 `E_GLOBAL_INIT_ORDER`；请先初始化所有可能读取的依赖，或把调用移到入口。普通运行时仍按实际对象派发。这条检查不保证任意动态调用都可静态解析。

冷启动时，检查器还可沿一个有界、可证明正常返回的同步前缀，把已就绪的不可变布尔值与同一路径上选定的实际类一起检查。先完成构造和赋值，再据已解析的接口调用及条件检查早期读取。未证明的调用、循环、未知条件和热状态不因此获得新权限或新拒绝规则。

**无值不是缺失值。** `void` 描述一次调用没有结果。不能把它当作数组元素、普通容器的类型实参、接口参数，或通过 `any`、`as any`、泛型占位符、`Rc.New` / `Arc.New`、`Arena.Alloc` 或序列 `Map` 的回调结果存成一个值。检查器在原类型或表达式处报告 `E_VOID_VALUE`。已有直接类型不匹配、未推导局部初始化和 Option 诊断保留。例如，若 `touch()` 不返回值，直接写 `touch();`；不能写 `let data: any = touch();`、`[touch()]` 或让返回 `any` 的函数写 `return touch();`。

需要表示“可能没有结果”时，可在受支持的普通同步函数里返回 `Option<int64>`，显式区分 `Option.Some(0)` 和 `Option.None()`，见[定向示例](../tests/F2VoidValueSlots.test.wang)。这不改变 JSON 的 null、动态查询已有的空结果或指针哨兵。脚本隐式回显最后一条无值调用仍不额外打印；显式写出的 `return` 没有这条例外。

检查、VM 和原生复用同一装载计划：

1. 从入口按源码中的导入声明顺序遍历已解析的文件和包；模块身份取实际导入目标，不按本地别名或发现编号排序。
2. 互相导入的模块组成一组，组外依赖先于本组初始化。多个组都可执行时，先执行包含最晚首次遍历到的模块的组；组内模块按首次遍历的逆序。同一模块内仍按全局声明顺序。
3. 在执行显式初始化式前先装入可用默认值。原生裁剪仅移除对应的初始化式，不重排保留的模块。

`byte[]`（`bytes`）全局的默认值是有效的空缓冲区。即使稍后会显式赋值，较早取得的视图也仍指向原来的空缓冲区。空缓冲区没有第一个元素；`Bytes.TryGetOption` 返回 `None`，而不是 `Some(0)`。这不表示 `memview` 自身可以省略初始化。见[批次查询示例](../tests/F2GlobalBufferQuery.test.wang)。

菱形导入中的依赖现在总是先于两个导入者初始化。如果之前先读到共享依赖标量的默认值 `0`，现在会读到其初始化值（例如 `7`）。源码检查/运行与 `WANGWBC1` 构建采用同一规则。

已有合法的标量默认值仍可早读。检查不将辅助函数中的写入视为初始化证明，也不推断动态派发、外部/异步效果；宜明确先初始化或将读取移到装载后。

### 5.7 可见性：大写 public / 小写 private

- 顶层函数、类/结构体、接口、全局变量的首字母大写即 public；首字母小写即模块私有。
- 方法同样按名称首字母判断；同模块内可调用私有方法，跨模块调用报 `` method `Box.hidden` is private ``。
- 小写 API 需要跨模块暴露时，显式写 `pub` 作为逃生口（内置包 `datetime.now`、`stopwatch.create` 这类小写入口就用 `pub`）。
- 字段不参与大小写可见性：字段默认公开，用 `readonly` 控制可变性。
- `pub` 可置于函数、类/结构体、接口、全局变量之前；注解可以出现在 `pub` 前后。
- 导入语句与导入项不允许 `pub`、不允许挂注解（parser 直接报错）。
- 跨模块调用私有函数报 `` function `x.y` is private ``。

```wang
// 同一模块内都可见；main.wang 里只能调用 ExportedApi / Player。
fn ExportedApi() -> int { return 1; }
fn module_private() -> int { return 2; }

pub fn lowercase_but_public() -> int { return 3; }
```


### 5.8 注解

语法：`@name`、`@name(pos..., k = v, ...)`。注解值只能是 **int / float / string / bool** 四种字面量；注解字符串内不允许插值。

```wang
@version("1")
@system(phase = "update", order = 10)
class Enemy {
    @replicated(rate = 20)
    hp: int;
}
```

普通注解可标注类型、字段、函数和全局变量。对象反射不包含值结构，详见 §11。

### 5.9 编译期函数契约 [部分支持]

```wang
fn twice(n: int32) -> int32 { return n + n; }

@NoAlloc @NoBlock @Pure @Deterministic @NoPanic
fn score(n: int32) -> int32 { return twice(n) + 1; }
```

这些无参注解只用于普通同步非泛型函数，分别检查 Wang 层的分配、阻塞、外部状态依赖、确定性与可能失败的操作。检查器沿直接调用链分析函数体，包括未标注的 `twice`。即使 `score` 没有被入口调用，也要满足契约。

检查范围是保守子集。例如 `@NoPanic` 拒绝未证明安全的整数除法和取模，`@NoBlock` 拒绝循环，`@Deterministic` 拒绝浮点。仅 `@Deterministic` 允许构造、读取和返回受检的扁平全 `int32` 值结构（不作形参），并允许受检的 `int32` 与 `int64` 显式互转。不接受动态分派、递归或 FFI；不能证明时报 `E_EFFECT_UNPROVEN`。`@MainThread`、`@HotReloadable` 会被明确拒绝；`@ThreadSafe` 由任务捕获安全通行证按冻结 send-safe 记录处理，普通声明上的字段/方法级 `@ThreadSafe` 标注拒绝。完整边界与诊断见[编译期效果契约](effects.md)。

## 6. 语句

### 6.1 局部绑定

```wang
let x = 1;                 // 不可变，类型推断
val name = "Neko";         // 与 let 完全等价（Kotlin 风格别名）
var y: int = 2;            // 可变，标注类型
```

- `let` / `val` 不可重新赋值；`var` 可变。`val` 是 `let` 的关键字别名，AST 与检查器完全相同（`Stmt::Let { mutable: false }`）。
- 在局部声明中，`var` 允许重绑定局部变量。Wang 没有 `&` / `&mut`；显式 `var` 形参是有边界的可变借用，修改对象而不重绑定调用方，不能存下来。
- 类型标注可省略；带标注时按标注类型检查初始化表达式。
- `wang format` 只做缩进/空行归一，不重写关键字：写成 `val` 就保留 `val`，写成 `let` 就保留 `let`。

### 6.2 赋值与复合赋值

赋值运算符：`=` `+=` `-=` `*=` `/=` `%=`。

```wang
y = 10;
y += 1;
y -= 1;
y *= 2;
y /= 2;
y %= 2;
```

赋值目标可以是局部变量、字段（`self.hp += amount`）或索引位置。

普通赋值 `=` 先求右值，再定位写入目标。例如 `obj.list()[obj.index()] = obj.value();` 依次调用 `value`、`list`、`index`，每个只调用一次。方法调用 `obj.list().Set(obj.index(), obj.value());` 则先求接收者，再从左到右求实参，依次调用 `list`、`index`、`value`。自由函数、类方法、接口分派和扩展方法使用同一[调用计划](checked-call-execution.md)。

普通二元运算先取左值再取右值，`&&` 和 `||` 短路时不执行右侧。复合赋值按“读旧值、算右侧、定位并写回”执行。`base()[index()] += rhs();` 的调用顺序是 `base → index → rhs → base → index`。两次定位可能返回不同目标；如只需定位一次，请先把接收者和下标保存到局部变量。`mod.Total += n;` 直接读写导入模块的公开可变全局变量，不受同名局部变量影响。两端共用[赋值位置计划](checked-store-execution.md)；计算失败不会执行写回的第二次定位。

### 6.3 条件 `if` / `else`

```wang
if (x > 0) {
    Io.Println("positive");
} else if (x == 0) {
    Io.Println("zero");
} else {
    Io.Println("negative");
}
```

`if`、`else if` 和 `while` 都必须用一对圆括号包住**整个条件**。条件必须是 `bool`；非布尔条件在检查期报错。括号不改变运算符优先级、短路或求值次数。

**迁移旧代码**：将 `if ready { ... }` 改成 `if (ready) { ... }`。只给部分表达式加括号也不行，例如 `while (a) && (b) { ... }` 应改成 `while ((a) && (b)) { ... }`。解析器用 `E_CONDITION_PARENS` 标出需要包裹的表达式。`wang format` 不会自动修复无效语法。`for` 区间和 `match` 守卫的原有写法不变。

### 6.4 `while` 循环

```wang
var i: int = 0;
while (i < 10) {
    i += 1;
}
```

### 6.5 `for` 区间循环

唯一的 `for` 形态：`for 变量 in 起始..结束 { ... }`，区间**左闭右开**。

```wang
var sum: int = 0;
for i in 0..5 {
    sum += i;
}
// sum = 0+1+2+3+4 = 10
```

- 起点和终点按顺序各求值一次，即使循环体不会运行。按边界的共同整数类型比较，包括无符号高位；循环变量仅在循环体中可见。
- **没有** for-each，也不支持 `for x in list`。遍历 List / 数组用索引区间：`for i in 0..xs.len()`。
- 下标 `xs[i]` 适用于数组与 `List<T>`（读 / 写均可）；`Map` 用 `get` / `set` 方法。 读取按接收者、索引顺序各求值一次，具体数组与列表保留各自的[类型与索引计划](checked-sequence-execution.md)。

### 6.6 `break` / `continue` / `return`

```wang
for i in 0..10 {
    if (i == 3) { continue; }
    if (i == 8) { break; }
    sum += i;
}

fn identity(x: int) -> int {
    return x;
}
```

- `return;` 无返回值；`return expr;` 返回表达式。
- 声明了返回类型的函数必须经由 `return` 给出值。
- 无注解、非泛型的普通同步模块函数还可按确定的布尔分支证明必返。例如 `if (true) { return 7; }` 和 `while (true) { return 7; }` 不需要补占位返回。只推断布尔字面量、`!` 和从左到右可确定的 `&&`、`||`；未执行的分支仍检查字段、类型及匹配完整性。
- 以循环证明必返时，必须能确定进入且首轮所有可达路径都返回值。`break` 只退出本层循环，不是返回；这项补充证明不依赖可达的 `continue`、再次迭代、条件未知的 `while` 或 `for` 范围。

### 6.7 裸块

`{ ... }` 可作为独立语句块，内部绑定不泄漏到外层：

```wang
{
    let t = 1;
    Io.Println(t);
}
```

## 7. 表达式

### 7.1 字面量与变量

整数、浮点、布尔、字符串、数组字面量；标识符引用局部 / 全局 / 函数名。

### 7.2 一元运算

`-` 取负，`!` 逻辑非：

```wang
let a = -5;
let b = !true;
```

### 7.3 二元运算

算术 `+ - * / %`；相等 `== !=`；比较 `< <= > >=`；逻辑 `&& ||`。

- 整数与浮点不能直接混算，需显式转换；有符号与无符号不能直接混算（检查期报错并提示加 cast）。
- `bool` 可以用 `as` 显式转换为有符号或无符号整数：`false` 为 0，`true` 为 1，保留目标整数类型。布尔值不隐式转换为整数，也不能直接转换为浮点数。
- `int` / `int64` 的加、减、乘和取负按 64 位补码回绕，比较不经浮点转换。整数除法向零截断，非零余数与被除数同号。最小值 `-9223372036854775808` 除以 `-1` 回绕为最小值，余数为 0。除数为 0 时，除法与取余都报运行期错误 `division by zero`。
- `+` 可用于字符串拼接。

### 7.4 调用、字段、索引

```wang
let s = greet("wang");        // 函数调用
let px = p.x;                 // 字段访问
let first = xs[0];           // 索引
```

链式后缀调用按从左到右结合：`xs.get(0).to_string()`。

### 7.5 数组与结构体字面量

```wang
let nums = [1, 2, 3];
let p = new Point { x: 1.0, y: 2.0 };
let q = new alias.Vec2 { x: 0.0, y: 0.0 };   // 带模块前缀
```

字面量条目之间用逗号 `,` 分隔。

没有类型标注时，数值字面量在元素类型确定后一起校验及转换。纯数字字面量中有浮点时为 `[float64]`；纯整数字面量按能容纳所有元素的默认整数宽度选 `[int32]` 或 `[int64]`。已定型元素按已有赋值规则给出上下文。例如 `let n: int8 = 1; let xs = [126, n];` 推断为 `[int8]`，而 `[128, n]` 在检查期报错。`[1, true]` 同样拒绝。需要固定元素类型时显式标注：`let xs: [float64] = [1, 2, 3];`。这不改变数组或 List 的底层存储布局。

### 7.6 类型转换 `as` `[implemented]`

> 状态：`[implemented]`（解释器 / AOT / Wasm 实测）。`parser.rs` 在 `parse_unary` 末尾循环消费 `as Type`，生成 `ExprKind::Cast`；检查器用 `castable` 校验，解释器 `cast_value` 执行。

```wang
let f = 7 as float64;      // 7.0
let i = 3.9 as int;    // 3
```

支持数值互转以及 `bool` 与整数之间的转换；不允许无定义的类型组合，检查期报错。AOT 与 Wasm 使用同一条 Cast 分派，输出与解释器一致。

已定型数值的显式 `as float32` 按 IEEE-754 binary32 单次舍入（就近、平局取偶），再进行外层隐式 `float64` 提升。即使函数声明返回 `float64`，`return x as float32;` 也不会跳过收窄。转换整数时使用原有的有符号或无符号整数，不先经过 `float64`。支持次正规数、带符号零及溢出到无穷；NaN 载荷不作承诺。本项已在 Windows 源码 VM、`.wanglib` VM 和独立 PE 实测，不扩展 `any` 转换或隐式浮点运算的契约。

`any` 的下转必须用 `as`，并且只能使用所选后端支持的转换。解释器会校验有运行时类型信息的转换；需要已擦除载荷类型的通道转换在普通检查时就拒绝。上转为 `any` 不需要 `as`，直接赋值即可。

```wang
let boxed: any = 42;
let n = boxed as int;        // ok
// let s = boxed as string;  // runtime error: cannot cast ...
```


### 7.7 模式匹配表达式 `match` [partial · Windows 双端已验]

```wang
enum EnumStatus { Pending = 1, Shipped = 2 }

fn action(state: Status, attempts: int) -> string {
    return match (state) {
        Status.Pending if (attempts > 2) => "review",
        Status.Pending => "retry",
        Status.Shipped => "track",
    };
}
```

只求值一次 `state`。按源码顺序尝试模式，匹配后才计算可选的布尔守卫；守卫为假继续向下。只计算命中分支的结果，所有分支都要通过类型检查，结果须能赋给同一个非 `void` 类型。普通调用 `match(n)` 和名为 `match` 的局部变量保持原义。

- 枚举或布尔值要列全无守卫分支，或使用 `_` 兜底。新增成员后遗漏的分支由 `E_MATCH_MISSING` 列明；已有无守卫模式完全覆盖的重复分支报 `E_MATCH_UNREACHABLE`。守卫不计入穷尽覆盖。
- 整数和字符串可按字面量匹配，必须兜底。动态表达式请放到守卫中；函数调用、插值字符串和变量不能作为常量模式。
- 数组、`List<T>`、`ReadOnlyList<T>` 支持 `[]`、`[1, _, 3]`、`[1, .., 3]` 和嵌套模式。先判长度再读取元素；`_` 匹配一个元素，`..` 匹配任意多个元素（包括零个），每层最多一个，不复制中间切片。可用 `_` 或 `[..]` 兜底，也能用 `[]` 加 `[_, ..]` 覆盖全部长度。复杂组合若无法静态证明覆盖，请显式兜底。
- 元素类型确切为 `bool` 的数组、`List<bool>` 或 `ReadOnlyList<bool>`，可以用无守卫的 `[]`、`[true, ..]`、`[false, ..]` 覆盖全部取值：空模式覆盖长度 0，两个首元素模式一起覆盖所有非空序列。守卫不计入覆盖；这条规则不推导嵌套模式、尾元素或其它位置的组合。
- 可选值的 `Option.Some(name)` 与结果的 `Result.Ok(name)`、`Result.Error(name)` 模式绑定当前分支的只读标量，其类型取对应臂的载荷；私有载荷枚举的具名载荷绑定另见 §4.7；其余模式不支持绑定新变量。Windows VM 与 Cranelift 已用[共用匹配计划](checked-match-execution.md)对照；其他执行路径和移动宿主仍待单独验收。不引入额外内置包。native 保留所有候选分支可达的函数，不在编译时执行守卫。

普通同步标量函数中，以无守卫 `_` 结尾的整型或布尔 `match`，在所有结果类型都与受检标量执行兼容时可运行于[私有寄存器程序](scalar-register-vm.md)。其他匹配仍使用原执行路径，语言求值规则不变。

完整示例见 [订单分派](../examples/DispatchMatch.wang)。

### 7.8 可选标量 `Option<P>` [partial]

```wang
fn ready(known: bool, enabled: bool) -> Option<bool> {
    if (known) { return Option.Some(enabled); }
    return Option.None();
}

fn label(value: Option<bool>) -> string {
    return match (value) {
        Option.Some(enabled) if (enabled) => "on",
        Option.Some(_) => "off",
        Option.None() => "unknown",
    };
}
```

载荷支持 `bool` 和有符号/无符号 8、16、32、64 位整数（如 `Option<byte>`、`Option<int64>` 和 `Option<uint64>`）。`Option.None()` 与存在但为零/false 的值不同，可用同型的 `==` / `!=` 和穷尽匹配区分。不需要导入，不把缺失解释成 `false`、`void` 或空指针。标量载荷只在命中的 `Some` 分支的守卫和结果内可读，名字不能遮盖已有局部或参数；`_` 忽略载荷。守卫不计入覆盖。

`let x: Option<uint32> = Option.None();` 等显式上下文指定载荷类型；普通函数的形参、返回类型也提供上下文。无外部类型标注的 `match` 中，若其它分支独立确认了同一个确切的标量 `Option<P>`，内置无参 `Option.None()` 分支采用该类型，不受分支顺序影响。不混合不同载荷，也不改变同名的普通调用。若仍无上下文（例如仅含 `None()` 分支或单独绑定 `None()`），保留 `Option<bool>` 默认；`Some(value)` 推断受支持的标量，未注解整数按 int32 检查。

除下文明确支持的普通类字段外，本切片只支持显式初始化的局部值和普通同步 Wang 函数的参数与返回值。VM 内联存放描述、载荷和判别状态，不分配 Optional 堆对象。既有 32 位及以下的 Option 在原生端仍用一个 8 字节内部调用槽（`Option<bool>` 的 0/2/3 编码不变）；`Option<int64>` 和 `Option<uint64>` 都不占用任何载荷位，用独立的存在标记，Windows x64 原生内部复用 128 位寄存器载体。两者都不是外部 ABI 或紧密数组布局。全局、未明确支持的字段、集合、`any`、泛型擦除、异步/任务与 FFI 均不接受此类型；宽载体也不可用于未特化的泛型函数体。嵌套或任意载荷的 Optional 与 Channel 缺失结果迁移仍未实现。

普通非泛型 `class` 的直接字段可显式保存 `Option<bool>`、`Option<int32>` 或 `Option<uint32>`。构造时必须写出类型匹配的值；`Option.None()` 与 `Option.Some(false)` 或 `Option.Some(0)` 不同。读取和普通字段赋值保留完整的单槽标签与载荷；`Reflect.New` 和 `Reflect.FieldSet` 不会为该字段填默认值或绕过类型。当前 `.wanglib` 为 `WANGWBC1` WBC 容器（不保存源码/活对象；旧 ABI 2 源码归档重检已移除）；热状态迁移、值结构字段及浮点、其他整数宽度和引用型载荷仍不支持此字段规则。普通类或接口引用字段的反射赋值也不能绕过非空与名义类型检查。在 VM 中，动态写入要求实际值属于该字段声明的类，或实现该确切接口；Windows 原生只保留已检查的具体接收者和字面字段路径。

普通同步的 `Option<float32>` / `Option<float64>` 也可传递采样值；例如物理查询没有采样时返回 `None`，采样结果为零、负零或 NaN 时返回 `Some`。它们分别复用已有 32 位载荷加标签、64 位载荷加独立标签的内部载体，匹配后恢复原宽度和受支持的位表示，不改变 `Math.Float32ToBits` / `Math.Float64ToBits` 的现行 NaN 规范化。两个 `None` 相等，`None` 与 `Some` 不相等；两个 `Some` 按已有浮点相等规则比较（正负零相等，NaN 与自身不相等）。需要明确宽度时，用类型上下文或先生成已标注宽度的浮点值。此切片不拓宽 `Result`、存储、引用权限、泛型擦除、任务或外部 ABI。

唯一引用切片是 `Weak<int64>.Upgrade()` 返回的 `Option<rc<int64>>`，存活与过期必须用 `Some` / `None` 区分；不能恢复为裸句柄。它在 Windows x64 的私有调用槽内复用一次保留的 Rc 句柄，缺失另用空槽，不新增包装分配。它仅用于不可变局部和可证明的直接同步函数；不支持用户构造 `Some`、比较或动态/宿主/跨线程边界。

普通同步标量 `Option<P>`（`bool`、定宽有/无符号整数、`float32`/`float64`）现提供不分配堆对象的组合子：

```wang
let present: Option<int32> = Option.Some(41);
let mapped = Option.Map(present, double);   // fn double(v: int32) -> int32
let kept = Option.AndThen(mapped, halve);   // fn halve(v: int32) -> Option<int32>
let value = Option.UnwrapOr(kept, 0);
let fallback = Option.OrElse(Option.None(), default_option); // fn default_option() -> Option<int32>
```

- `Option.IsSome(value)` / `Option.IsNone(value)` 返回 `bool`，不调用回调。
- `Option.UnwrapOr(value, fallback)` 在 `Some` 时返回标量载荷，否则返回同型回退值；回退表达式按普通调用实参规则 eager 求值（先 receiver 后 fallback），不因 `Some` 跳过副作用；需要惰性回退时使用 `Option.OrElse`。
- `Option.Map(value, callback)` 仅在 `Some` 时调用一个具名同步函数引用，把标量载荷映射为另一种受支持标量并返回同输出载荷的 `Option`；`None` 不调用回调。
- `Option.AndThen(value, callback)` 仅在 `Some` 时调用一个具名函数引用，回调返回新的标量 `Option`，`None` 原样短路。
- `Option.OrElse(value, callback)` 在 `Some` 时原样返回可选值；`None` 时才调用无参具名函数引用以产生同布局 `Option`。
- `Option.Filter(value, callback)` 仅在 `Some` 时调用一个接收标量载荷、返回 `bool` 的具名函数引用；谓词为真保留原 `Some`（同一载荷），为假返回 `None`，输入为 `None` 时不调用回调。

回调只接受具名同步函数引用，不接受匿名闭包或动态函数值；载荷仍限制为受支持标量，不接受 `string`、`bytes`、容器、引用、泛型或任务载荷。组合子在 VM、WBC 与 native AOT 走同一份受检 IR，不增加堆包装；非法操作数、错误参数个数、非 `Option` 回调返回或布局不一致在检查期拒绝。见[组合子回归](../tests/OptionCombinators.test.wang)与[检查期正反例](../crates/wang-core/tests/option_combinators.rs)。

### 7.9 可恢复的标量结果 `Result<Ok, Err>` [partial]

```wang
fn checked(value: int32) -> Result<int32, int32> {
    if (value < 0) { return Result.Error(value); }
    return Result.Ok(value);
}

fn read(value: Result<int32, int32>) -> int32 {
    return match (value) {
        Result.Ok(number) => number,
        Result.Error(code) => code,
    };
}
```

`Result.Ok(0)` 与 `Result.Error(0)` 不相等。内建错误臂的构造器与模式名是 `Result.Error`；旧名 `Result.Err` 已移除，检查期报 `E_RESULT_ERR_REMOVED`，不影响用户自定义同名枚举的 `Error` / `Err` 变体，也不改变内部标签位、布局或 C ABI。Ok 和 Error 可分别指定受支持的标量（例如 `Result<int8, uint32>`）；匹配按当前变体的类型恢复载荷，不丢失对应范围。必须区分两个无守卫变体，或显式使用通配。没有类型上下文时构造器仍默认 `Result<int32, int32>`。与 Optional 一样，命中分支后才绑定载荷，该名字不可遮盖已有局部或参数。

32 位及以下的 Option 和 Result 采用同一规则：低位为当前臂的原始载荷，未占用的位清零，判别位紧邻最宽载荷之上。既有 `Result<int32, int32>` 仍用第 32 位区分成功与失败，Cranelift 仍用一个内部 I64 槽。

Ok 和 Error 可独立选用 `bool` 或有符号/无符号 8、16、32、64 位整数。任一臂是 64 位时，VM 内联存放载荷和独立判别状态；Windows x64 原生复用宽 Option 的内部 128 位载体，不保留任何特殊值、不分配 Result 堆对象。两臂都可以是 64 位，如 `Result<int64, uint64>`。所有 Result 都不改变 C/宿主 ABI，不接受全局、字段、集合、擦除、异步、任务与外部签名；宽载体也不可用于未特化的泛型函数体。此切片不是通用 `Result<T,E>`，也不改变现有标准库的错误信封。

另支持一个明确的数值布局 `Result<float32, int32>`：`Ok` 手中是原宽度的 binary32 数值，`Err` 仍是有符号 32 位错误码。先比较变体，再比较该变体的值：`Ok(+0)` 和 `Ok(-0)` 相等但保留各自的位型，`Ok(NaN)` 与自身不相等，`Ok(0)` 与 `Err(0)` 不相等。此布局复用 32 位载荷加标签的内部载体；其他浮点 `Result` 组合及原有的存储、擦除、任务、ABI、拥有者临时借用限制不变。

`let value = Result.Try(input);`（也可用局部 `var`）在返回内联 Result 的非泛型同步函数中显式传播错误，并且只求值 `input` 一次。用于局部变量时必须是整个初始化式，`Ok` 绑定原有载荷类型；声明类型时必须完全相同。`Error` 臂保留原来的错误载荷，以当前函数的返回布局重新编码，然后像普通 `return` 一样清理作用域并返回。输入和返回的错误类型必须相同，成功类型可不同；窄错误可跨打包和宽布局传播，例如 `Result<int32, int32>` → `Result<int64, int32>`；64 位错误保持原符号和完整位宽。

```wang
fn double_digit(input: Result<int8, uint16>) -> Result<uint32, uint16> {
    let digit = Result.Try(input);
    return Result.Ok((digit as uint32) * 2);
}
```

也可以直接写 `return Result.Ok(Result.Try(input));`。两条分支都退出当前函数并清理局部变量；`Ok` 按返回类型编码，可以保持原类型，或用通常的同符号整数无损拓宽，例如 `int8` 到 `int32`。错误臂仍必须是完全相同的类型。支持后缀 `?` 作为 `Result.Try(expr)` 的语法糖，但同样只允许整个局部初始化式或 `return Result.Ok(...)` 的直接载荷；不支持普通调用实参中的传播、其他表达式嵌套、隐式错误类型转换、异步函数或已检查的任务清理/挂起路径。导入同名模块时，其 `Result.Try` 仍是普通限定调用。

如果 `Result.Try` 的输入直接调用普通 Wang 函数，且能证明被调用方只读取整数 `rc` / `arc` 的标量值，内联 `Rc.New`、`Arc.New` 或局部句柄的 `Clone()` 临时值会在该调用结束时释放，再走 Ok 或 Error 分支。无法证明临时借用时会报 `E_RESULT_TEMP_BORROW`；如果被调用方只借用句柄，可先把它绑定到局部变量，按原有作用域管理。此规则不扩大普通调用、外部调用或逃逸句柄的所有权保证。

## 8. 运算符优先级

按解析爬升顺序，由低到高：

| 优先级（低 → 高） | 运算符 | 说明 |
|---|---|---|
| 1 | `\|\|` | 逻辑或 |
| 2 | `&&` | 逻辑与 |
| 3 | `==` `!=` | 相等 / 不等 |
| 4 | `<` `<=` `>` `>=` | 比较 |
| 5 | `+` `-` | 加减 / 字符串拼接 |
| 6 | `*` `/` `%` | 乘除取模 |
| 7 | `-` `!`（一元） | 取负 / 逻辑非 |
| 8 | 后缀 `()` `.` `[]` | 调用 / 字段 / 索引 |

区间 `..` 在 `||` 之上单独一层解析，目前只用于 `for` 区间。

```wang
// 等价于 ((a + (b * c)) > 0) && !flag
if (a + b * c > 0 && !flag) {
}
```

## 9. 模块与 import

### 9.1 文件导入

```wang
import "helper.wang" as h;      // 指定别名
import "utils.wang";            // 缺省别名 = 文件 stem（utils）
```

- 路径相对**当前文件所在目录**解析。
- 缺省别名取文件名 stem；别名必须是合法标识符。
- 重复别名报 `duplicate import alias`。
- **`import` 必须以 `;` 结尾**。

### 9.2 包导入

```wang
import mylib;
```

- 包名在当前包 `wang.toml` 的 `[dependencies]` 中声明；未声明报 `` package `x` is not declared in wang.toml [dependencies] ``。
- 装载的是依赖包自己 `wang.toml` 的 `package.entry` 文件（库包必须把 entry 指到 `src/lib.wang`）。机制详见 [`./packages.md`](./packages.md)。

### 9.3 跨模块使用

```wang
import "helper.wang" as h;

fn main() {
    Io.Println(h.double(6));
    let p = new h.Point { x: 1.0, y: 2.0 };
}
```

## 10. 程序入口

- 入口函数为 `fn main()`，两种合法签名：
  - `fn main()`：无参数。
  - `fn main(args: [string])`：接收命令行参数（`wang run -- arg1 arg2` 传入，运行期经 `Os.Args()` 可取）。
- 解释器 `Vm::run` 返回 int 退出码；`main` 签名不合法时报 `` `main` must take zero parameters or one `[string]` parameter ``；入口模块找不到 `main` 时报 `` no `fn main()` found in the entry module ``。

```wang
fn main(args: [string]) {
    Io.Println("argc={args.len()}");
}
```

## 11. 注解与反射

类、字段、函数和全局的注解可在运行期通过 `Reflect` 查询。 `Reflect.New` 只构造每个字段都有有效默认值的具体类。需要显式初始化的字段不会填入 `void` 或机器零；已知类名报 `E_REFLECT_INIT_REQUIRED`，VM 的动态类名在构造前校验。值结构不进入对象反射表；查询字段偏移、大小或对齐请使用 §18 的 `wang layout`，不要用 `Reflect.New` 构造值结构。

| 函数 | 用途 |
|---|---|
| `Reflect.TypeOf(value)` | 返回值的运行时类型名（字符串） |
| `Reflect.Kind(target)` | 返回目标种类：`type` / `method` / 其他 |
| `Reflect.Fields(target)` | 返回类型字段名数组 |
| `Reflect.FieldType(target, field)` | 返回指定字段的类型名 |
| `Reflect.Annotations(target)` | 返回目标挂的注解名数组 |
| `Reflect.Has(target, anno)` | 是否存在某注解（bool） |
| `Reflect.Get(target, anno, key)` | 取注解命名参数的值（字符串）；`"value"` 回退到首个位置参数 |

> 源码另提供 `Reflect.FieldAnnotations(target, field)` 与 `Reflect.FieldGet(target, field, anno, key)`，用于字段级注解查询，示例见 `examples/Class.wang`。

目标可以使用名称或检查器完整键，未限定时按类型、函数（含方法）、全局变量查找；`type:`、`fn:`、`global:` 限定种类，例如 `fn:Account.describe`。重复同名注解按声明顺序列出，取参数时只查第一个。`"value"` 优先使用同名参数，否则取首个位置参数；`"+001"` 与 `"1"` 都表示第二个位置参数。字段与注解列表可以独立修改，后续查询不受影响。示例：[reflection_schema.wang](../examples/ReflectionSchema.wang)。

`Reflect.Kind`、`Reflect.Annotations`、`Reflect.Has`、`Reflect.Get` 先确定声明，再看注解。两个模块都声明了 `Cell` 时，`"Cell"` 和 `"type:Cell"` 都有歧义；即使只有一个类带目标注解，也不会选它或改查同名函数。字面量在首参报 `E_REFLECT_AMBIGUOUS_TYPE`，计算得到的名称在各实参依次求值一次后判定。请使用名称唯一的类；要查同名函数或全局变量时，仍可显式写 `fn:Cell` 或 `global:Cell`。参见[声明元数据示例](../tests/fixtures/ClassMetadata.wang)。

字段查询 `Reflect.Fields`、`Reflect.FieldType`、`Reflect.FieldAnnotations`、`Reflect.FieldGet` 先确定类，再查字段。两个模块若各有一个 `Cell`，`"Cell"` 和 `"type:Cell"` 都有歧义；即使只有一个类含有该字段，也不能按导入顺序选一个。字面量在首参报 `E_REFLECT_AMBIGUOUS_TYPE`，动态名在实参按顺序求值后报错。未知目标仍返回空数组或空串。请改用名称唯一的类，例如[字段元数据示例](../tests/fixtures/FieldMetadata.wang)中的 `Summary`。检查器完整键只在本次检查图内有效，不应存档。`FieldType` 结果用于显示，不是类型身份。

反射目标名约定：类型用类型名（如 `"Player"`）；方法用 `"Class.method"`（如 `"Player.heal"`）。

```wang
@component(priority = 10)
class Player {
    name: string;
    hp: int;
}

fn main() {
    Io.Println(Reflect.Kind("Player"));              // type
    Io.Println(Reflect.Get("Player", "component", "priority"));
    Io.Println(Reflect.Has("Player", "component")); // true
}
```

### 静态派生：只读字符串相等

Win64 MSVC 的本地独立 Server 原生构建中，具体本地类的 `@Equals` 可比较直接声明的 `readonly Label: string;` 字段。通过 `new` 初始化；比较的是完整 UTF-8 字节，不正规化、不忽略大小写，内嵌 NUL 之后的字节也参与比较。原有布尔和整数比较不变；同签名手写 `fn Equals(other: Class) -> bool` 优先。可写字符串槽、可选字符串、容器及类引用仍不生成比较。不更改 `==`、`@Default`、VM、归档或客户端热更。

### 静态派生：只读字符串文本格式

同一 Win64 MSVC 独立 Server AOT 构建中，`@ToString(type = text)` 也支持直接声明的 `readonly Label: string;`。按字段声明顺序插入完整文本，保留 UTF-8、空串和内嵌 NUL，不转义、不正规化；这是便于查看的文本，不是 JSON。同签名手写 `fn ToString() -> string` 优先。可写或可选字符串、容器及类引用仍不参与生成；`@ToString(type = json)` 仍不接受字符串字段。不会启用 VM、归档或客户端热更。

## 12. 协程 `wang func` `[implemented]`（基础）

> 状态：`[implemented]`（基础；截至 2026-12-07 构建实测）。
> 探测命令：`target\debug\wang.exe run examples\Coroutine.wang`；最小探针 `wang func worker("hi");` 实测输出 `coro hi`，主流程继续执行。

语法：`wang 函数名(实参...);` 或 `wang func 函数名(实参...);`，在独立执行流中启动自由函数。`func` 是可选的上下文标记；`wang func(实参...);` 调用名为 `func` 的函数。`go` 是普通标识符，不能用 `go work();` 启动协程。

```wang
fn worker(msg: string) {
    Io.Println("coro {msg}");
}

fn main() {
    wang func worker("hi");
    Io.Println("main continues");
}
```

边界与已知约束：

- 实现分两套调度：
  - native：可增长的工作线程池（M:N），`wang func` 只提交任务，任务数可大于 worker 数；每个任务新建独立 `Vm`，主流程退出前等待全部任务。初始 worker 数取 `available_parallelism()`，至少 1；协程在 `Task.Join` 阻塞时按需扩容，上限 1024。
  - wasm32：单线程协作式任务队列，`wang func` 只入队；`Time.SleepMs`、`Thread.YieldNow()` 与程序退出时排空队列，任务按 FIFO 运行到完成，不抢占、不并行。
- **native 不保证调度顺序**：协程与主流程、协程彼此之间的输出顺序取决于 worker 调度；`examples/Coroutine.wang` 中两个 worker 的 tick 可能交错。wasm 下顺序固定为入队顺序。
- **执行模型是运行到完成**：`Time.SleepMs` 等阻塞宿主调用会占住一个 worker，直到调用返回；当前没有栈切换、抢占或通用阻塞感知扩容。`Task.Join` 是唯一会主动扩容的阻塞点。
- worker 内 panic 会被捕获并打印 `[wang] a coroutine panicked`，不会击穿主进程；协程失败诊断写 stderr，不回传主 VM。
- 等待 native 协程结束由调度器 `pending` 归零控制；程序退出会等待全部协程。wasm 下在协作让出点或退出时按顺序执行完队列。
- 实参在调用者内从左到右各求值一次。仅支持 Wang 代码内的自由函数；`extern fn`、方法和内置目标在检查期拒绝。匿名 `wang func() { ... }()` 依赖闭包，当前未支持。
- 不开放裸线程创建：没有 `thread.create` / `thread.spawn`；用户只通过 `wang func` 创建逻辑协程。
- 线程信息命名空间：`Thread.Id()`（native 返回调度器 worker id，主线程 1、worker 从 2 起；wasm 恒为 0）、`Thread.AvailableParallelism()`（native 返回池大小；wasm 恒为 1）、`Thread.YieldNow()`（wasm 触发协作让出）。`examples/Thread.wang` 与 `examples/Mn.wang` 可跑。

### 12.1 Channel、Task 与协作取消 `[implemented]`（解释器 / wasm）

API 方向是 Kotlin 风格：用工厂函数创建、用方法操作，不暴露底层线程或队列对象。

```wang
fn worker(ch: Channel<int>) {
    ch.send(41);
}

fn main() {
    let ch: Channel<int> = Channel.Create(1);
    let task: Task = Task.Launch(worker, ch);
    let value = ch.receive();
    let completed = Task.Join();
    Io.Println("{value} {completed}");
}
```

**Channel<T>**

| 成员 | 语义 |
|---|---|
| `Channel.Create(capacity)` / `Channel.Buffered(capacity)` | 有界通道，容量至少 1 |
| `Channel.Unlimited()` | 近似无界（容量 1,000,000） |
| `Channel.Rendezvous()` | 当前按容量 1 实现，不是严格同步交接 |
| `send(v)` / `sendBlocking(v)` | 队列满时阻塞，直到可写或被取消 |
| `TrySend(v) -> bool` | 不等待空位；成功时恰好入队一次并返回 `true`；已满或已关闭时返回 `false`，不改变队列 |
| `receive()` / `recv()` | 队列空时阻塞；关闭且空时报错 |
| `tryReceive()` / `tryRecv()` | 不阻塞；无数据返回 `void` |
| `receiveOr(fallback)` | 无数据时返回默认值 |
| `close()` | 关闭发送端；已关闭仍可读完剩余值 |
| `isClosed()` / `isClosedForSend()` / `isClosedForReceive()` | 关闭状态 |
| `Len()` / `size()` / `capacity()` | 当前长度与容量 |
| `Channel.Select([left, right])` | 同一种整数负载的两个通道；并列时返回首个就绪下标，不消费。关闭视为就绪。普通根线程和受检 `Task.LaunchFallible` 允许同步等待；其他 worker 不等待、返回 `-1` |

通道可跨协程传参，也可放进 `[Channel<int>]` 数组。负载支持标量、字符串、数组，以及 `Channel` / `Task` / `CancellationToken` 句柄；普通 `class`、`Map`、`Set` 仍不能跨协程传递。

`Channel<T>` 的载荷类型由检查器确定，不会随运行时句柄保留。相同 `T` 的别名和转为 `any` 都不复制通道；若还需要按 `T` 收发，请保留原来的类型化别名。不能从 `any` 或未解析的泛型中恢复 `Channel<T>`，也不能通过包含通道的数组、只读视图或所有权包装间接恢复。普通检查会在擦除的操作数上报 `E_CHANNEL_ERASURE`，运行与归档加载同样拒绝。

**Task**

| 成员 | 语义 |
|---|---|
| `Task.Launch(fn, args...)` | 启动一个任务，返回 `Task` |
| `Task.LaunchWith(token, fn, args...)` | 绑定取消令牌后启动 |
| `Task.LaunchScoped(fn, args...)` | 显式挂到当前有句柄的任务；顶层和 `wang func` 中形成新的任务树 |
| `Task.LaunchFallible(fn, args...)` | 同样挂接；指定的同步调用闭包可捕获语言 `Panic(string)`、断言失败、已检查的数值错误和索引读取越界 |
| `Task.LaunchResumable(fn, args...)` | [实验] 挂接当前有句柄的任务，使用固定帧休眠等待，不占 worker；见 [非阻塞 Task Join](resumable-task-join.md) |
| `Task.AfterMs(ms)` | [实验] Windows x64 MSVC 下用单调时钟建立可取消的定时任务；接收受检 `int32` 表达式，范围 0–60,000。原生用 `wang build --no-plugins`，见 [受检定时任务](resumable-task-join.md#受检定时任务) |
| `Task.DeadlineFailureCode(task)` | [实验] 返回本定时任务的 `int32` 失败原因：0 无，1 时长越界，2 容量耗尽，3 服务不可用 |
| `cancel() -> bool` | 只请求取消该任务，不取消共享令牌；已结束或已请求取消返回 `false` |
| `join()` / `await() -> bool` | 等待终态；已记录为完成 `true`，取消或失败 `false` |
| `isDone()` | 已结束 |
| `isCompleted()` | 终态被记录为完成，未取消且未记录失败；普通任务的当前限制见下 |
| `isCancelled()` | 正在运行时有取消请求；结束后返回保存的结果 |
| `isFailed()` | 终态被记录为失败；不是取消 |

**CancellationToken**

`Cancel.Token()` / `Cancellation.Token()` 创建令牌；`cancel()` 置位，`isCancelled()` 查询，`throwIfCancelled()` 在已取消时抛错。多个任务可以共享同一个令牌，一次取消通知所有仍在运行的绑定任务。任务结束时冻结结果，之后的令牌取消不会改变 Join 或状态查询。

**任务树**

- 父任务结束时同时等待显式挂接子任务及其后代；普通 `Task.Launch` 和 `Task.LaunchWith` 仍不挂接。
- 取消父任务会被挂接后代在检查点观察到。取消子任务会让树根最终的 `Join` 返回 `false`，但不主动取消兄弟任务。
- 自己或后代对祖先调用 `Join` 会立即返回 `false`，不改变任何任务状态。任意相互等待环、未捕获错误的统一传播和抢占未纳入此契约。
- `Task.LaunchScoped` 接受一个具名、同步、非泛型、返回 `void` 的 Wang 函数，目前最多四个实参。

**显式任务失败**

`Task.LaunchFallible` 只接收闭合的同步 Wang 自由函数调用图。检查器拒绝不能证明返回清理的 FFI、动态分发、回调以及不受支持的所有权临时值。显式 `Panic(string)`、`Assert` / `AssertEq` / `AssertNe` 失败、整数除零（含取余和复合赋值）、有序浮点比较遇到 NaN 和已检查的索引读取越界进入此失败路径：当前任务停止继续求值，输出一条原始消息，清理受支持的局部值并发布失败。从父任务看到 `Join() == false` 和 `IsFailed() == true`，兄弟任务不被取消。断言参数从左到右各执行一次；若前一参数先失败，只记录该失败，不再计算后面的参数或断言。任务外和未通过任何受检失败证明的调用保留原断言路径；可恢复任务仍不接受断言，外部异常仍不在范围内。

**受检叶任务** `[partial]`

在 Windows x64 MSVC 的源代码 VM 和默认自链接原生程序中，`Task.Launch(worker)` 和 `Task.LaunchScoped(worker)` 都可为一个具名、无实参、同步且返回 `void` 的受检叶函数发布失败。只证明直接 `Panic`（固定文本）或 `Assert`（受检布尔值），以及简单局部值、词法分支、返回和局部整数 Arc 的清理。不包括调用其他函数、跨任务操作或外部异常。失败只报告一次，在发布终态前清理已初始化的值，之后 `Join()` 为 `false`、`IsFailed()` 为 `true`。

启动方式仍决定挂接：`Task.Launch` 不挂接，失败不改变父任务的终态；`Task.LaunchScoped` 保持挂接，父任务等子树完成并记录失败，但不会因此取消兄弟任务。父任务仍可主动取消挂接后代；如果作用域已记录失败，最终失败优先于取消。

证明绑定到具体的启动位置，不扩展到函数别名或普通直接调用。未通过证明的启动仍走旧路径：源代码 VM 可能记录错误却把 Task 标为完成，独立原生程序可能在调用方观测终态前退出。显式 Win64 宿主链接不支持这些受检调用；其他平台保留原行为。`Task.LaunchFallible` 仍提供更宽的受检同步闭包，并在检查期拒绝不能证明的调用。见[不挂接验证](../openspec/changes/recover-checked-ordinary-task-leaves/verification.md)、[挂接验证](../openspec/changes/recover-checked-scoped-task-leaves/verification.md)与[剩余统一计划](../openspec/changes/plan-checked-task-terminal-failure/design.md)。

**取消语义**

- 协作式取消：worker VM 在执行语句、`while` / `for` 循环、阻塞的 `Channel.send` / `receive` 时检查取消标志；不抢占、不强制终止任意指令。
- 纯计算且没有任何语句边界的死循环无法被立即打断；在循环体里放 `Time.SleepMs(1)` 或任意语句即可获得检查点。
- 被取消的任务不打印协程失败日志；`join()` 返回 `false`。
- wasm 单线程：`join()` 会先排空协作队列；若任务仍无法推进则报“would block”，不会卡死浏览器。`receive()` 在无数据且无可运行协程时同样报错，而不是死等。

**边界**

- `Task.Launch` 接受模块级函数引用；匿名闭包尚未支持。
- native 的 `join()` 会占用当前 worker；在并行度为 1 的池里，协程 join 自己启动的另一个协程会死锁。主流程 join 不受影响。
- Channel registry 目前不自动回收；长期运行且频繁创建通道的进程应复用/关闭通道，后续提供显式释放或容量上限，不依赖 GC。
- Cranelift `build-bin` 已原生 lowering `Channel` / `Task` / `Cancellation` 与 `Task.Launch`（见 [`aot-cranelift.md`](aot-cranelift.md)）。不支持的语言构造必须报错，不能通过 VM 回退掩盖。

## 13. 异步 async/await

> 状态：`[implemented]`（截至 2026-12-06 构建实测：语法 + 确定性求值）。
> 规格：[`../openspec/specs/async-await/spec.md`](../openspec/specs/async-await/spec.md)。

### 13.1 可用形态

- `async fn`：顶层异步函数，也可作为类内方法（见 `examples/Async.wang` 的 `Player.load`）。
- `await expr`：异步求值表达式，可嵌套；`await` 的返回值可像普通表达式一样参与后续计算。
- `async fn main`：入口函数同样可以是 async。

有返回值的顶层 `async fn` 必须直接调用。比如 `async fn score(n:int32) -> int32 { return n; }` 可以写 `let value = score(7);`。不能把 `score` 保存成普通函数值或传给 `Task.Launch`、`Task.LaunchWith`，也不能写 `wang func score(7);`。这些入口无法保留异步结果，检查器会在目标处报 `E_ASYNC_RESULT_ERASURE`。若本意是同步回调，请改用 `fn`。现有 `Task.LaunchResumable` 仍只接受经过续体检查的无返回值异步函数；普通调用目前仍同步求值，不产生 `Task<int32>`。

真实可跑示例：`examples/Async.wang`

```wang
class Player {
    id: int;
    name: string;

    async fn load(id: int) -> Player {
        return new Player { id: id, name: "Neko" };
    }
}

async fn fetch_score(id: int) -> int {
    let base = await identity(id * 10);
    return base + 7;
}

async fn identity(value: int) -> int {
    return value;
}

async fn main() {
    let seed = new Player { id: 0, name: "seed" };
    let player = await seed.load(42);
    let score = await fetch_score(player.id);
    Io.Println("player = {player.name}, score = {score}");
    Io.Println("async/await ok");
}
```

探测命令：`target\debug\wang.exe run examples\Async.wang`

实测输出：

```text
player = Neko, score = 427
async/await ok
```

### 13.2 求值语义

- 当前 `await` 是**确定性同步求值**：不切换线程、不挂起执行流、不注册回调，语义等价于直接调用该函数并取返回值。检查过的 Task Join/Await 在两端执行同一 typed 等待操作 `await.task.join.sync`，仍同步等待；集合或自定义的同名方法保持普通 `await.sync`。等待者被取消时停止求值而不是收到普通的 `false`；目标取消或失败时，未取消的等待者仍收到 `false`。
- 普通 `await` 不表达并发，不切线程，不分配 Future 对象。只有通过实验性的 [`Task.LaunchResumable`](resumable-task-join.md) 启动特定 async 入口，其中至多八个受检 Task Join 位置才真正挂起（含已检查的顺序条件分支、两层嵌套词法路径、各自的汇合点、单个受限计数回边、一个单条件 break，一个受检标量累加器及两个由有限归纳谓词选择的 Task 目标；VM、Win64 MSVC）；其余入口保持旧行为，任意挂起位置和通用多点状态机尚未实现。

### 13.3 合法性约束

- `await` 只允许出现在 async 上下文（async 函数 / async 方法）内；在普通函数里使用报错原文：

```text
error: `await` is only allowed inside an `async fn`
```

- 不能 `await` 一个 `void` 表达式（检查期报错 `cannot await a \`void\` expression`）。

### 13.4 后续项（`[planned]`）

- 编译期状态机、调度器与 Future 抽象；对象池复用、零分配的状态对象。
- Future 组合子、任务取消与超时。
- 跨 `await` 点的模块热更安全（异步状态不跨越模块版本边界）。

设计参照：C# ETTask、Rust Future；目标是无 GC、可池化、零分配的异步模型，对后端热更友好。

## 14. 测试与任务运行器（基础）

在 `@test` 函数前可加一个 `@platform("windows")`、`@platform("linux")` 或 `@platform("macos")`。不匹配宿主时，解释器报告 `skipped`，native 与 `@skip` 一样不生成该测试入口。文件仍参与检查；平台拼写错误、重复注解均为测试错误。`--strict` 仍要求至少一个用例实际执行。

- **`wang test`** `[implemented]`（基础；截至 2026-12-06 21:25 构建实测）：收集挂 `@test` 注解的函数，按 `-j/--jobs` 并发执行。
  - 探测命令：`target\debug\wang.exe test examples\tests.wang -j 2`
  - 实测输出：`running 12 test(s) with 8 thread(s)`，逐条 `test <name> ... ok (0 ms)`；`@skip` 显示 `skipped`，末尾 `result: 11 passed, 1 skipped, 0 failed, 12 total`。
- **`wang task`** `[implemented]`（基础）：读取最近的 `wang.tasks.toml`（从当前目录向上查找），支持任务依赖、`{{vars}}` / `{{args}}` 展开与退出码透传；`wang task <name> -- arg1 arg2` 把 `{{args}}` 替换为参数串。
  - 探测命令：`target\debug\wang.exe task --list`
  - 实测输出：列出 `wang.tasks.toml` 中登记的任务名与描述。

## 15. 内存管理现状与目标

### 15.1 现状（截至 2026-12-06 构建实测）

当前运行时容器 / 对象经 `Rc<RefCell<..>>` 引用计数管理：无环对象在最后一个强引用释放时即时析构。Wang 没有 tracing GC、mark-sweep、对象移动/压缩或 `gc.collect` API；互相引用形成的环是设计内泄漏，存活至进程结束，需要用 `weak<T>` / 帧 arena / 所有权检查断环。

### 15.2 目标模型（`[planned]`）

目标方向：值类型 + 所有权 / 借用 + 显式堆 / arena 分配；栈上值类型按值拷贝，arena 随区域整体释放，heap 对象按所有权释放。引用计数仅作为过渡实现，长期由该模型取代。

> 规格：[`../openspec/specs/ownership-memory/spec.md`](../openspec/specs/ownership-memory/spec.md)。Wang 明确不提供 tracing GC，也不宣称自动回收全部对象。

## 16. 当前未实现 / 半实现清单

| 能力 | 状态 | 说明 / 依据 |
|---|---|---|
| 语法解析 / 类型检查 / 解释执行 | `[implemented]` | `examples/Hello.wang`、`examples/Tour.wang` 实机通过 |
| class + 字段 + 注解 | `[implemented]` | `examples/Class.wang` |
| struct 数值副本 | `[partial]` | 可嵌套，最多 4 个 `int32` / `float32` 叶字段；见 §5.3 与 [回归用例](../tests/NestedValueStruct.test.wang) |
| class 方法（隐式 self，形参参与运算） | `[implemented]` | 21:25 实测 `dbl=8`、`add=3`，回归测试 `class_methods_dispatch_with_field_mutation`，见 §5.5 |
| 注解反射 `reflect.*` | `[implemented]` | 实机 `has/get/fields/field_type` 通过 |
| hot var + 解释器热重载 | `[implemented]` | `wang run -w`，`preserve_hot` 保留 hot 全局值 |
| 模块级热卸载 / 增量装载 | `[partial]` | loader 全量重解析 + VM 重装，无按模块替换 |
| `wang func` 协程 | `[implemented]`（基础） | native 为可增长 M:N 工作线程池（运行到完成，`Task.Join` 阻塞时扩容；通道/休眠阻塞仍占用 worker）；wasm32 为单线程 FIFO 协作队列；`Channel` / `Task` / `CancellationToken` 与协作取消已接入，见 §12 / §12.1 |
| `async/await` | `[implemented]`（语法 + 普通同步求值）；有界顺序挂起点为实验 | 普通 `async fn`/`await` 保持同步求值；[受限非阻塞 Task Join](resumable-task-join.md) 只通过显式启动；通用状态机、调度、组合子 `[planned]`，见 §13 |
| Cranelift AOT | `[partial]` | `wang build` 与 `wang build-bin --backend native` 均严格生成原生可执行文件；`build-bin --backend vm` 显式打包解释器。见 [AOT](aot.md)。 |
| Wasm 目标 | `[experimental]` | `wang build --target wasm` 产出 web bundle（`index.html` / `wang_wasm.wasm` / `bundle.json`） |
| 并行测试 `wang test` | `[implemented]`（基础） | `@test` 收集 + `-j` 并发，见 §14 |
| Taskfile 式 `wang task` | `[implemented]`（基础） | 根目录 `wang.tasks.toml` + `{{vars}}` / `{{args}}` 展开，任意子目录向上定位，见 §14 |
| `as` 类型转换 | `[implemented]` | 解释器 / AOT / Wasm 实测，见 §7.6 |
| Git tag 包管理 + `wang.lock` | `[implemented]` | `manifest.rs` + `wang get`，见 [`./packages.md`](./packages.md) |
| TCP / UDP / WebSocket | `[implemented]`（native） | `net.rs` + tungstenite；wasm 下不可用 |
| JSON / YAML | `[implemented]` | serde_json / serde_yaml |
| 泛型容器 List/Map/Set/Queue | `[implemented]` | `types.rs` + `builtins.rs` |
| 用户自定义泛型 | `[partial]` | 返回自身类型参数的普通自由函数以限定槽推断具体实例；一至两个参数各自对应一个只读字段的泛型类按构造实参实例化；不支持的类用法直接拒绝。其余普通函数签名仍有擦除。`@Specialize` 支持受限自由函数、具体类方法和已证明转发。约束及通用实例化未完成。 |
| 内存管理 | `[partial]` | 现状为 `Rc<RefCell<..>>` 引用计数即时回收，无收集器；环引用为设计内泄漏；目标值类型 + 所有权/借用 + 显式堆/arena，见 §15 |
| LSP / 语法服务器 | `[planned]` | 暂无 |

## 17. 扩展方法与集合查询

### 17.1 扩展方法（UFCS）

扩展方法用普通自由函数声明，第一个参数是接收者类型；调用时写成普通方法：

```wang
class Player {
    name: string;
}

fn greet(player: Player) -> string {
    return "hi " + player.name;
}

fn shout(text: string) -> string {
    return text.to_upper() + "!";
}

fn main() {
    let p = new Player { name: "Neko" };
    Io.Println(p.greet());
    Io.Println("wang".shout());
}
```

解析顺序：内置方法 → 结构体 / 接口方法 → 扩展函数。当前模块优先；其他模块的扩展必须是 `pub`；同优先级多个候选报歧义。没有 `extend Type { ... }` 声明块。

冷初始化检查对已解析的普通无注解 Wang 扩展使用与直接函数调用相同的实参顺序：接收者对应第一个形参，再按顺序检查显式实参。只有来源和接口形参均已证明的不可变全局对象才提供具体实现身份；动态、热状态或间接转发的实参不会因此获得证明。

**显式语言扩展插件（已写待验）**：`@Extension("Wrap") pub fn wrap_text(text: string, left: string, right: string) -> string` 让直接导入该包的文件可以写 `"Wang".Wrap("[", "]")`。原函数仍可写为 `labels.wrap_text("Wang", "[", "]")`。不传别名的 `@Extension` 使用函数名。仅显式扩展要求直接导入；普通 UFCS 的规则不变。见[扩展包开发](language-extensions.md)。

### 17.2 集合查询

`Array<T>` / `List<T>` 支持：

| 方法 | 参数 | 返回 |
|---|---|---|
| `Where` | `fn(T) -> bool` | 同容器 `T` |
| `Map` | `fn(T) -> R` | 同容器 `R` |
| `Any` / `All` | `fn(T) -> bool` | `bool` |
| `Count` | 无 / `fn(T) -> bool` | `int32` |
| `First` | 无 / `fn(T) -> bool` | `T` |

```wang
fn is_even(n: int) -> bool {
    return n % 2 == 0;
}

fn square(n: int) -> int {
    return n * n;
}

fn main() {
    let xs: List<int> = List.New();
    xs.Push(1);
    xs.Push(2);
    xs.Push(3);
    xs.Push(4);
    let evens = xs.Where(is_even);
    Io.Println(evens);
    Io.Println(evens.Map(square));
    Io.Println(xs.Count(is_even));
}
```

边界：

- 谓词是**命名函数引用**，不是匿名 lambda；`xs.Where(x => x > 0)` 当前不支持（闭包 `[planned]`）。
- 函数引用不可捕获局部变量，不能作为 `wang func` 的参数传递。
- 原生路径将命名函数查询编译为循环，不提供任意函数值装箱。
- 不可变局部别名保留命名函数来源，可直接调用或继续传递：`let f = isEven; f(4); xs.Where(f)`（VM、WBC、原生输出一致）。`var` 别名、重绑定或来源不明的值不获得调用资格；别名仍是编译期命名引用，不是匿名闭包、一等函数指针或可捕获环境。

## 18. 参考命令

以下查询以 §5.3 的 `point.wang` 为例，不运行 `main`、全局初始化表达式或构建钩子。每条命令输出一个 JSON 文档，先用 `format` 判断版本。前四条查询失败时退出码非零，检查 `ok` 和 `diagnostics`；`check --json` 不与 `--all` 或 `--error-format` 混用。

| 命令 | 输出格式 | 用途与边界 |
|---|---|---|
| `wang check point.wang --json` | `wang-check/1` | 模块数、函数数和诊断；可加 `--ownership` 启用所有权检查 |
| `wang layout point.wang --type Vector3 --json` | `wang-layout/1` | 逻辑数据大小、对齐、字段偏移与 `layout_hash`。省略 `--type` 列出值结构和两种 SIMD128 值。向量记录元素类型、16 字节大小／对齐和逐路偏移；相同物理布局不等于同一类型或公开 ABI。类对象布局不公开 |
| `wang symbols point.wang --json` | `wang-symbols/1` | 模块和声明，含符号身份、限定名、类型键和源码范围。短名有歧义时把 `qualified_name`（例如 `m0::Vector3`）传给 `layout --type` |
| `wang ir point.wang --json` | `wang-ir/1` | 带类型的语句控制流图（`checked-statement-cfg`），可观察分支、回边、循环出口和返回。不是可执行字节码，不替代后端，也不承诺块编号稳定 |
| `wang capabilities --json` | `wang-capabilities/1` | 当前编译器版本与能力清单，不探测本机工具链或硬件 |
| `wang changelog --json` | `wang-changelog/1` | 内嵌 `CHANGELOG.md` 的结构化发布记录；默认人类可读，可加 `--version VERSION` 或 `--all` |

布局指纹包含字段名、字段类型、偏移、大小和对齐等信息。同一布局可以属于不同的名义类型，不能据此判定两个类型可以互换。详细约定见[语言基础](foundation.md)。

其他常用命令：

```powershell
wang run examples/Hello.wang
wang check examples/Hello.wang
wang test tests/ValueStruct.test.wang -j 2
wang test tests/ValueStruct.test.wang --native
wang task --list
wang build examples/Hello.wang --target native -o build
wang version
wang changelog --json
```

> 注意：仓库根目录本身不是包（无 `wang.toml`、无 `src/main.wang`），`wang check .` 会失败；检查示例请直接给文件路径。CLI 全量子命令见 [`./packages.md`](./packages.md)。

## 定长向量与列布局

`int32x4` 是按值复制的 4 路有符号整数，不是 `List<int32>`。例：`let v = Simd.Int32x4(1, 2, 3, 4);`。可用于局部变量、普通函数及方法的直接参数或返回值、打印、插值和整体相等比较。使用 `Simd.Add/Sub/Mul` 逐路回绕运算，`Simd.Lane(v, 2)` 读取第三路（下标必须为 0–3 字面量）。载荷大小与对齐均为 16 字节，布局查询也会对参数求值一次。

### 二进制 32 位浮点寄存器向量

`float32x4` 是不同于整数向量的四路 binary32，支持按值局部变量和直接同步非泛型 Wang 自由函数的参数及返回值（未开放方法参数或返回值）。

```wang
fn weighted(base: float32x4, scale: float32x4, offset: float32x4) -> float32x4 {
    return Simd.AddFloat32(Simd.MulFloat32(base, scale), offset);
}
fn main() {
    let base = Simd.Float32x4(1.0, 2.0, 3.0, 4.0);
    let scale = Simd.Float32x4(2.0, 2.0, 2.0, 2.0);
    let offset = Simd.Float32x4(1.0, 1.0, 1.0, 1.0);
    let third = Simd.LaneFloat32(weighted(base, scale, offset), 2);
}
```

构造、加法和乘法按各路独立的 binary32 舍入；先乘后加不会自动融合。`LaneFloat32` 返回 `float32`，仅接受固定的 0–3 字面量，非法索引报 `E_SIMD_LANE`。不支持标量或整数向量隐式转换、整体相等比较、打印、插值或 `Simd.Load / Store` 。浮点算术和标量抽取不承诺 NaN 载荷保持；不自动向量化。

`Simd.LessFloat32(a, b)` 逐路做有序的小于比较，返回 `int32x4`，真为 `-1`，假为 `0`。`+0` 与 `-0` 在比较时相等，无穷大有序；任一路任一操作数为 NaN 时仍报 `cannot compare NaN`，不返回掩码。`Simd.SelectFloat32(mask, yes, no)` 按整路选值：掩码为零选 `no`，任意非零整数选 `yes`，保留选中值的有符号零。三个参数从左到右各求值一次，两路候选值都要求值，不是惰性的分支。当前仅支持普通受检向量路径，不进入效果注解或受检任务作用域，不构成外部 ABI。见[Win64 实机证据](../openspec/changes/compare-select-float32x4/verification.md)。

`Simd.SumFloat32(v)` 返回 `float32`，按固定顺序 `((v0 + v1) + v2) + v3` 逐路左链相加，每步单独舍入到 binary32；不做 FMA，不规范化 NaN 载荷（按 IEEE 传播，结果不承诺载荷保持）；样本 `(+0.0, -0.0, -0.0, -0.0)` 按 round-to-nearest 得到 `+0.0`。仅接受 `float32x4` 实参，限普通同步受检函数；受检任务、`@NoAlloc` 或泛型上下文在检查期拒绝（`E_SIMD_F32_SUM_SCOPE`），错类型/错 arity 报 `E_SIMD_F32_SUM_TYPE`。AOT 侧逐路提取 + 3 次标量 fadd，Windows x64 自链接与 hosted macOS/Linux 均支持；受检任务帧仍结构性拒绝，不静默回退解释器。见 `tests/NumbersSimdSum.test.wang` 与 `crates/wang-core/tests/simd_float32_sum.rs`。

`Simd.MinFloat32(v)` / `Simd.MaxFloat32(v)` 返回 `float32`，按 lane 0→1→2→3 固定左链 `min(min(min(v0,v1),v2),v3)` / `max(...)` 求极值；任意一路为 NaN 时结果为 NaN（NaN 载荷不保留，与 CLIF 标量 `fmin/fmax` 规则一致；注意与 `Math.Min/Max` 的 minNum 语义不同）；混合符号零时 min 取 `-0`、max 取 `+0`。仅接受 `float32x4` 实参，限普通同步受检函数；async/任务/全局初始化拒绝 `E_SIMD_F32_MINMAX_SCOPE`，错类型/错 arity 拒绝 `E_SIMD_F32_MINMAX_TYPE`，`@NoAlloc` 走 `E_EFFECT_UNPROVEN`。AOT 侧逐路提取 + 3 次标量 fmin/fmax + fpromote，Windows x64 自链接与 hosted macOS/Linux 均支持；受检任务帧仍结构性拒绝。见 `tests/NumbersSimdMinMax.test.wang` 与 `crates/wang-core/tests/simd_float32_minmax.rs`。

`Simd.LoadFloat32(bytes, int32)` 和 `Simd.StoreFloat32(bytes, int32, float32x4)` 读写连续的 16 个小端字节，无对齐要求。读取复制向量，直接再写回保留四路原始位模式，包括 NaN 载荷。负偏移或范围不足会报错，不部分写入；缓冲区必须是具体 `bytes`，不支持裸指针、`memview` 或 `any`。

检查器将真实的 `Simd` 原语解析为 VM 与 Cranelift 共用的类型化指令。通道读取的下标是检查期立即数，其余运行时参数从左到右各求值一次。模块别名同名不等于调用原语。真实调用要求 `Simd` 模块授权；`WANGWBC1` 归档在检查/构建期同样要求该授权，并在 section 9 记录所需 capability、在 section 10 记录构建 profile 策略快照，受限 VM 与 Embed 在装载前按宿主策略与归档策略重验；静态路径清单（section 12）与宿主 manifest `host_policy` 预安装检查（`HostPolicy` / `wang_host_run_with_policy` / `wang_host_session_create_with_policy`）已落地；`wang-host` 路径式 C ABI 的 `with_modules` 入口与 C 会话 ABI `wang_host_session_create_with_modules` 已提供模块 allow-list 准入（见 `module-gating` M7）。

向量不能存入类或值结构字段、全局、集合、泛型、`any`，不能通过接口、任务槽、入口或 extern 签名传递。自定义数值记录使用 §5.3 的 `struct`，它和向量有不同的布局与运算规则。需要持久保存大量整数向量时，用 [soa 分列存储](soa.md) 或 [Simd.Load / Store](stdlib.md) 访问小端字节窗口。

### 整数求值与求值顺序

两个已定型、符号相同的标量整数做 `+`、`-`、`*`、`/` 或 `%` 时，先按两个操作数中较宽的位宽求值，再把结果提升到外层类型。例如 `a`、`b` 是值为 127 和 1 的 `int8` 参数，函数返回 `int64` 时，`return a + b;` 与 `let t = a + b; return t;` 同为 -128。要得到 128，请写 `return (a as int64) + b;`。未定型字面量仍接受上下文：在同一返回类型下，`return a + 1;` 中的 `1` 是 `int64`，计算结果为 128。见[整数位宽对照](../tests/CheckedIntegerOperationWidth.test.wang)。

整数的加减乘、取负和显式整数转换在每一步按结果位宽回绕，复合赋值在写回前同样收窄。外层提升到较宽类型不改变已经完成的内层操作。例如 `(255 as int8) + (1 as int64)` 为 0。除法向零截断，余数随被除数；有符号最小值除以 -1 为自身，余数为 0。整数除零是运行时错误。浮点有序比较遇到 NaN 报错，等于和不等于仍按 IEEE 规则。浮点 `%`、`%=` 使用向零截断的余数，保留有符号零；零除数产生安静 NaN。见[共用数值失败边](numeric-failure-edges.md)。无符号排序、除余、浮点转换及十进制输出不把最高位当成符号。

检查器仅对已知的纯整数算术子树折叠常量。除零不折叠，不会提前执行未选中的 `&&` 或 `||` 右侧。普通操作数从左到右求值；`await` 在 VM 与 Cranelift 中都同步求值一次，不能用它隐式启动后台任务。见[回归样例](../tests/TypedOperators.test.wang)。
