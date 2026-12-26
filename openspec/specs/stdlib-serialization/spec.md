# stdlib-serialization — JSON / YAML 标准库

## Purpose

> 范围：`json` 命名空间函数、json 值方法、`yaml` 命名空间函数，值模型共享与路径语义。
> 不含：Wang 原生容器 `List/Map/Set/Queue` 的方法（见 [`../type-system-generics/spec.md`](../type-system-generics/spec.md)）、运行时值表示（见 [`../interpreter/spec.md`](../interpreter/spec.md) R2）。
> 实现：`crates/wang-core/src/builtins.rs`、`crates/wang-core/src/value.rs`。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-json-free-api | `json.*` 自由函数全表 | [implemented] |
| R2-json-methods | json 值方法全表 | [implemented] |
| R3-parse-diagnostics | 非法输入诊断 | [implemented] |
| R4-json-path | 路径表达式语义 | [implemented] |
| R5-coerce | `as_i64/as_f64/as_bool/as_string` 转换规则 | [implemented] |
| R6-yaml | `Yaml.Parse` / `Yaml.Stringify` 与共享值模型 | [implemented] |
| R7-ordering | 序列化与容器顺序 | [implemented]（显式按字典序契约；独立保序见 `Json.Order`） |

---

## Requirements

### Requirement: R1-json-free-api — `json.*` 自由函数全表 [implemented]

内置函数 MUST 经 `json` 命名空间调用，不需要 import；共 23 个：

#### Scenario: R1-json-free-api 场景
- **Given** `let doc = Json.Parse(r#"{"name":"wang","stars":5}"#);`，**When** 运行 `examples\Tour.wang`，**Then** 输出 `json name=wang stars=5`。

#### Scenario: 缩进序列化
- **WHEN** 解释器和 Windows x64 Cranelift 将包含嵌套数组的 JSON 传给 `Json.Pretty`
- **THEN** 两端均以两个空格缩进、保留空数组的单行表示，重新解析后结构不变

**R1-json-free-api 约束与验证依据**

| 分组 | 函数 |
|---|---|
| 解析/序列化 | `Json.Parse`、`Json.Stringify`、`Json.Pretty` |
| 构造 | `Json.Object`、`Json.Array`、`Json.Null`、`Json.FromI64`、`Json.FromF64`、`Json.FromBool`、`Json.FromString` |
| 读取 | `Json.AsI64`、`Json.AsF64`、`Json.AsBool`、`Json.AsString`、`Json.Get`、`Json.Has`、`Json.Len`、`Json.Keys`、`Json.Type` |
| 变更 | `Json.Set`、`Json.Push`、`Json.Put`、`Json.Remove` |

- 依据：`crates/wang-core/src/builtins.rs`（`call_builtin` 的 `json.*` 分派臂）
- 约束 1：`Json.Parse` 输入 `string`，返回 `Value::Json(Rc<RefCell<JsonValue>>)`；入参非 json 报 `` `expected `json`, found `{type}` ``。
- 约束 2：`Json.Push` 仅接受数组（否则 `json.push requires an array`）；`Json.Put` 仅接受对象（否则 `json.put requires an object`）；`Json.Len` 对数组/对象/字符串分别取元素数/键数/字符数；`Json.Type` 返回 `object/array/string/int/float/bool/null` 文本。

### Requirement: R2-json-methods — json 值方法全表 [implemented]

json 值 MUST 支持 15 个方法，作为自由函数的接收者别名：`stringify`、`pretty`、`get`、`has`、`set`、`push`、`put`、`remove`、`as_string`、`as_i64`、`as_f64`、`as_bool`、`type_name`（等价 `Json.Type`）、`len`、`keys`。

- 依据：`builtins.rs::call_json_method`
- 约束 1：方法 `get` / `has` 未命中路径时返回 `Null` / `false`，不抛错；未列出的方法名 MUST 报 `json has no method \`{name}\``。
- 约束 2：`set` / `push` / `put` / `remove` 原地修改接收者的 `RefCell<JsonValue>`；同一 json 句柄的别名修改互相可见（句柄共享，见 R7）。

