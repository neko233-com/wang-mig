# json-order 规格（有序 JSON 对象模型）

## Purpose

记录解释器与各编译后端的实现差异、验收条件和不在本轮支持范围内的功能。

定义保留对象键插入顺序的 JSON 模型与序列化边界。

## Requirements

### Requirement: json-order 约束

独立有序 JSON 对象模型 MUST 按插入顺序遍历和序列化键；旧接口仍受下列支持范围限制。

#### Scenario: 按顺序写入不同键

- **WHEN** 按顺序写入不同键
- **THEN** 按既定顺序序列化。

**json-order 约束与验证依据**

**背景**

旧 `json.*` 内建走 `serde_json::Value`：对象在解析期进入 `serde_json::Map`（默认 `BTreeMap`，按键排序），插入序已丢失。本规格定义独立的保序 JSON 模型，作为后续替换旧 json 表面的前提。

有序接口与原有 Json 路径独立。

**状态矩阵**

| 能力 | 解释器 | Cranelift native |
|---|---|---|
| 有序对象容器 `WangJson`（`Vec<(String, WangJson)>`） | [implemented] `crates/wang-core/src/json_order.rs` | [implemented] Windows x64（封闭局部值用法） |
| `parse` 保留文本键序 | [implemented] | [implemented] Windows x64 |
| `keys()` 插入序 | [implemented] | [implemented] Windows x64 |
| `stringify` 插入序 + 转义/数字口径 | [implemented] | [implemented] Windows x64 |
| 两端 `stringify` 逐字节一致 | [implemented] 解释器基线 | [implemented] 按平台对照（封闭局部值用法；通用动态/大数边界见 `docs/json.md`） |

**数据模型 MUST**

- 对象载荷为有序键值对序列 `Vec<(String, WangJson)>`；不使用任何排序映射（`BTreeMap` / `std::map` / 哈希表按键重排）。
- `set(key, value)`：已存在的键保持原位替换；新键追加到末尾。
- `remove(key)`：按键删除并保持其余成员相对顺序。
- `keys()` 返回顺序 = 插入序；`get(key)` 线性查找。
- 标量：`Null` / `Bool` / `Int(i64)` / `Float(f64)` / `Str` / `Array` / `Object`。

**序列化口径 MUST（两端共用）**

- 对象成员、数组元素按存储顺序输出，紧凑无空白。
- 字符串转义：`"` → `\"`；`\` → `\\`；`\n` → `\n`；`\t` → `\t`；`\r` → `\r`；其余控制字符（`< 0x20`）→ `\u00XX`（大写四位十六进制）。
- 非 ASCII 字符原样以 UTF-8 输出，不做 `\uXXXX` 转义。
- 数字：`Int` 输出整数字面量，无小数点；`Float` 用最短往返表示（Rust `format!("{}", f64)` 口径）。
- 往返幂等：`stringify(parse(text))` 规范化后再 parse、再 stringify 结果一致。

**解析 MUST**

- `parse` 按文本出现顺序记录对象成员，不排序、不去重（重复键取最后出现的值，位置按首次出现）。
- 数字无 `.`/`e`/`E` 记为 `Int`，否则记为 `Float`。
- 支持转义 `\" \\ \/ \n \t \r \uXXXX`；非法输入返回错误，不 panic。

**边界 / 不做**

- 本轮不把 `Value::Json` 切换到 `WangJson`；旧 `json.*` 与既有 serde 行为保持不变。
- 不开全局 `serde_json` `preserve_order` feature（边界禁止改 `Cargo.toml` serde 配置）。
- `Json.Order.*` 已接入，原生大数、复杂类型与浮点精度限制见 docs/json.md。
- 两端字节比对、native 字段句柄绑定到日志记录器，属后续步骤。

### Requirement: ordered-native — 原生有序对象子集
Windows x64 native SHALL 按插入顺序保存对象键，点号按字面量处理；解析 MUST 拒绝截断、非法转义、越界数字和过深嵌套，不得静默截断长字符串或浮点小数。

#### Scenario: 重复与点号
- **WHEN** 对重复键和含点号的键解析、设置和删除
- **THEN** 保留首次插入位置和最后一次写入的值；其余键相对顺序不变。

### Requirement: native ordered JSON slots have a closed local use domain

The native compiler SHALL prove ordered calls before cache lookup. Only checked New, Parse and Get results or their stable synchronous local aliases MAY supply an ordered receiver. Every other use MUST reject an unconverted slot. A matching Map or any annotation MUST NOT grant a slot proof. Text and scalar inputs require a separate proof and encoding. Codegen MUST refuse a missing or mismatched call certificate.

#### Scenario: parse preserves the root shape

- **WHEN** a local parse yields an array, scalar or null
- **THEN** Stringify preserves that root; an object-only operation reports an object error, not an empty map. Invalid syntax remains a parse error.

#### Scenario: genuine object aliases preserve ordered edits

- **WHEN** a local New result and an immutable alias update a key or remove a key through Json.Order
- **THEN** the same object retains first insertion order and literal keys, and a nested Get can feed the ordered accessors.

#### Scenario: ordinary map operations cannot observe or change raw slots

- **WHEN** an ordered alias is used as an ordinary receiver, operand, store, argument, branch value or return
- **THEN** native compilation fails before a cached object is used, regardless of whether the operation would read or write.

#### Scenario: shape does not grant permission

- **WHEN** an ordinary map, dynamic parameter or unknown value supplies an ordered receiver or unproven input
- **THEN** native compilation fails rather than interpreting an arbitrary word as a JSON pointer. VM behavior and ordinary map operations on ordinary maps remain unchanged.
