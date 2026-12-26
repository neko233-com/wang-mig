# JSON

内置 `json` 命名空间。规格见 `openspec/specs/json-order/spec.md`。

## 现状（本轮）

- 旧 `json.*` 内建仍走 `serde_json::Value`：对象在解析期进入 `BTreeMap`，按键排序，**不保留插入序**。本轮未改动旧路径，既有日志 fixture 哈希不变。
- 新增独立保序模型 `wang_core::json_order::WangJson`（`crates/wang-core/src/json_order.rs`）：对象载荷为 `Vec<(String, WangJson)>`，`keys()` 按插入序返回，`stringify` 按插入序输出。

## 业务字段类型（原生端改动已写，待集中验收）

`Json.Type` 返回 `null`、`bool`、`int`、`float`、`string`、`array` 或 `object`。例如 `1` 是整数，`1.0`、`1e0`、`-0` 是浮点数。验证整数数量时先判类型，避免转换截断小数。跨后端的整数边界用有符号 64 位；更大的精确数量应使用字符串和 [bigint](./bigint.md)。这不保证对象键序或浮点格式完全一致。

## 序列化口径（VM 与 Cranelift 共用目标）

- 字符串转义：`"` `\` `\n` `\t` `\r`；其余控制字符 `< 0x20` → `\u00XX`；非 ASCII 原样 UTF-8 不转义。
- 数字：`Int` 整数字面量无小数点；`Float` 最短往返表示。
- 往返幂等：`stringify(parse(text))` 规范化后再 parse、再 stringify 一致。

## VM 与 Cranelift 对齐状态

| 后端 | 有序容器 | parse 保序 | keys 插入序 | stringify 口径 |
|---|---|---|---|---|
| 解释器 | [implemented] | [implemented] | [implemented] | [implemented] |
| Cranelift native（Windows x64） | [implemented]（封闭局部值用法） | [implemented] | [implemented] | [implemented]（边界见下） |

[JSON 对照脚本](../scripts/json-parity.ps1) 比较解释器与 Cranelift 的输出长度和 SHA256；跳过项不算通过。

## 普通 JSON：修改与复制（已写待验）

普通 `json` 值是一个可变根。赋值和参数传递共享它；`Json.Get` 返回独立快照，`Json.Put`、`Json.Push` 和 `Json.Set` 在写入前复制源树。修改读出的子树不会自动写回，必须显式调用 Set。数组追加自身只追加修改前的内容，不形成循环。

```wang
fn main() {
    let order = Json.Null();
    let alias = order;
    alias.Set("items[2].id", Json.FromString("A"));
    let items = order.Get("items");
    items.Set("[2].id", Json.FromString("B"));
    Io.Println(order.Get("items[2].id").AsString()); // A
    order.Set("items", items);
    Io.Println(alias.Get("items[2].id").AsString()); // B
    alias.Set("", Json.FromI64(7));
    Io.Println(order.TypeName()); // int
}
```

- 空路径替换根，包括原本是字符串、数字或 null 的根。中间节点类型不符会替换为所需容器；超出现有数组长度的空位补 null。
- 路径遵循读取规则：用 `items[2].id` 表示数组元素字段；末段的裸数字也可表示下标，非末段的裸数字是对象键。含点号的字面键用 `Json.Put`，不能用 Set 代替。
- 单次 Set 最多 128 个有效段，最多新增 1,048,576 个数组槽（包含填充项，跨层累计）。超过限制分别报 `json set path too deep` 或 `json set array growth limit exceeded`，原树不变。限制不是整个文档的内存上限。
- `Json.Keys` 对普通对象按键排序，对数组返回十进制下标字符串，对标量返回空数组。`Json.Len` 计算字符串的 Unicode 标量数，不是 UTF-8 字节数。普通 JSON 的紧凑输出和缩进输出均按键排序，独立 `Json.Order` 仍要求插入序。
- 复制子树的成本与内容大小相关。测试入口：[Wang 路径用例](../tests/JsonPaths.test.wang)、[子进程用例](../crates/wang-cli/tests/cli_tools.rs) 的 `json_root_writes_match_across_backends`。解释器、native 和归档均待集中验收，不能据此推断浮点格式或所有数值转换已一致。

### 普通 JSON 的数组下标

`Json.Get`、`Json.Has`、`Json.Set` 和 `Json.Remove` 及其方法形式只在方括号内裁去下标两端的 Unicode White_Space。比如 Wang 字符串 `"players[\u{3000}+01\u{00A0}].id"` 与 `"players[1].id"` 指向同一字段。下标可有一个 ASCII 加号和前导零，数字之间不能插入空白。补位和删除仍按数组位置处理；要区分显式 null 与缺失字段，用 `Has`，不能只看 `Get`。

路径外层和裸键不裁边。`Json.Put` 和 `Json.Order` 仍按字面键处理。U+FEFF、U+200B 和 NUL 都不是此处的空白。无效下标片段按原有规则跳过，并不保证整条路径失败；不要用它校验外部输入。旧原生程序如果依赖非 ASCII 空白使有效数字被跳过，请改用明确路径并重新构建。见[定向存档样例](../tests/fixtures/JsonPathSpaces.wang)。

## 普通 JSON 的回归边界

`tests/JsonPaths.test.wang` 验证代理对和 BMP 转义、重复键末值、显式 null、下标删除、数组压缩及缩进输出。畸形转义、孤立代理项、过深嵌套、残缺数字和输入尾随其他值需另测失败路径。不能据此推断全部数值范围和深拷贝语义一致。独立的 Wang 子集编译器使用自己生成的 C11 运行时，见[自举 JSON](selfhost-compiler.md#json队列数学与编码)。

## 保序调用面

`Json.Order.New/Parse/Set/Get/Has/Keys/Remove/Stringify` 使用字面量键（点号不表示路径），重复键保留首位置、末值。读取标量用 `AsI64/AsF64/AsBool/AsString`。解析拒绝非法转义、孤立代理项与超过 128 层的值；支持代理对和超过 255 字节的字符串。

原生使用带标签的整数槽（解析范围 −2⁶¹ 到 2⁶¹−1），小数尾数和指数有界；不承诺任意双精度数字最短往返、异常类型转换和循环对象序列化。对照用例：`crates/wang-core/stdlib/tests/JsonOrder.test.wang`。

### 原生保序值：仅限局部闭合用法

解释器保留原有动态值。原生端不能只凭 `Map<string, any>` 或 `any` 这一层表面类型识别 JSON 槽。原生 `New`、`Parse`、`Get` 的结果可以直接嵌套，或绑定为同步函数内不重写的局部别名；别名仍指向同一个对象。它们不是可由普通 Map 读写的容器。`Parse` 不强制根为对象，数组、标量和 null 可以保序序列化，只有对象支持键操作。缺失与显式 null 均可序列化为 null，用 `Has` 区分。

- 对普通 Map、未知来源的参数或未经证明的键/值，原生报 `E_NATIVE_ORDER_SOURCE`。首版的文本证明限字面量、受控的文本相加、保序 `AsString/Stringify` 结果及其稳定局部；循环内只特判字符串局部的 `s += s`。同名局部的其他赋值也可能使证明保守失效。数值和布尔写入使用具体字面量、数值取负、相应保序标量结果及其稳定局部。不能把现有保序槽直接回填到 `Set`。
- 将保序槽交给通用 Map 读取或写入、外部调用、字段、数组、返回或可重写位置，或在全局初始化、异步函数中使用保序调用，原生报 `E_NATIVE_ORDER_ESCAPE`。将 `Get` 结果强转为字符串仍按 `E_NATIVE_ANY_STRING` 处理。改用 `Json.Order.Get` 加具体 `As*`、`Has`、`Keys`、`Set` 和 `Remove`。
- 只需跨函数读取文本时可输出 `Stringify` 快照，快照不携带对象身份。调用边的输入字符串本身不会自动获得原生 `Parse` 证明；需要动态解析、传递身份或混用通用容器时，请保留 VM 路线，或用普通 `Json` 并接受按键排序。此限制没有引入可传递的独立保序类型。见[边界与验收](../openspec/changes/guard-native-ordered-slots/validation.md)。

## 嵌套资源清单

在解释器与 Windows x64 Cranelift 中，用 `Json.Has(doc, "packages.demo")` 判断条目，含 null 的键仍存在。`Json.Remove(doc, "packages.demo")` 原位删除，缺失中间键不改变原值。数组下标用 `[n]`；末段下标越界、父类型不正确或删除根值会报错。路径不转义点号，不能把含点的包名当成单个路径段。此项不改变对象键排序。复验：`wang test tests/PlayerMath.test.wang` 和同命令加 `--native`。