#### Scenario: R2-json-methods 场景
- **Given** `let doc = Json.Parse(r#"{"ok":true}"#);`，**When** 调用 `doc.get("ok").as_bool()`，**Then** 得到 `true`。

### Requirement: R3-parse-diagnostics — 非法输入诊断 [implemented]

`Json.Parse` 对非法 JSON MUST 报 `invalid json: {serde 原因}`；`Yaml.Parse` 报 `invalid yaml: {原因}`，YAML→JSON 转换失败报 `cannot convert yaml: {原因}`；序列化失败报 `cannot serialize json: {原因}` / `cannot serialize yaml: {原因}`。诊断 MUST 携带源码 span 与调用栈 note（见 [`../interpreter/spec.md`](../interpreter/spec.md) R4），解析失败不产生部分写入的 json 值。

- 依据：`builtins.rs` 各解析臂的 `map_err`

#### Scenario: R3-parse-diagnostics 场景
- **Given** `Json.Parse(r#"{"a":}"#)`，**When** 求值，**Then** 诊断以 `invalid json:` 开头并给出 serde 解析位置原因。

### Requirement: R4-json-path — 路径表达式语义 [implemented]

`Json.Get` / `has` / `set` / `remove` 的路径参数 MUST 由 `parse_json_path` 解析：`.` 分段取对象键，`[index]` 取下标；按解释器现状，仅最后一个未被分隔符截断的纯数字段解析为下标；其它键按文本匹配。

- 依据：`builtins.rs::parse_json_path`、`json_get`、`json_set`、`json_remove`
- 约束 1：`Json.Set` 沿途缺失的对象/数组会被自动补建（对象补 `Object`，数组按下标补 `Null` 填充）。
- 约束 2：`Json.Remove` 不能删除根值（`cannot remove the root json value`）；父级不是对象/数组时报 `json path parent is not an object` / `json array index out of bounds`。
- 约束 3：路径不支持转义点号、引号键名或通配符；含 `.` 的键必须用 `Json.Put` 整键写入。

#### Scenario: 原生资源清单移除
- **WHEN** 在解释器和 Windows x64 Cranelift 中访问 `packages.demo`、含 null 的数组元素或不存在的中间路径
- **THEN** `Json.Has` 必须按路径判断（存在的 null 仍为真）；`Json.Remove` 删除目标键或下标并保留其它条目，缺失中间路径不改变原值，根值删除、错误父类型和末段数组越界须报错。

#### Scenario: R4-json-path 场景
- **Given** `let d = Json.Parse(r#"{"a":{"b":[10,20]}}"#);`，**When** `Json.Get(d, "a.b[1]")`，**Then** 得到 `20`。
- **Given** 路径不存在 `Json.Get(d, "x.y")`，**When** 求值，**Then** 返回 json `null`；`Json.Has(d, "x.y")` 返回 `false`。

### Requirement: R5-coerce — `as_i64/as_f64/as_bool/as_string` 转换规则 [implemented]

JSON 标量转换 MUST 按下表区分允许的输入与拒绝行为。

#### Scenario: R5-coerce 场景
- **Given** `Json.Parse(r#""42""#)`，**When** `Json.AsI64(...)`，**Then** 返回 `42`（字符串可解析）。
- **Given** `Json.Parse(r#""abc""#)`，**When** `Json.AsI64(...)`，**Then** 诊断含 `cannot parse \`abc\` as i64`。

**R5-coerce 约束与验证依据**

| 函数 | 接受 | 拒绝行为 |
|---|---|---|
| `Json.AsI64` | 整数；浮点截断为 i64；字符串去空白后解析 i64 | 非数字 → `json value is not a number`；字符串解析失败 → `cannot parse \`{s}\` as i64` |
| `Json.AsF64` | 浮点；整数；字符串去空白后解析 f64。原生只接受已证明可精确求值的文本子集、特殊值和可判定的极端指数；VM 保留完整文本解析 | 非数字 → `json value is not a number`；非法字符串 → ``cannot parse `{s}` as f64``；原生未覆盖的合法文本明确拒绝而非返回近似值 |
| `Json.AsBool` | 布尔；整数按非零转换 | 其它 → `json value is not a bool` |
| `Json.AsString` | 字符串原样；`null` → 空串；布尔/数字按文本；对象/数组回退紧凑 JSON 文本 | 不报错 |

- 依据：`builtins.rs` 的 `as_i64/as_f64/as_bool/as_string` 臂
- 约束：转换失败 MUST 是运行期错误而非返回默认零值；`as_i64` 浮点截断不定义舍入方向（直接 `as i64`）。

### Requirement: R6-yaml — `Yaml.Parse` / `Yaml.Stringify` 与共享值模型 [implemented]

YAML MUST 先解析为 `serde_yaml::Value`，再转换为 `serde_json::Value` 后以 `Value::Json` 进入 Wang；`Yaml.Stringify` 直接对同一 json 值序列化为 YAML 文本。YAML 与 JSON 共用同一值模型，`json.*` 函数与方法 MUST 可直接作用于 `Yaml.Parse` 的结果；YAML 独有标签/复数文档当前不支持（单文档）。

- 依据：`builtins.rs` 的 `Yaml.Parse`（`serde_yaml::from_str` → `serde_json::to_value`）与 `Yaml.Stringify`（`serde_yaml::to_string`）

#### Scenario: R6-yaml 场景
- **Given** `let cfg = Yaml.Parse("engine: wang\nhot: true\n");`，**When** 运行 `examples\Tour.wang`，**Then** 输出 `yaml engine=wang`；`cfg.get("engine").as_string()` 返回 `wang`。

### Requirement: R7-ordering — 序列化与容器顺序 [implemented]
Wang 原生 `Map` 以 `Vec<(Value, Value)>` 存储并保持插入顺序；普通 `json` 对象按字典序规范化（稳定、确定性 diff/输出契约），需要插入序时使用独立 `Json.Order` 模型（`wang_core::json_order::WangJson`）。

- 依据：`value.rs::Value::Map`（`Rc<RefCell<Vec<(Value, Value)>>>`）；`Cargo.toml`（`serde_json = "1"`，无 `preserve_order`）
- 约束 1：普通 json 输出按字典序规范化，保序输出由 `Json.Order` 提供（`WangJson` 插入序）；两类句柄共享可变语义。
- 约束 2：json 值句柄共享 `Rc<RefCell<JsonValue>>`，赋值与传参共享同一可变对象，不做深拷贝（与 [`../gc-memory/spec.md`](../gc-memory/spec.md) 的值语义一致）。

#### Scenario: R7-ordering 场景
- **Given** 对象 `{"b":1,"a":2}` 经 `Json.Parse` 后 `Json.Stringify`，**When** 输出，**Then** 键序为字典序（`a` 在前），而非书写顺序；Wang `Map.New()` 依次 `set("b",1)`、`set("a",2)` 后 `keys` 为插入序 `b, a`。

### Requirement: R8-yamlconfig — Wang 单文档配置解析
内置包 `yamlconfig` MUST 由 Wang 实现。parse(text: string) 返回 json，支持按空格缩进的映射与序列、序列内紧凑映射、单引号及 JSON 双引号字符串、注释、空值、布尔和十进制数。映射按字面键拒绝重复；非法缩进、多文档、标签、锚点、别名、块标量和不支持的集合语法必须失败，不得降为普通字符串。原正式 Yaml 命名空间不缩减。

#### Scenario: 配置结构和保序
- **WHEN** 配置含多条服务器记录、引号内的井号、未加引号的布尔值和引号内的数字
- **THEN** Json 路径按原序读出记录，字符串不被注释截断或转换为数字，缩进错误和重复键被拒绝。

### Requirement: R9-json-scalar-kinds — 标量类型与有符号整数
解释器与 Cranelift 原生程序 的 `Json.Type` MUST 区分 `bool`、`int` 与 `float`。JSON 整数在有符号 64 位范围内 MUST 可精确解析、读取和写回；负零字面量 `-0` 按解释器视为浮点数。

#### Scenario: 业务数量与数字边界
- **WHEN** 读取数组 `[true,1,1.0,1e0,-0,-9223372036854775808,9223372036854775807]`
- **THEN** 标签依次为 bool、int、float、float、float、int、int，末两项通过 Json.AsI64 读取及 Json.Stringify 写回均不损失精度。

### Requirement: R10-json-write — 根句柄与快照写入
正式 json 值 MUST 在赋值和函数参数传递时共享可替换的根，包括 null、数字及字符串。Json.Set 的空路径替换根；其它路径沿用读取分词规则，不匹配的中间节点按所需类型替换，为数组扩展补 null。Json.Get 取出的子树独立；Set、Put、Push 先对输入树取快照再写入，即使源和目标为同一句柄也不得产生环。方法和同名自由函数行为一致。Json.Order 不使用本路径模型。

#### Scenario: 重建根和别名
- **WHEN** 把 null 赋给别名，经函数写入 items[2].id，再通过别名将空路径改成数字
- **THEN** 双方先看到带两个空位的数组，随后都看到数字，早先读出的子树保持不变。

#### Scenario: 写入自身
- **WHEN** 把数组作为元素追加给自己，或用 Put 和 Set 写入同一对象
- **THEN** 写入前的有限快照可正常序列化，不保留指向父容器的可变引用。

#### Scenario: 写入扩容保护
- **WHEN** 一次 Set 的有效路径超过 128 段或新增数组槽位合计超过 1048576 个（含补位）
- **THEN** 写入前分别报告 json set path too deep 或 json set array growth limit exceeded，不部分改变原值。

### Requirement: R11-yaml-number-text — 配置数字原文转 JSON

`yamlconfig.parse_number_text(text, max_chars, max_line_chars)` MUST 与现有 parse 共用结构和十进制词法规则。所有被识别为数字的值，无论在根、映射、序列或紧凑映射中，直接保留为 JSON 字符串，不经数值转换。保留正负号、整数位、小数末尾零、指数大小写和符号，不保留独立于值的分隔空白或注释。非数字值、重复键和语法错误的原有语义不变。默认 parse 仍按 JSON 数字解码。

#### Scenario: 同一份配置按调用意图返回不同类型

- **WHEN** 读取 `+42` 和 `4.20`，再经普通 JSON 序列化并读回
- **THEN** 新入口保留字符串 `"+42"` 与 `"4.20"`，默认入口分别为整数和浮点数。

### Requirement: R12-yaml-admission — 配置预检与重试

新入口 MUST 在解析前按顺序检查非负预算、原始文档 Unicode 标量数、每行原始标量数。任一项失败返回 `{ok:false, code, line, value:null}`，错误码依次为 `invalid_limit`、`document_too_long` 或 `line_too_long`。仅行超限时报告从 1 开始的首个行号，其他情况 line 为 0。文档计入全部 CR 与 LF；行计入缩进和注释但不含行尾。CRLF 算一次换行，单独 CR 或 LF 也各换一行。成功时 ok 为真、code 为空、line 为 0，value 为普通 JSON；空文档的合法 null 与拒绝可区分。

#### Scenario: 先拒绝，再以足够的预算重试

- **WHEN** 文档内有非 ASCII 字符、混合换行和注释，第一遍预算只差一个标量，第二遍足够
- **THEN** 第一遍不暴露部分值，第二遍返回整份文档。超出文档预算时不创建整文档字节副本或分行数组。

### Requirement: R13-yaml-initial-bom — 文档起始标记

`yamlconfig.parse` 和 `parse_number_text` MUST 仅在原始文档的第一个 Unicode 标量是 U+FEFF 时，在解析首行缩进、注释、文档标记、映射、序列和标量前跳过这一个标量。不得把同一行之后的 U+FEFF、引号内或后续行中的 U+FEFF 一并删除。原文预算依 R12 仍计入这个标量；行号、重复键、数字转换与单文档限制不变。

#### Scenario: 图集键和重复项

- **WHEN** 带起始标记的文档第一行是 `atlas: hero.png`
- **THEN** 读取 `atlas` 返回 `hero.png`，键名不含标记。第二行若也定义 `atlas`，仍按第 2 行重复键拒绝。

#### Scenario: 标记属于预算而不属于数字

- **WHEN** `parse_number_text` 读取 U+FEFF 后紧接 `+1.00` 的单行文本
- **THEN** 文档上限 5 时返回 `document_too_long`；文档上限 6、行上限 5 时返回第 1 行的 `line_too_long`；两者都为 6 时保留字符串 `+1.00`。

### Requirement: R14-yaml-layout-spaces — 分隔空白与字面值

`yamlconfig.parse` 和 `parse_number_text` MUST 仅在行、序列项、映射键和映射值的边界裁掉 ASCII 空格（U+0020）与水平制表符（U+0009）。缩进仍限空格，换行和开头的单个 BOM 依 R12、R13 处理。未加引号的键和标量中的其他 Unicode 空白属于内容，不计入缩进，也不作为井号前的注释分隔符。重复键依解码后的实际键比较；类型识别依裁边后的完整标量，文档与行上限依原文计算。

#### Scenario: 不把值的一部分当成格式

- **WHEN** 值为两侧带 U+3000 的茶字，或末尾带 U+00A0 的 `true`，后面可以有 ASCII 空格分隔的注释
- **THEN** 两个入口分别返回保留两侧空白的字符串和保留末尾空白的字符串；普通 `true` 仍为布尔值。

#### Scenario: 紧凑映射与实际键名

- **WHEN** 序列的 `- ` 后面接以 U+3000 开头的键，再在第 2 列续写键
- **THEN** 续行与首键同属一项，U+3000 是首键的一部分；删掉该字符是不同的键，重复原键则按实际行号拒绝。

#### Scenario: 原文预算先于语法裁边

- **WHEN** 含 U+00A0 的行只差一个标量就能满足上限
- **THEN** 先按 R12 拒绝，不产生部分 JSON；补足预算重试后保留该标量。

### Requirement: R15-json-checked-i64 — 普通 JSON 的有符号整数转换

普通 `Json.AsI64(j)` 和 `j.AsI64()` MUST 对参数或接收者只求值一次，读取当前值而不改写它。两种入口均按 R5 转换：有符号 64 位整数保持精确；字符串按 `string.ToI64()` 的完整十进制规则解析（仅裁去两端 Unicode White_Space，允许一个 ASCII 正负号，至少一位 ASCII 数字，范围含两个端点）。布尔、null、对象和数组不能作为数字。这里不更改 `Json.Order`、浮点文本解析或 JSON 数值语法。

#### Scenario: 字符串与数字各自保留值和类型

- **WHEN** 从普通 JSON 读取数量字符串 `"　+0042 "`、`"-9223372036854775808"` 和整数 `9007199254740993`
- **THEN** 方法和自由函数分别返回 42、最小 int64 和精确的原整数；前两项仍是原字符串，最后一项仍是整数。

#### Scenario: 不接受前缀、溢出或空数字

- **WHEN** 读到 `"abc"`、数字中间含 NUL、带尾缀的数字、单独符号或超过有符号 64 位范围的字符串
- **THEN** 普通执行报告 R5 的 i64 解析错误，诊断包含原始未裁剪字符串，不按数字前缀成功，也不返回默认值。

#### Scenario: 非数字不隐式转换

- **WHEN** 已成功取得布尔值、缺失字段返回的 null、对象或数组，并请求普通整数转换
- **THEN** 普通执行报告 `json value is not a number`，不把布尔值当成 0 或 1。

### Requirement: R16-json-bracket-trim — 普通 JSON 路径的括号下标

普通 JSON 的 `Get`、`Has`、`Set`、`Remove`（方法和自由函数）MUST 按 R4 使用相同的路径分词。只有方括号内的下标文本裁去两端 Unicode White_Space，再按现有无符号下标规则解析：允许一个 ASCII `+`、至少一位 ASCII 数字和前导零。不得裁剪裸段、普通对象键或数字中间的字符。R10 的路径深度、数组扩容预检和实际写入 MUST 使用同一组有效段。不改变无效下标片段的既有处理方式，也不改变 `Json.Put` 或 `Json.Order` 的字面键。

#### Scenario: 读取显式 null 和缺失元素

- **WHEN** `players` 为含两个元素的数组，第二个元素为 null，使用 U+3000 和 U+00A0 分别包围括号内的 `+01` 和 `2`
- **THEN** 两次读取都得到 null，但前者存在、后者不存在；去掉这两处空白后结果不变。

#### Scenario: 修改与删除命中同一位置

- **WHEN** 从已有数组按带空白的下标写入较远元素的字段，再删除前面的一个元素
- **THEN** 原数组不会误换成对象，空位补 null，删除后下标前移，写入前取出的快照不变。

#### Scenario: 下标不是整条路径的清理规则

- **WHEN** 字面对象键含首尾空白，或者括号中出现 U+FEFF、U+200B、NUL 或数字间的空白
- **THEN** 对象键按原文匹配；以上下标不能被裁成有效数字，仍按 R4 解析器的原有规则跳过该无效片段。

#### Scenario: 预检与写入按同一规则计数

- **WHEN** 可识别的带空白下标使路径达到 129 段，或在空数组中写入下标 1048576
- **THEN** 根据 R10 分别报 `json set path too deep`、`json set array growth limit exceeded`，不写入部分结果。

### Requirement: R17-yaml-quoted-text — 原生单行映射中的双引号文本

Windows x64 自链接程序的 `Yaml.Parse` 读取平面映射中以双引号开始的值时，MUST 按完整 Unicode 标量处理单行文本，仅以未转义的双引号结束；引号后仅可有空格、制表符，或在这两种分隔空白之后出现的行注释。不得假定最后一个字节是闭引号。合法转义产生的 U+0000 是字符串数据，原始 NUL 输入 MUST 拒绝。无效的引号、转义或标量 MUST 报 `invalid yaml:` 并停止，不得返回部分映射。此约束不扩展到多行折叠、嵌套结构或 YAML 写回。

#### Scenario: 单行游戏配置

- **WHEN** 一行是空双引号值，或值包含文本、冒号、井号、转义双引号、反斜杠或有效 Unicode 转义
- **THEN** `Json.AsString` 返回与该值对应的完整 UTF-8，包括转义产生的 NUL 及其后的字节；分隔空白后的注释不进入结果。

#### Scenario: 缺少真正的结束符

- **WHEN** 单行值缺少闭引号，最后一个引号被转义，或引号后出现不属于尾注释的内容
- **THEN** 整个解析失败，既不切掉多字节字符的末字节，也不以行尾或下个键替代闭引号。

#### Scenario: YAML 标量与 JSON 代理对不同

- **WHEN** YAML 十六进制转义使用两位、四位或八位十六进制数
- **THEN** 必须完整读取指定宽度，拒绝单个代理值及大于 U+10FFFF 的值。YAML 的相邻代理转义不是单个标量；JSON 的既有成对代理解码语义不变。

### Requirement: R18-yaml-plain-scalars — 原生平面映射的布尔值和整数

Windows x64 自链接程序的 `Yaml.Parse` 读取不带尾注释的单行普通值时，MUST 将完整的 `true`、`True`、`TRUE`、`false`、`False`、`FALSE` 转为 JSON 布尔值，并将完整匹配 `[+-]?(0|[1-9][0-9]*)` 的十进制数转为有符号 64 位 JSON 整数。转换不可舍入、截断、饱和或退回文本。此原生子集与 R6 的 VM 路径共用公开值语义，不承诺覆盖 VM 的全部无符号范围。

#### Scenario: 以公开 JSON 入口消费普通配置

- **WHEN** 配置包含开关、正负数、零、带显式正号的整数或有符号 64 位端点
- **THEN** `Json.Type` 返回 `bool` 或 `int`，对应 getter 与单值序列化保留该值；`false` 不是 null，`-0` 和 `+0` 都是整数零。

#### Scenario: 标识符和引号中的内容不是开关或整数

- **WHEN** 值是 `tree`、`flame`、`TrUe`、`16px`、`007`、`+007`、`-007` 或 R17 中的双引号文本
- **THEN** 结果是字符串；不按首字母、位数或数字前缀猜测类型，不重解析双引号中的值。

#### Scenario: 十进制整数超过原生表示范围

- **WHEN** 普通值满足上述十进制文法但超过有符号 64 位范围
- **THEN** 原生转换报 `cannot convert yaml:`，不交付部分映射。VM 可表示更大的正整数，不能据此认定输入是非法 YAML。
