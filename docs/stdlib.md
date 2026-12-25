# 标准库函数表

## 显式向量与布局

机器向量寄存器和固定对齐不能由普通 Wang 容器表达。无权限、无 I/O 的 `Simd` 原语按引用启用，不引入外部运行时或 C++。`int32x4` 是四个连续有符号 32 位整数，按参数顺序排列，载荷 16 字节、对齐 16 字节；并非对整个 VM 标签值或堆对象的大小承诺。

- `Simd.Int32x4(a: int32, b: int32, c: int32, d: int32) -> int32x4` 按值构造。
- `Simd.Add(a: int32x4, b: int32x4) -> int32x4`；`Simd.Sub`、`Simd.Mul` 同签名，逐通道 32 位回绕，不修改输入。
- `Simd.LessInt32(a: int32x4, b: int32x4) -> int32x4`：逐路有符号小于为 -1，否则为 0。
- `Simd.SelectInt32(mask: int32x4, yes: int32x4, no: int32x4) -> int32x4`：任一非零掩码选 yes 的整路，零选 no；参数从左到右各求值一次，不是惰性分支。
- `Simd.MaskBits(mask: int32x4) -> uint32`：非零通道 i 对应 bit i，lane 0 是最低位，结果 0..15。可接收整数或现有浮点有序比较所产生的掩码，也接受普通 int32x4。
- `Simd.Lane(v: int32x4, index: int32) -> int32` 要求 0..3 的整数字面量；`Simd.SizeOf(v: int32x4) -> int32` 和 `Simd.AlignOf(v: int32x4) -> int32` 都返回 16。
- `Simd.Load(data: bytes, offset: int32) -> int32x4` 与 `Simd.Store(data: bytes, offset: int32, value: int32x4) -> void`：普通 Wang 无法直接发出向量访存指令。连续 16 字节，小端，允许未对齐；负偏移或空间不足时先报错，不部分写入。列和行的边界由 Wang 内置包 [soa](soa.md) 检查。

```wang
fn main() {
    let data = Bytes.New(17);
    Simd.Store(data, 1, Simd.Int32x4(1, 2, 3, 4));
    let copy = Simd.Load(data, 1);
    data[1] = 0;
    AssertEq(Simd.Lane(copy, 0), 1);
}
```

`Simd.SizeOf` 和 `Simd.AlignOf` 只接受 `int32x4` 值，不是通用的类型反射接口。自定义 `struct Vector3 { x: float32; y: float32; z: float32; }` 的逻辑大小是 12 字节，对齐 4 字节。用 `wang layout point.wang --type Vector3 --json` 查询声明所在文件，不要用 16 字节的 `Simd.Store` 覆盖 12 字节的记录。类型键与布局指纹的区别见[语言基础](foundation.md)。

### 浮点寄存器向量

- `Simd.Float32x4(a: float32, b: float32, c: float32, d: float32) -> float32x4`按顺序构造四路 binary32。
- `Simd.AddFloat32(a: float32x4, b: float32x4) -> float32x4`和同签名的 `Simd.MulFloat32`逐通道做一次 binary32 运算，不修改输入，不自动融合。
- `Simd.AddFloat32Canonical`、`Simd.SubFloat32Canonical`、`Simd.MulFloat32Canonical`、`Simd.DivFloat32Canonical` 均接收两个具体 `float32x4`，按源码顺序各求值一次并返回 `float32x4`。普通同步受检路径按通道做一次 binary32 运算；算术 NaN 统一为 `0x7fc00000`，其余运算结果位不变，包括有符号零、次正规数与无穷。普通运算、按位复制及已有限制不变。
- `Simd.LaneFloat32(v: float32x4, index: int32) -> float32`只接受 0–3 的整数字面量。
- `Simd.LessFloat32(a: float32x4, b: float32x4) -> int32x4`：逐路有序比较，返回 `-1` 或 `0`；任一路有 NaN 时报错。
- `Simd.SelectFloat32(mask: int32x4, yes: float32x4, no: float32x4) -> float32x4`：零选 `no`，任意非零选 `yes`；按整路复制。三个参数按顺序求值，不是惰性分支。

- `Simd.LoadFloat32(data: bytes, offset: int32) -> float32x4` 与 `Simd.StoreFloat32(data: bytes, offset: int32, value: float32x4) -> void`：从连续的 16 个小端字节复制四路，或写回指定缓冲区。允许未对齐，一次校验整个范围，失败不部分写入。
- 直接读写保留每路 binary32 的原始位模式；浮点运算或显式提取成标量仍遵循数值规则。需要具体 `bytes` 缓冲区，不能用 `any`、`memview` 或裸指针。

类型的使用范围与示例见[语言参考](language-reference.md#定长向量与列布局)。

[编译期效果契约](effects.md)已覆盖受证的整数向量及部分按值浮点向量操作；不覆盖向量缓冲区读写、浮点比较与选择，或整数掩码流水线。无 I/O 不意味着一定满足 `@Pure`或 `@NoPanic`。

> **实现规则**：[内置库必须用 Wang 编写](implementation-policy.md)，源码位于 `crates/wang-core/stdlib/`。下表同时记录现有宿主命名空间和原语，不表示这些实现已全部迁移到 Wang。新增可由 Wang 表达的算法和库逻辑不得塞进后端。

> 源码依据：`crates/wang-core/src/builtins.rs`（`call_builtin` / `call_method` 分派）、`checker.rs`（签名与检查规则）。
> 调用方式：命名空间函数以 `ns.fn(...)` 形式调用，**不需要 import**；容器与字符串方法以 `receiver.method(...)` 调用。
> 配套：[`./language-reference.md`](./language-reference.md) 语法、[`./packages.md`](./packages.md) 包管理。

## 内置包 jsonwire

`import jsonwire;` 是纯 Wang 字节接口，不替代 JSON DOM：

- `scan_window(data, offset, length, max_input, max_depth, max_tokens)` 严格检查一个 JSON 值并记录原始字节区间。`decode_string_window(data, offset, length, max_input, max_output)` 只接受恰好一个带引号字符串，返回独立的解码字节。
- `quote_string_window(data, offset, length, max_input, max_output)` 以 JSON 转义输出一个 UTF-8 字符串。`quote_string_into(dst, offset, capacity, data, start, length, max_input, max_output)` 可在同一缓冲区的重叠窗口间写入，失败保持目标不变。
- `compact_window(data, offset, length, max_input, max_depth, max_tokens, max_output)` 只去掉词法单元外的空白；保留数字、转义、键顺序和重复键的原始拼写。成功返回独立字节；错误通过 `ok/code/at` 报告，不返回部分有效输出。

## 内置包 baseenc（已写待验）

`import baseenc;`，按字节处理，解码不经过 UTF-8，不依赖 `Crypto`。详见 [Base32 与 Base64 字节编码](baseenc.md)。

- `base64(padded: bool) / base64url(padded: bool) / base32(padded: bool) / base32hex(padded: bool) -> Codec`：显式选择字母表和是否要求规范填充。
- `Codec.encoded_len(length: int32) -> int32`：负数或结果过大返回 -1。 `Codec.encode(data: bytes) -> string`：结果过大时 Panic。
- `Codec.encode_window(data: bytes, offset: int32, length: int32) -> Encoded`：检查 ok、code、text。
- `Codec.decode(text: string) / decode_limited(text: string, limit: int32) / decode_window(data: bytes, offset: int32, length: int32, limit: int32) -> Decoded`：检查 ok、code、at、data；limit 是最大输出字节数，失败返回空缓冲，不做宽松解码。

## 内置包 checksum（已写待验）

`import checksum;`，输入为原始 bytes，校验值用非负 int64 表示。参见 [增量校验](checksum.md)。

- `crc32(data) / crc32c(data) / adler32(data) -> int64` 分别计算 IEEE CRC-32、Castagnoli CRC-32C、Adler-32。
- `new_crc32() / new_crc32c() -> Crc32`、`new_adler32() -> Adler32`。均支持 `write(data: bytes)`、`write_window(data: bytes, offset: int32, length: int32) -> bool`、`sum() -> int64`、`reset()`。
- `combine(suffix: int64, length: int64) -> int64` 使用同算法后缀校验值与字节数，返回拼接结果，不改变状态，参数非法返回 -1。

## 内置包 utf8 与 uri（已写待验）

- `import utf8;`：[UTF-8 字节与标量](utf8.md)。`width(point: int32) -> int32` 非标量返回 0；`encode(point: int32) -> bytes` 非标量返回空缓冲；`read(data: bytes, offset: int32) -> Scalar` 返回 point、size，失败为 -1、0。 `put_scalar(data, offset, point)` 写入现有缓冲，失败返回 0 且不修改数据；`read_window(data, offset, length)` 和 `Validator.feed_window(chunk, offset, length)` 只消费指定字节窗口。
- `valid(data: bytes) -> bool`、`first_error(data: bytes) -> int32`（成功 -1）、`count(data: bytes) -> int32`（失败 -1）。`validator() -> Validator`，`feed(chunk: bytes) / finish() -> bool`，`error_at() / completed() -> int64`。
- `import uri;`：[HTTP 引用与表单](uri.md)，依赖 utf8。`escape(text: string) / form_escape(text: string) -> string`；`unescape(text: string) / form_unescape(text: string) -> Decoded`，字段为 ok、code、value。
- `form(raw: string, max_pairs: int32) -> Form`，字段为 ok、code、pairs；`Form.values(key: string) -> List<string>`、`Form.text() -> string`、`Form.add(key: string, value: string)`。上限只在解析时生效，负数返回 invalid_limit。
- `parse(raw: string) / resolve(base: string, reference: string) -> Address`，保留原始转义，失败检查 ok、code；`Address.text() -> string` 组合原始各部分。只支持 HTTP(S) 及相对引用，不发送请求。

## 内置包 csvstream（已写待验）

`import csvstream;`，无文件或网络依赖。见 [CSV 分块与错误契约](csvstream.md)。

- `reader(delimiter: string, max_columns: int32, max_chars: int32, max_records: int32) -> Reader`。三个上限必须为正数。分别限制每条记录的列数、原始字符数、全流记录数。
- `Reader.feed(chunk: string) -> Batch` 和 `Reader.finish() -> Batch`。返回新完成的行，错误含逻辑记录号及列号。字段为字符串，不推断类型。
- `parse(text: string, delimiter: string, max_columns: int32, max_chars: int32, max_records: int32) -> Batch`。一次解析，失败不返回部分行。
- `encode_row(fields: ReadOnlyList<string>, delimiter: string) -> string`。至少一列，全部加双引号并追加 CRLF。非法分隔符、非正限额或零列编码属于调用错误，明确 Panic。

## 内置包 heap 与 timer（已写待验）

- `import heap;`：[heap](heap.md) 的 `min_queue() / max_queue() -> PriorityQueue` 创建稳定优先队列。`push(key: string, priority: int64) / change(key: string, priority: int64) -> bool`；`find(key: string) / remove(key: string) / peek() / pop() -> Item`，结果字段为 `ok: bool`、`key: string`、`priority: int64`。`priority_or(fallback: int64) -> int64` 只读取首项优先级，空时返回 fallback。`has(key: string) -> bool`、`len() -> int32`、`clear() -> void`。
- `import timer;`：[timer](timer.md) 的 `schedule(start_ms: int64, capacity: int32) -> Schedule`。时间值均为 int64 毫秒，键均为 string。`at(key, due_ms)`、`after(key, delay_ms)`、`every(key, delay_ms, period_ms)`、`move_to(key, due_ms)`、`cancel(key)`、`has(key)` 返回 bool。`now_ms()`、`next_due_ms()`、`wait_ms()` 返回 int64，后两者无任务时返回 -1。`len() -> int32`、`clear() -> void`。
- `Schedule.advance(now_ms: int64, budget: int32) -> Batch` 返回 `ok: bool`、`code: string`、`more: bool`、`events: List<Event>`。`Event` 含 `key: string`、`due_ms / late_ms / skipped / next_ms: int64`。只交付事件，不启动线程或执行回调。

## 内置包 flags（已写待验）

`import flags;`，`flags.parser(usage: string) -> Parser`；只解析传入的参数序列，不访问环境、不自动退出。见 [flags](flags.md)。

- `Parser.flag(name, short, help)` 定义开关；`option(name, short, label, help)` 定义单值，`many(name, short, label, help)` 定义多值；`require(name)` 标记必填。参数均为 string，返回 void；定义冲突报错。
- `Parser.usage() -> string` 按定义顺序生成说明；`parse(argv: ReadOnlyList<string>) -> Parsed`。错误由结果的 `ok/code/error/index` 表示，不返回已解析的部分值。
- `Parsed.has(name) -> bool`、`enabled(name) -> bool`、`get_or(name, fallback) -> string`、`all(name) -> List<string>` 按长名查询；`positionals` 保留位置参数。

## 内置包 yamlconfig（已写待验）

`import yamlconfig;`，`yamlconfig.parse(text: string) -> json`。用 Wang 解析单文档缩进配置，返回 Json 值树；重复键、非法缩进和不支持的结构报错。不是完整 YAML，也不替换正式 `Yaml.Parse`。详见[配置语法](yamlconfig.md)。

## 内置包 bigint（已写待验）

`import bigint;`，算法全部在 [bigint.wang](../crates/wang-core/stdlib/BigInt.wang)，不新增宿主原语。详见 [大整数契约](bigint.md)。

- `is_valid(s: string) -> bool`；`normalize(s)`、`abs(s)`、`neg(s)` 返回规范十进制字符串；`sign(s)`、`compare(a,b)` 返回 int32。
- `add(a,b)`、`sub(a,b)`、`mul(a,b)`、`div(a,b)`、`rem(a,b)`、`modulo(a,b)`、`gcd(a,b)`、`lcm(a,b)` 以两个十进制字符串为参数并返回字符串。`div_rem(a,b)` 返回 `Division`（quotient、remainder 两个字符串），除法向零截断，modulo 非负。
- `pow(s: string, exponent: int64) -> string`，指数非负；`from_base(s: string, radix: int32) -> string`、`to_base(s: string, radix: int32) -> string` 支持 2–36 进制。无效运算显式失败。

## 内置包 decimal（已写待验）

`import decimal;`，通过 `import bigint;` 共享整数算法。详见 [精确小数契约](decimal.md)。

- `is_valid(s: string) -> bool`；`normalize(s)`、`neg(s)`、`abs(s)` 返回规范小数串；`sign(s)` 和 `compare(a,b)` 返回 int32。
- `add(a,b)`、`sub(a,b)`、`mul(a,b)`、`rem(a,b)`、`pow(s, exponent: int32)` 的数值输入与结果均用字符串，幂指数非负。
- `round(s, places: int32, mode: string)`、`divide(a,b, places: int32, mode: string)` 返回指定小数位的字符串，模式为 toward_zero、away_zero、floor、ceiling、half_up、half_down、half_even、exact。

## 0. 可用性约定

- **native 构建**：`fs` / `net` / `ws` 系列在原生解释器可用；编译到 WebAssembly 运行时这些函数会报 `` `<ns>.<fn>` is not available in the WebAssembly runtime ``。容器方法在 native / wasm 均可用；运行时不提供 `gc` 命名空间或收集器 API（见 §14）。
- `json` 值在运行时是 `Rc<RefCell<serde_json::Value>>`，可经自由函数或值方法两种方式操作；对象按键排序，**不保留插入序**。`Json.Order.New/Parse/Set/Get/Has/Keys/Remove/Stringify/AsI64/AsF64/AsBool/AsString` 提供保序模型，键按字面量访问。Windows x64 native [partial]，浮点最短往返和大整数范围不保证，见 [JSON](./json.md)。
- 返回列中的 `int64` / `float64` / `bool` / `string` / `json` / `[T]` 对应 [`./language-reference.md`](./language-reference.md) §4 类型表。

## 0.1 内置官方包

以下包编译进编译器与 VM，`import` 即用，**不需要 `wang.toml` 依赖**，源码 VM / WBC 运行时 / native AOT / Wasm 共用同一份 Wang 源码：

| 包 | 导入 | 说明 | 文档 |
|---|---|---|---|
| bigint | `import bigint;` | 任意精度整数与进制转换（已写待验） | [bigint.md](./bigint.md) |
| decimal | `import decimal;` | 精确小数与舍入策略（已写待验） | [decimal.md](./decimal.md) |
| binary | `import binary;` | 大小端定宽字段、全宽 uint64、ZigZag、无符号变长整数和重叠复制（已写待验） | [binary.md](./binary.md) |
| binary_float | `import binary_float;` | 显式大小端 binary16/binary32/binary64 数值读写；Windows x64 源码 VM 和原生已验证；WBC 归档覆盖按 `WANGWBC1` 套件核对 | [binary-float.md](./binary-float.md) |
| framing | `import framing;` | 三种长度前缀、帧上限与分块解码（已写待验） | [framing.md](./framing.md) |
| baseenc | `import baseenc;` | Base32 / Base32hex / Base64 / Base64URL 严格字节编解码（已写待验） | [baseenc.md](./baseenc.md) |
| checksum | `import checksum;` | CRC-32、CRC-32C、Adler-32 与分块合并（已写待验） | [checksum.md](./checksum.md) |
| png | `import png;` | 限额、可复现的 RGBA8 PNG 输出，固定存储块，不含解码 | [png.md](./png.md) |
| minstd | `import minstd;` | 显式状态的 48271 兼容回放、对数跳步和有预算下标；不是安全随机源 | [minstd.md](./minstd.md) |
| hit2d | `import hit2d;` | int32 方向、闭线段相交及受限 SoA 多边形点选 | [hit2d.md](./hit2d.md) |
| wav | `import wav;` | 受限单/双声道 RIFF PCM16 检查与导出，不含播放 | [wav.md](./wav.md) |
| utf8 | `import utf8;` | Unicode 标量编解码与跨块校验（已写待验） | [utf8.md](./utf8.md) |
| uri | `import uri;` | HTTP 引用解析、转义与有序表单（已写待验） | [uri.md](./uri.md) |
| csvstream | `import csvstream;` | 分块读写分隔文本、引号与记录限额（已写待验） | [csvstream.md](./csvstream.md) |
| yamlconfig | `import yamlconfig;` | 单文档 YAML 配置子集（已写待验） | [yamlconfig.md](./yamlconfig.md) |
| flags | `import flags;` | 命令行选项、重复参数与帮助（已写待验） | [flags.md](./flags.md) |
| heap | `import heap;` | 稳定最小和最大优先队列（已写待验） | [heap.md](./heap.md) |
| timer | `import timer;` | 显式推进时间、取消和周期调度（已写待验） | [timer.md](./timer.md) |
| datetime | `import datetime;` | Joda-Time 风格不可变日期时间、格式化、ISO-8601、Duration | [`datetime.md`](./datetime.md) |
| cron | `import cron;` | 五字段 cron 解析、匹配、`next_after` / `next_matches` | [`cron.md`](./cron.md) |
| cli | `import cli;` | ANSI/真彩色、表格、进度条、Spinner、光标与超链接 | [`cli.md`](./cli.md) |
| stopwatch | `import stopwatch;` | 单调毫秒秒表、链式 start/stop/reset/restart、lap、秒与浮点秒 | [`stopwatch.md`](./stopwatch.md) |
| fs | `import fs;` | 沙箱化跨平台文件系统：读写、流式、元数据、目录遍历、原子写、能力令牌 | [`fs.md`](./fs.md) |
| io | `import io;` | 句柄/流 IO 门面：open/read/write/seek/close、整文件读写、gather/scatter、轮询 watch 原语；叠在 `fs` 同一套 `sys.*` 沙箱原语之上 | [`io.md`](./io.md) |
| os | `import os;` | 环境变量、参数、cwd、时钟、locale、stdio 桥接、平台名 | [`os.md`](./os.md) |
| sync | `import sync;` | 语言原生并发原语：Mutex/RwLock/Semaphore/CondVar/Once/WaitGroup/Barrier + AtomicI64/AtomicBool；解释器单线程语义，native 真线程 | [`sync.md`](./sync.md) |
| server | `import server;` | 线程化 TCP 服务 + 长度前缀二进制 RPC（echo / add）；集群原语 `[planned]` | [`server.md`](./server.md) |

内置包源码位于 `crates/wang-core/stdlib/`，注册表为 `crates/wang-core/src/builtin_packages.rs`。外部 Git 库与内置包是两条不同通道：常用基础能力进标准库，可选生态进 `libraries/` 独立仓库。

## 1. 全局函数（无命名空间前缀）

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `panic` | `msg: string` | `void` | 直接抛出运行时错误 | 用于不可恢复状态 |
| `assert` | `cond: bool` | `void` | 条件为假时报 `assertion failed` | 测试 / 前置条件 |
| `assert_eq` | `a`, `b` | `void` | 两值不等时报 `assertion failed: \`<a>\` != \`<b>\`` | 两侧类型需可比较 |
| `assert_ne` | `a`, `b` | `void` | 两值相等时报 `assertion failed: \`<a>\` == \`<b>\`` | 两侧类型需可比较 |
| `parse_i32` | `s: string` | `int32` | 解析为 32 位有符号整数 | 失败报错 `cannot parse ... as int32`；无 `str.` 前缀 |
| `parse_i64` | `s: string` | `int64` | 解析为 64 位有符号整数 | 失败报错 `cannot parse ... as int64` |
| `parse_f64` | `s: string` | `float64` | 解析为浮点 | 失败报错 `cannot parse ... as float64` |
| `ToString` | `v` | `string` | 将支持的值按显示形式转字符串 | 值结构请逐字段转换；向量可用 `Io.Println` 或插值 |

测试框架：`@test` + `wang test`，支持 `-j` 并行与 `@skip`；断言用 `assert` / `assert_eq` / `assert_ne` / `panic`。mock 当前有两层：`Mock.Set/get/has/clear` 按名称替换显式读取的测试值；接口替身用“接口 + 假类”（`examples/mock.wang`）。自动 mock 生成器仍未实现。

| 函数 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `Mock.Set` | `name: string, value` | `void` | 写入当前测试的 mock 值；native 同文件各用例也独立（已写待验） |
| `Mock.Get` | `name: string` | `string` | 读取字符串值；未注册/类型不符报错 |
| `Mock.GetI64` | `name: string` | `int64` | 读取整数值 |
| `Mock.GetBool` | `name: string` | `bool` | 读取布尔值 |
| `Mock.Has` | `name: string` | `bool` | 判断是否注册 |
| `Mock.Clear` | 无 | `void` | 清空当前 VM 的 mock 表 |

## 2. `io` 输入输出

### 2.1 内置 stdio 函数（无需 import）

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `Io.Print` | `v` | `void` | 输出到标准输出，**不换行** | |
| `Io.Println` | `v` | `void` | 输出到标准输出，末尾换行 | |
| `Io.Eprintln` | `v` | `void` | 输出到标准错误，末尾换行 | Windows x64 MSVC 原生仅接收 `string`，按 UTF-8 字节写入（保留 NUL）并追加一个 LF。其他类型需先显式转为支持的字符串。 |
| `Io.Flush` | — | `void` | 刷新输出缓冲 | |
| `Io.ReadLine` | — | `string` | 读取一行；EOF 返回空串 | |

### 2.2 `io` 内置包（`import io;`，句柄/流门面）

> 与 `fs` 的关系：`fs` 是沙箱文件系统包（路径 containment、能力令牌、元数据、目录、原子写）；`io` 是叠在**同一套 `sys.*` 原语**之上的句柄/流门面，不做第二套沙箱、不做第二套错误分类。越界仍返回 `SandboxViolation`，未授权仍返回 `PermissionDenied`。详见 [`io.md`](./io.md)。

| 函数 | 参数 | 返回 | 状态 | 说明 |
|---|---|---|---|---|
| `io.open` | `path: string, mode: string` | `Handle` | [implemented] | 模式 `r` / `w` / `a` / `rw`；`rw` 暂复用 reader 槽位 |
| `io.read` | `handle: Handle, max: int64` | `string` | [implemented] | 读最多 `max` 字节（UTF-8 有损替换） |
| `io.write` | `handle: Handle, data: string` | `int64` | [implemented] | 写一段，返回字节数 |
| `io.seek` | `handle: Handle, offset: int64, whence: int64` | `int64` | [implemented] | `whence`：0=起点，1=当前，2=末尾；返回新位置 |
| `io.close` | `handle: Handle` | `void` | [implemented] | 关闭句柄 |
| `io.read_all` | `path: string` | `string` | [implemented] | 整文件读为 UTF-8 字符串 |
| `io.write_all` | `path: string, data: string` | `void` | [implemented] | 覆盖写整文件 |
| `io.writev` | `handle: Handle, buffers: List<string>` | `int64` | [partial] | 聚合多段后一次 `write_all`；非真实 `writev(2)` iovec 散射 |
| `io.readv` | `handle: Handle, caps: List<int64>` | `List<string>` | [partial] | 逐段顺序读；每段一次 read 调用，非单次 `readv(2)` |
| `io.async_read` / `io.async_read_all` | `path: string` | `string` | [implemented]（**同步求值**） | 与 `read_all` 等价；无调度器、无状态机、无后台线程，阻塞调用流 |
| `io.async_write` / `io.async_write_all` | `path: string, data: string` | `void` | [implemented]（**同步求值**） | 与 `write_all` 等价；同上，禁止当非阻塞 IO 用 |
| `io.watch_snapshot` | `path: string` | `json` | [partial] | 取 `{size, modified, ...}` 快照（包装 `fs.stat`） |
| `io.watch_poll` | `path: string, prev: json` | `json` | [partial] | 对比上一快照，返回 `{changed: bool, current}`；只比 size+mtime |

> **watch 边界**：无 OS 事件订阅（无 FSEvents / ReadDirectoryChangesW / inotify），无后台线程；调用方自己驱动轮询循环。带回调的阻塞 `watch(path, cb, interval)` 循环为 `[planned]`。10 000 次轮询的实测 CPU 成本见 [`io.md`](./io.md)。
>
> **异步边界**：`async_*` 只是命名对齐未来异步 IO 的同步包装；Wang 当前 `async/await` 基线就是确定性同步求值（见 [language-reference.md](./language-reference.md) §12.1），真实线程池 / 完成端口 / 就绪队列为 `[planned]`。

## 3. `fs` 文件系统（仅 native）

> 新代码请用内置包 `import fs;`（见 [`fs.md`](./fs.md)）：带沙箱根、能力令牌、错误分类与流式读写。下表是早期底层 builtin，行为保持不变，未做沙箱约束。

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `Fs.ReadToString` | `path: string` | `string` | 整文件读为字符串 | wasm 不可用 |
| `Fs.WriteString` | `path: string`, `text: string` | `void` | 写字符串到文件 | wasm 不可用 |
| `Fs.Exists` | `path: string` | `bool` | 路径是否存在 | wasm 不可用 |
| `Fs.Remove` | `path: string` | `void` | 删除文件；目录递归删除 | wasm 不可用 |
| `Fs.CreateDirAll` | `path: string` | `void` | 递归创建目录 | wasm 不可用 |
| `Fs.ListDir` | `path: string` | `[string]` | 目录条目文件名，已排序 | wasm 不可用 |
| `Fs.Cwd` | — | `string` | 当前工作目录 | wasm 不可用 |
| `Fs.Canonicalize` | `path: string` | `string` | 规范化绝对路径 | wasm 不可用 |

## 4. `os` 运行环境

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `Os.Getenv` | `key: string` | `string` | 读环境变量；未设置返回空串 | |
| `Os.Args` | — | `[string]` | 命令行参数，不含启动器 | 解释器 `skip(2)`、native 产物 `skip(1)`；详见 [`os.md`](./os.md) |
| `Os.Platform` | — | `string` | 操作系统标识（`std::env::consts::OS`） | 如 `windows` / `linux` / `macos` |

## 4.1 `ptr` 原生内存（FFI 配套）

> 仅用于 `extern "dll"` 绑定与 COM 出参；语言运行时无 GC，不扫描/移动/回收指针，分配缓冲必须配对 `Ptr.Free`。语义与错误文本见 [`ffi.md`](./ffi.md) §4/§5。

| 函数 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `Ptr.Null` | — | `ptr` | 空指针 `0` |
| `Ptr.Alloc` | `n: int64` | `ptr` | 分配 `n` 字节零初始化可写缓冲；调用方负责 `Ptr.Free` |
| `Ptr.Free` | `p: ptr` | `void` | 释放 `Ptr.Alloc` 缓冲；二次 free / 非本分配报错 |
| `Ptr.Add` | `p: ptr`, `n: int64` | `ptr` | 指针字节偏移算术 |
| `Ptr.Cast` | `p: ptr` | `ptr` | 显式指针位宽转换，不做类型检查 |
| `Ptr.IsNull` | `p: ptr` | `bool` | `p == 0` |
| `Ptr.LoadU8` | `p: ptr` | `int64` | 读 1 字节无符号值 |
| `Ptr.LoadI32` | `p: ptr` | `int64` | 32 位读 |
| `Ptr.StoreI32` | `p: ptr`, `v: int64` | `void` | 32 位写 |
| `Ptr.LoadI64` | `p: ptr` | `int64` | 64 位读 |
| `Ptr.StoreI64` | `p: ptr`, `v: int64` | `void` | 64 位写 |
| `Ptr.LoadF64` | `p: ptr` | `float64` | 64 位浮点读 |
| `Ptr.StoreF64` | `p: ptr`, `v: float64` | `void` | 64 位浮点写 |
| `Ptr.LoadPtr` | `p: ptr` | `ptr` | 读指针槽（COM vtable 取值用） |
| `Ptr.StorePtr` | `p: ptr`, `v: ptr` | `void` | 写指针槽 |
| `Ptr.Resolve` | `dll: string`, `fn: string` | `ptr` | 解析 DLL 导出符号到裸地址；缺库 / 缺符号退出 1 |
| `Ptr.CallI32` | `fn: ptr`, `a0..a13: int/ptr` | `int64` | 裸函数指针调用，返回 32 位整型 |
| `Ptr.CallI64` | `fn: ptr`, `a0..a13: int/ptr` | `int64` | 裸函数指针调用，返回 64 位整型 |
| `Ptr.CallPtr` | `fn: ptr`, `a0..a13: int/ptr` | `ptr` | 裸函数指针调用，返回指针 |
| `Ptr.CallF64` | `fn: ptr`, `a0..a13: float64` | `float64` | 裸函数指针调用，浮点通道 |
| `Ptr.CallVoid` | `fn: ptr`, `a0..a13: int/ptr` | `void` | 裸函数指针调用，无返回值 |
| `Ptr.ReadCstr` | `p: ptr` | `string` | 读 NUL 结尾 UTF-8/ASCII 缓冲 |
| `Ptr.ToCstr` | `s: string` | `ptr` | 拷贝字符串并追加 NUL，返回 C 串指针 |
| `Ptr.ReadWide` | `p: ptr` | `string` | 读 NUL 结尾 UTF-16LE，最多 256 个码元（Cranelift 已写待验） |

## 4.2 `lib` 动态库句柄（FFI 配套）

> 跨平台动态库加载门面：Windows `LoadLibraryW`/`GetProcAddress`/`FreeLibrary`，
> Linux/Android/macOS `dlopen`/`dlsym`/`dlclose`。`lib.*` 当前仅解释器侧可用；
> native AOT 的 `extern "dll"` 绑定走运行时解析器（`wang_ffi_resolve`）。

| 函数 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `Lib.Open` | `name: string` | `ptr` | 打开（或复用缓存）动态库句柄；缺库报错含库名与平台明细 |
| `Lib.Sym` | `lib: ptr`, `name: string` | `ptr` | 解析符号地址；缺符号报错含符号名与库名 |
| `Lib.Close` | `lib: ptr` | `void` | 释放句柄；空句柄报错 |

## 5. `json`

### 5.1 自由函数

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `Json.Parse` | `text: string` | `json` | 解析 JSON 文本 | 非法 JSON 报 `invalid json: ...` |
| `Json.Stringify` | `j: json` | `string` | 压缩序列化为字符串 | |
| `Json.Pretty` | `j: json` | `string` | 带缩进序列化 | |
| `Json.Object` | — | `json` | 新建空对象 | |
| `Json.Array` | — | `json` | 新建空数组 | |
| `Json.Null` | — | `json` | JSON null 值 | |
| `Json.FromI64` | `n: int64` | `json` | 整数包装为 JSON 值 | |
| `Json.FromF64` | `n: float64` | `json` | 浮点包装为 JSON 值 | |
| `Json.FromBool` | `b: bool` | `json` | 布尔包装为 JSON 值 | |
| `Json.FromString` | `s: string` | `json` | 字符串包装为 JSON 值 | |
| `Json.AsI64` | `j: json` | `int64` | 取整数；浮点截断，字符串尝试解析 | 非数字报错 |
| `Json.AsF64` | `j: json` | `float64` | 取普通 JSON 数字；字符串裁掉两端 Unicode 空白后解析 | 非数字或非法字符串报错。普通原生端只接受已证文本范围，不使用近似结果 |
| `Json.AsBool` | `j: json` | `bool` | 取布尔；整数按非零转换 | 非布尔报错 |
| `Json.AsString` | `j: json` | `string` | 取字符串；null 为空串，其他按文本形式 | |
| `Json.Get` | `j: json`, `path: string` | `json` | 返回路径处的独立快照，修改不会写回原树 | 缺失返回 JSON null |
| `Json.Has` | `j: json`, `path: string` | `bool` | 路径是否存在 | |
| `Json.Set` | `j: json`, `path: string`, `value: json` | `void` | 路径写入快照，空路径替换共享根；缺失父容器自动补齐 | [路径和扩容限制](json.md)：128 段、单次新增数组槽 ≤ 1048576，超限报错 |
| `Json.Push` | `j: json`, `value: json` | `void` | 追加到数组 | 非数组报 `json.push requires an array` |
| `Json.Put` | `j: json`, `key: string`, `value: json` | `void` | 按字面键写入值快照 | 非对象报 `json.put requires an object` |
| `Json.Remove` | `j: json`, `path: string` | `void` | 按路径删除 | 根值不可删除 |
| `Json.Len` | `j: json` | `int64` | 数组长度 / 对象键数 / 字符串字符数 | 其他类型返回 0 |
| `Json.Keys` | `j: json` | `[string]` | 对象键名；数组返回下标字符串 | |
| `Json.Type` | `j: json` | `string` | 类型名：`null` `bool` `int` `float` `string` `array` `object` | |

### 5.2 json 值方法

与自由函数等价的链式调用形式。

例如 `Json.AsI64(Json.Parse(r#""42""#))` 和 `Json.FromString(" +0042 ").AsI64()` 都返回 42，不改变原字符串。普通 JSON 的字符串按 `ToI64()` 解析：仅裁去首尾 Unicode 空白，允许一个 ASCII 正负号，其余必须是至少一位 ASCII 数字，结果须在 int64 范围内。数字后缀、内嵌 NUL、溢出等会报告包含原文的 i64 解析错误。整数不会先转浮点；要拒绝小数而不是截断，请先用 `Json.Type` 检查类型。

缺失字段得到的 null、布尔值、对象和数组会报 `json value is not a number`。旧原生程序若依赖默认 0 或把布尔值当 0/1，应分别用 `Json.Has`、`Json.Type` 和显式分支处理。这项规则不适用于 `Json.Order.AsI64`。

| 方法 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `stringify` | — | `string` | 同 `Json.Stringify` |
| `pretty` | — | `string` | 同 `Json.Pretty` |
| `get` | `path: string` | `json` | 同 `Json.Get` |
| `has` | `path: string` | `bool` | 同 `Json.Has` |
| `set` | `path: string`, `value: json` | `void` | 同 `Json.Set` |
| `push` | `value: json` | `void` | 同 `Json.Push` |
| `put` | `key: string`, `value: json` | `void` | 同 `Json.Put` |
| `remove` | `path: string` | `void` | 同 `Json.Remove` |
| `type_name` | — | `string` | 同 `Json.Type` |
| `as_string` | — | `string` | 同 `Json.AsString` |
| `AsI64` | — | `int64` | 同 `Json.AsI64` |
| `AsF64` | — | `float64` | 同 `Json.AsF64` |
| `as_bool` | — | `bool` | 同 `Json.AsBool` |
| `len` | — | `int64` | 同 `Json.Len` |
| `keys` | — | `[string]` | 同 `Json.Keys` |

## 6. `yaml`

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `Yaml.Parse` | `text: string` | `json` | 解析 YAML 为 JSON 值；原生路径仅支持子集 | 非法双引号值报 `invalid yaml: ...` |
| `Yaml.Stringify` | `j: json` | `string` | 把 JSON 值序列化为 YAML 文本 | |

VM 的 `Yaml.Parse` 通过 serde_yaml 转为 JSON 值；Windows x64 自链接程序不是完整 YAML 解析器。原生平面映射的双引号值须在同一行闭合，引号内的井号是文本，闭引号后以空格或制表符分隔的井号才是注释。缺少闭引号、未知转义、引号后多余正文、原始 NUL 或无效的 Unicode 标量报 `invalid yaml:`，不交付部分结果。多行折叠不在此范围内。

例如 `Yaml.Parse(r#"name: "猫\0A\U0001F642""#)` 中的 `name` 是四个标量，UTF-8 十六进制为 `e78cab0041f09f9982`。转义 `\0`、`\x00`、`\u0000` 和 `\U00000000` 均产生一个 U+0000 而非字符串结束。YAML 的每个数值转义都必须独立表示一个标量；请用 `\U0001F642` 而不是 JSON 风格的两个代理转义。此说明不改变 [yamlconfig](yamlconfig.md) 的独立语法。

对不带行尾注释的单行普通值，Windows x64 原生读取器按完整值识别以下配置：

- 开关：`true`、`True`、`TRUE`、`false`、`False`、`FALSE`。用 `Json.AsBool` 读取；`false` 与缺少该字段不同。
- 整数：十进制 `[+-]?(0|[1-9][0-9]*)`，范围为 −9223372036854775808 至 9223372036854775807；`-0` 和 `+0` 都是整数零。VM 可接收更大的正整数（含无符号 64 位值）；超出原生有符号范围时，原生端报 `cannot convert yaml:`，不返回部分文档。需要跨后端保留更大的编号时，请使用双引号文本并以 `Json.AsString` 读取。
- 文本：`tree`、`flame`、`TrUe` 和 `16px` 不按前缀转换。`007`、`+007`、`-007` 保留符号和前导零；`"true"` 与 `"42"` 也是文本。此子集不承诺浮点、其他进制、空值或嵌套 YAML 的兼容性。

## 7. `math`

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `Math.Pi` | — | `float64` | 圆周率常量 | 无参 |
| `Math.Float32ToBits` | `x: float32` | `uint32` | IEEE-754 binary32 位解释，不是数值转换 | 数值 NaN 返回 0x7fc00000 |
| `Math.Float32FromBits` | `bits: uint32` | `float32` | IEEE-754 binary32 位解释，不是数值转换 | NaN 解释为静默 NaN |
| `Math.Float64ToBits` | `x: float64` | `uint64` | IEEE-754 binary64 位解释，保留有限值、无穷、次正规值和零的符号 | 数值 NaN 返回 0x7ff8000000000000 |
| `Math.Float64FromBits` | `bits: uint64` | `float64` | IEEE-754 binary64 位解释，不是数值转换 | NaN 解释为正向静默 NaN；原始载荷应留在整数或字节中 |
| `Math.Abs` | `x: float64` | `float64` | 浮点绝对值 | |
| `Math.ShiftLeft` | 已定型整数, 字面计数 | 同首参数类型 | 左移后按首参数位宽截断 | 计数 0 至位宽减一（含两端） |
| `Math.ShiftRight` | 已定型整数, 字面计数 | 同首参数类型 | 有符号补符号位，无符号补零 | 不接受运行期计数；保留 Math 模块策略 |
| `Math.Iabs` | `x: int64` | `int64` | 整数绝对值（wrapping abs） | |
| `Math.Min` | `a`, `b: float64` | `float64` | 浮点较小值 | VM、Win64 自链接：忽略单个 NaN，混合零取 -0 |
| `Math.Max` | `a`, `b: float64` | `float64` | 浮点较大值 | VM、Win64 自链接：忽略单个 NaN，混合零取 +0 |
| `Math.Imin` | `a`, `b: int64` | `int64` | 整数较小值 | |
| `Math.Imax` | `a`, `b: int64` | `int64` | 整数较大值 | |
| `Math.Floor` | `x: float64` | `float64` | 向下取整 | |
| `Math.Ceil` | `x: float64` | `float64` | 向上取整 | |
| `Math.Round` | `x: float64` | `float64` | 取最近整数，恰好半整数时远离零 | 保留有符号零；已是整数、无穷及 NaN 的值不变 |
| `Math.Sqrt` | `x: float64` | `float64` | 平方根 | |
| `Math.Pow` | `a`, `b: float64` | `float64` | `a` 的 `b` 次幂 | 正规底数 ±2^e、整数指数 [-2048, 2048] 的结果位型在 VM / Cranelift 相同，含次正规数、下溢符号零及溢出；其他输入沿用原求幂路径 |
| `Math.Fma32` | `a`, `b`, `c`: float32 | `float32` | 左到右各求值一次 | 精确 a×b+c 只做一次 binary32 最近偶数舍入，含次正规数、带符号零与规范 NaN；不融合普通乘加 |
| `Math.Exp` | `x: float64` | `float64` | 自然指数 e^x | |
| `Math.Log` | `x: float64` | `float64` | 自然对数 ln(x) | |
| `Math.Sin` | `x: float64` | `float64` | 正弦 | |
| `Math.Cos` | `x: float64` | `float64` | 余弦 | |
| `Math.Tan` | `x: float64` | `float64` | 正切 | |
| `Math.Atan2` | `y`, `x: float64` | `float64` | 二象限反正切 | |
| `Math.Random` | — | `float64` | `[0,1)` 随机浮点 | 与 `Random.Float` 同源；VM 按显式种子重放，native AOT 每进程首次抽样时用系统时钟播种，经 `wang_math_random` 实现 |

> Cranelift native AOT 已支持 `Math.Abs` / `Math.Sqrt` / `Math.Floor` / `Math.Ceil` / `Math.Round` / `Math.Sin` / `Math.Cos` / `Math.Tan` / `Math.Exp` / `Math.Log` / `Math.Atan2` / `Math.Pow` / `Math.Min` / `Math.Max`（入参按解释器口径转 double、返回浮点；[极值的 NaN 与零符号规则](numeric-failure-edges.md)），以及整数内建 `Math.Iabs` / `Math.Imin` / `Math.Imax`；`Math.Random`、`Random.Float`、`Random.Int` 也已进入 native AOT（共享每进程 xorshift64 流，`Random.Int` 在 `max <= min` 时返回 `min` 且不消耗抽样）。

两个 binary32 转换在 VM 和 Cranelift 上只计算一次参数，不调用 C 浮点库。保留有限值、次正规数、无穷和符号零；如需保留任意 NaN 的原始位型，请始终使用 uint32 与 [SoA 原始列](soa.md)，不要进入数值域。转换受 Math 模块策略约束。

## 7.5 `log` 日志

详见 [`logging.md`](./logging.md)。解释器端 [implemented]；Cranelift native 已镜像最小面（四级/占位符/双格式/固定时钟/条数滚动/二进制写），file appender 下比较 VM 与原生输出；大小滚动、console 镜像、结构化字段为 [partial]/[planned]。

| 函数 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `Log.Trace/debug/info/warn/error` | `template: string, ...args` | `void` | `{}` 占位符依次替换参数；占位符数与参数数不符运行期报错 |
| `Log.InfoFields` | `message: string, fields: json` | `void` | 带结构化字段 |
| `Log.Event` | `level, message: string, fields: json` | `void` | 指定级别记录 |
| `Log.Configure` | `path, level: string, max_bytes, max_files: int64` | `void` | 文件路径、级别、大小上限、保留份数 |
| `Log.SetFormat` | `"pattern" \| "json"` | `void` | 输出格式 |
| `Log.SetAppender` | `"console" \| "file" \| "both"` | `void` | 输出 sink |
| `Log.SetLogger` | `name: string` | `void` | `%logger` 名 |
| `Log.SetMaxLines` | `n: int64` | `void` | 条数滚动阈值，0 关闭 |
| `Log.SetClock` | `ms: int64` | `void` | 测试固定时钟；负值恢复宿主时钟 |
| `Log.Level` | — | `string` | 当前级别名 |

## 8. `time` 与 `random`

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `Time.NowMs` | — | `int64` | 当前毫秒时间戳 | |
| `Time.NowUs` | — | `int64` | 以本进程第一次读取为基准的单调微秒数，不是时间戳。Windows 原生用 QPC/QPF，POSIX hosted 用 `CLOCK_MONOTONIC`；原生 VM 默认用同一进程时钟 `Instant`；Rust 宿主可通过 `Host::monotonic_elapsed()` 为此项及 `Sys.OsMonotonicMs` 注入相同的经过时间。它不控制睡眠、任务期限或程序启动时机；wasm32 仍为毫秒×1000 的旧行为。 | Windows 自链 PE、VM 与 hosted AOT（macOS/Linux/Windows） |
| `Time.SleepMs` | `ms: int32` | `void` | 阻塞睡眠；负值按 0 处理 | native 真睡眠；wasm32 只作协作让出点，不保证时长 |
| `Random.Int` | `min`, `max: int32` | `int32` | `[min, max)` 随机整数；`max <= min` 返回 `min` | |
| `Random.Float` | — | `float64` | `[0,1)` 随机浮点 | |

### 8.1 `thread` 线程探测

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `Thread.Id` | — | `int64` | 当前逻辑线程 id | 主线程 1，工作线程从 2 开始，同一线程可处理多项任务；wasm32 恒为 `0` |
| `Thread.AvailableParallelism` | — | `int64` | 可用并行度 | native 取系统值，取不到返回 `1`；wasm32 恒为 `1` |
| `Thread.YieldNow` | — | `void` | 让出当前线程 | native 调用 OS yield；wasm32 排空 `wang func` 队列 |

`thread.*` 在 native 解释器与 Cranelift `build-bin`（Windows x64）可用；`thread.spawn` 走 Win32 `CreateThread`，堆分配带临界区，跨线程安全。

### 8.2 `channel`、`task`、`cancel`

`ch.TrySend(value: T) -> bool` 在一次临界区内检查容量并入队，不是就绪查询。返回 `true` 时接收方可以取到该项；已满或已关闭时立即返回 `false`。关闭前成功发送的项仍可按 FIFO 顺序取出。需要等待空位时用 `Send`。

这些是语言内置的并发原语，不是外部包；解释器、native 协程池与 wasm 单线程运行时共用同一 API。

| 函数 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `Channel.Create` / `Channel.Buffered` | `capacity: int32` | `Channel<T>` | 有界通道，容量至少 1 |
| `Channel.Unlimited` | — | `Channel<T>` | 容量 1,000,000 的通道 |
| `Channel.Rendezvous` | — | `Channel<T>` | 当前按容量 1 实现 |
| `Channel.Select` | `[left, right]`，两项为同一种整数 `Channel<T>` | `int32` | Windows x64 MSVC VM 和默认自链接 `--no-plugins`；返回首个就绪下标，不消费，关闭也算就绪；不受检 worker 返回 `-1` 而不等待 |
| `Task.Launch` | `fn`, `args...` | `Task` | 启动任务 |
| `Task.AfterMs` | `ms: int32`，0–60,000 | `Task` | 实验性 Windows x64 MSVC 定时任务，不占每任务 worker；原生 `--no-plugins`，详见 [定时任务](resumable-task-join.md#受检定时任务) |
| `Task.DeadlineFailureCode` | `Task` | `int32` | 实验性定时任务失败原因：0 无，1 时长越界，2 容量耗尽，3 服务不可用 |
| `Task.LaunchWith` | `CancellationToken`, `fn`, `args...` | `Task` | 绑定令牌启动 |
| `Task.Cancel` | `Task` | `bool` | 请求取消 |
| `Task.Join` | `Task` | `bool` | 等待结束；正常完成 `true` |
| `Task.IsDone` / `Task.IsCancelled` | `Task` | `bool` | 状态查询 |
| `Cancel.Token` / `Cancellation.Token` | — | `CancellationToken` | 创建令牌 |
| `Cancel.Cancel` / `Cancellation.Cancel` | `CancellationToken` | `void` | 取消令牌 |
| `Cancel.IsCancelled` / `Cancellation.IsCancelled` | `CancellationToken` | `bool` | 查询令牌 |

`Channel<T>` 方法：`send/sendBlocking`、`trySend`、`receive/recv`、`tryReceive/tryRecv`、`receiveOr`、`close`、`isClosed/isClosedForSend/isClosedForReceive`、`len/size`、`capacity`。`Task` 方法：`cancel`、`join/await`、`isDone`、`isCompleted`、`isCancelled`。`CancellationToken` 方法：`cancel`、`isCancelled`、`throwIfCancelled`。

`Send`、`SendBlocking` 和 `TrySend` 的目标负载必须已确定。未特化的泛型参数不能在负载表达式中隐式变成具体类型，未确定的 `Channel<T>` 也不能发送；编译器会在对应负载表达式上报告 `E_CHANNEL_PAYLOAD_TYPE`。请使用明确的负载类型，例如 `Channel<bool>` 与 `bool`。显式 `Channel<any>` 保留擦除语义；本规则不改变接收、关闭、背压或任务取消，也不把旧的 `TryReceive` 当作类型化 Option。

```wang
fn worker(ch: Channel<int>) {
    ch.send(41);
}

fn main() {
    let ch: Channel<int> = Channel.Create(1);
    let task: Task = Task.Launch(worker, ch);
    Io.Println("{ch.receive()} {Task.Join()}");
}
```

边界：负载只支持标量、字符串、数组和 `Channel` / `Task` / `CancellationToken` 句柄；取消是协作式的，循环体需要语句级检查点；wasm 上 `receive` / `join` 不能真正阻塞，无法推进时报错而不是卡死页面。详见 [`language-reference.md` §12.1](./language-reference.md#121-channeltask-与协作取消-implemented解释器--wasm)。

### 8.3 `rc` / `arc` / `weak` / `arena` 显式所有权原语

无 tracing GC 的单一引用计数模型。`rc<T>` 为单线程强引用，`arc<T>` 为跨线程原子强引用，`weak<T>` 为可升级弱引用，`arena` 为帧级 bump 分配、`end()` 一次性释放。详见 [`ownership.md`](./ownership.md)。

| 函数 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `Rc.New` | `value: T` | `rc<T>` | 单线程强引用句柄 |
| `Arc.New` | `value: T`（标量/字符串/数组） | `arc<T>` | 跨线程原子强引用；可变容器与对象句柄不可放入 |
| `Arena.Begin` | — | `arena` | 开启一帧 |

`rc<T>` / `arc<T>` 方法：`clone()`（计数 +1）、`get()`（取内层值）、`strong_count()`、`downgrade()`（产生 `weak<T>`）。`weak<T>` 提供 `strong_count()`；`Weak<int64>.Upgrade()` 返回 `Option<rc<int64>>`，存活时匹配 `Some`，过期时匹配 `None`。`arena` 方法：`alloc(value)`（返回槽位句柄）、`end()`（整帧释放）、`Len()`。`arenaref<T>` 方法：`get()`。

边界：强引用互持形成的环是设计内泄漏，直到进程或 arena 销毁；`weak<T>` 是唯一内置断环手段；`rc<T>` 不能隐式传给 `arc<T>` 参数（检查期报错）；本轮无借用检查器（属后续切片）。

## 9. `net` 网络（仅 native）

句柄（handle）为整数标识；`Net.Close` 释放句柄。wasm 运行时整组不可用。
Cranelift `build-bin --backend native` 已实测 Windows x64 Winsock 和 Linux x86_64 musl 的 TCP/UDP 回环。其他平台需独立验证。文本接口不代表可用字节视图；详见 [网络边界](net.md)。

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `Net.TcpListen` | `addr: string` | `int64` | 监听 TCP 地址，返回服务端句柄 | AOT 可用 |
| `Net.TcpAccept` | `server: int64` | `int64` | 接受连接，返回客户端句柄 | 阻塞；AOT 可用 |
| `Net.TcpConnect` | `addr: string` | `int64` | 主动连接 TCP 地址，返回句柄 | AOT 可用 |
| `Net.TcpSend` | `handle: int64`, `data: string` | `int32` | 发送字符串，返回字节数 | AOT 可用 |
| `Net.TcpSendHex` | `handle: int64`, `hex: string` | `int32` | 发送十六进制表示的原始字节；用于二进制协议（Postgres/MySQL/Kafka） | AOT 可用 |
| `Net.TcpRecv` | `handle: int64`, `max: int32` | `string` | 接收最多 `max` 字节（非 UTF-8 会被替换） | AOT 可用 |
| `Net.TcpRecvHex` | `handle: int64`, `max: int32` | `string` | 接收最多 `max` 字节并返回小写十六进制，字节精确保留 | AOT 可用 |
| `Net.TcpSendBytes` | `handle: int64`, `data: byte[]` / `memview` | `int32` | 直接从缓冲视图发出，零拷贝，返回发送字节数 | 解释器；Windows x64 / Linux x86_64 native 回环通过 |
| `Net.TcpRecvInto` | `handle: int64`, `buf: byte[]` / `memview`, `off: int64`, `len: int64` | `int32` | 直接读入调用方预分配缓冲的 `[off, off+len)` 窗口，返回实际读取字节数；对端干净关闭返回 0 | 解释器；Windows x64 / Linux x86_64 native 回环通过 |
| `Net.UdpSendBytes` | `handle: int64`, `addr: string`, `data: byte[]` / `memview` | `int32` | 直接从缓冲视图发出 UDP 数据报，零拷贝 | 解释器；Windows x64 / Linux x86_64 native 回环通过 |
| `Net.UdpRecvInto` | `handle: int64`, `buf: byte[]` / `memview`, `off: int64`, `len: int64` | `int32` | 直接读入缓冲窗口，返回实际接收字节数 | 解释器；Windows x64 / Linux x86_64 native 回环通过 |
| `Net.UdpBind` | `addr: string` | `int64` | 绑定 UDP 地址，返回句柄 | AOT 可用 |
| `Net.UdpSend` | `handle: int64`, `addr: string`, `data: string` | `int32` | 向指定地址发送 UDP 数据 | AOT 可用 |
| `Net.UdpRecv` | `handle: int64`, `max: int32` | `string` | 接收 UDP 数据报 | AOT 可用 |
| `Net.SetTimeout` | `handle: int64`, `ms: int32` | `void` | 为 TCP 流或 UDP 设置读超时（毫秒），非正值清除 | AOT 可用 |
| `Net.LocalAddr` | `handle: int64` | `string` | 本地地址 | AOT 可用 |
| `Net.PeerAddr` | `handle: int64` | `string` | 对端地址 | AOT 可用 |
| `Net.Close` | `handle: int64` | `void` | 关闭句柄 | AOT 可用 |

## 9.5 `server` 服务端与二进制 RPC

线程化 TCP 服务（acceptor + 每连接 worker OS 线程）+ 长度前缀二进制帧 RPC，复用上表零拷贝字节通路。集群发现 / 心跳 / 成员变更为 `[planned]` 接口冻结。完整 API、线格式、超时/取消、优雅关闭与压测见 [`server.md`](./server.md)。

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `server.bind` | `addr: string` | `int64` | 绑定监听地址，返回句柄 | 解释器；Windows x64 / Linux x86_64 native 回环通过，RPC 请求 1 字节至 16 MiB |
| `server.start` | `handle: int64`, `mode: string` | `void` | 起 acceptor/worker；`mode` ∈ `echo` / `add` | 同上 |
| `server.shutdown` | `handle: int64`, `drain_ms: int64` | `int64` | 停止接受 → 排空 → 强关；返回关闭耗时 µs | 同上 |
| `server.count` | `handle: int64` | `int64` | 在途连接数 | 同上 |
| `server.addr` | `handle: int64` | `string` | 本地绑定地址 | 同上 |
| `server.failures` | `handle: int64` | `int64` | OS 拒绝派生 worker 线程的次数 | 同上 |
| `server.frame` | `payload: byte[]` | `byte[]` | u32 LE 长度前缀封帧 | Wang 实现，已写待验 |
| `server.frame_len` | `header: byte[]` | `int64` | 读 4 字节 LE 长度 | Wang 实现，已写待验 |
| `server.pack_i64` | `a: int64`, `b: int64` | `byte[]` | 16 字节 i64 LE 对（`add` 入参） | Wang 实现，已写待验 |
| `server.unpack_i64` | `reply: byte[]` | `int64` | 读前 8 字节 i64 LE | Wang 实现，已写待验 |

## 10. `ws` WebSocket（仅 native）

基于 tungstenite；`ws://` 与 `wss://`（rustls + webpki roots）均可用；wasm 运行时不可用。

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `WebsocketListen` | `addr: string` | `int64` | 监听 WebSocket 地址，返回监听句柄 | 服务端；AOT 可用 |
| `WebsocketAccept` | `listener: int64` | `int64` | 接受连接并完成握手，返回客户端句柄 | 阻塞；AOT 可用 |
| `WebsocketConnect` | `url: string` | `int64` | 连接 WebSocket 地址，返回句柄 | 支持 `ws://` / `wss://`；AOT 仅 `ws://` |
| `WebsocketSend` | `handle: int64`, `data: string` | `void` | 发送文本帧 | AOT 可用 |
| `WebsocketRecv` | `handle: int64` | `string` | 接收文本帧 | 阻塞；AOT 可用 |
| `WebsocketDisconnect` | `handle: int64` | `void` | 关闭连接或监听器 | 同 `Net.Close` 分派 |

## 11. `reflect` 反射

目标名约定：类型用类型名（`Player`）；方法用 `Class.method`（`Player.heal`）。

这里的对象接口面向 `class`。`struct` 是只读数值记录，不进入对象反射表；不能通过 `Reflect.New` 构造、`Reflect.FieldSet` 修改或用 `Reflect.TypeOf` 探测记录值。需要静态声明与字段布局时使用 [`wang symbols` 和 `wang layout`](language-reference.md#18-参考命令)。

| 函数 | 参数 | 返回 | 说明 | 备注 |
|---|---|---|---|---|
| `Reflect.TypeOf` | `value` | `string` | 值的运行时类型名 | |
| `Reflect.Kind` | `target: string` | `string` | 目标种类：`type` / `method` 等 | |
| `Reflect.Fields` | `target: string` | `[string]` | 类型字段名数组 | |
| `Reflect.FieldType` | `target: string`, `field: string` | `string` | 指定字段的类型名 | |
| `Reflect.Annotations` | `target: string` | `[string]` | 目标挂的注解名数组 | |
| `Reflect.Has` | `target: string`, `anno: string` | `bool` | 是否存在某注解 | |
| `Reflect.Get` | `target: string`, `anno: string`, `key: string` | `string` | 取注解命名参数值；位置参数以 `"0"` `"1"` 为键 | |
| `Reflect.FieldAnnotations` | `target: string`, `field: string` | `[string]` | 字段级注解名数组 | 源码补充，见 `examples/Class.wang` |
| `Reflect.FieldGet` | `target: string`, `field: string`, `anno: string`, `key: string` | `string` | 取字段注解参数值 | 源码补充 |
| `Reflect.New` | `target: string` | 对象 | 仅当所有字段均有有效默认值时创建类实例：数值 0、bool false、空字符串、JSON null、空容器；动态 `any` 和 FFI 裸指针允许自身的空值 | AOT 要求类名字面量；类成员、枚举和所有权句柄等需用 `new 类名 { ... }` 显式初始化 |
| `Reflect.FieldSet` | `obj`, `field: string`, `value` | `bool` | 按字段名写值；字段不存在返回 `false`，不修改对象 | 已检查的具体 class 和字面字段名支持 AOT |

对于已检查的具体 class 和字面字段名，`Reflect.FieldSet` 按字段声明检查写入值，不能改写 `readonly` 字段。字段不存在时仍会先求值接收者和值，但不会写入其他字段。此规则不把动态字段名、擦除的接收者、未特化泛型或外部指针扩展成已证明的原生反射写入。

在 VM 中，动态字段名按接收者在当前工程中的实际类键查询，不按短类名猜测。同名类不能互用只读规则。类键未知、目标只读或声明槽与实际对象不符时拒绝写入；类中没有该字段时返回 `false`。这项检查不保证擦除值的动态类型，也不改变原生后端支持范围。

**只读元数据（Cranelift 已写待验）**：`Kind`、`Fields`、`Annotations`、`Has`、`Get`、`FieldType`、`FieldAnnotations`、`FieldGet` 按检查器快照查询，未命中返回空串、空数组或 `false`。支持字面量、变量及混合实参。调用副作用按顺序发生，不能因静态折叠跳过，数组每次独立。不会因此开放任意方法调用或动态类型构造。见[语言参考](language-reference.md)与[裁剪说明](native-retention.md)。

## 12. 容器构造函数

| 函数 | 返回 | 说明 |
|---|---|---|
| `List.New()` | `List<T>` | 新建空列表 |
| `Map.New()` | `Map<K, V>` | 新建空映射 |
| `Set.New()` | `Set<T>` | 新建空集合 |
| `Queue.New()` | `Queue<T>` | 新建空队列 |

### 12.1 `List<T>` 方法

| 方法 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `len` | — | `int64` | 元素个数 |
| `push` | `v` | `void` | 尾部追加 |
| `pop` | — | `T` | 弹出尾部元素；空列表报错 |
| `get` | `index: int32` | `T` | 按下标读取；越界报错 |
| `set` | `index: int32`, `v` | `void` | 按下标覆盖；越界报错 |
| `insert` | `index: int32`, `v` | `void` | 在下标处插入；越界报错 |
| `remove` | `index: int32` | `T` | 按下标删除并返回；越界报错 |
| `clear` | — | `void` | 清空 |
| `contains` | `v` | `bool` | 是否包含相等元素 |
| `join` | `sep: string` | `string` | 用分隔符拼接各元素显示形式 | 检查器当前仅对 `List<string>` 放行；native AOT 已实现 `List<string>` 拼接（一次性预分配、线性构造）；运行时支持任意元素 display 拼接 |
| `where` | `fn(T) -> bool` | 同容器 `T` | 过滤；谓词必须是命名函数引用 |
| `map` | `fn(T) -> R` | 同容器 `R` | 逐元素映射 |
| `any` / `all` | `fn(T) -> bool` | `bool` | 是否存在 / 是否全部满足 |
| `count` | 无 / `fn(T) -> bool` | `int32` | 长度或匹配数 |
| `first` | 无 / `fn(T) -> bool` | `T` | 首个元素 / 首个匹配；空或未命中报错 |

### 12.2 `Map<K, V>` 方法

| 方法 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `len` | — | `int64` | 键值对数 |
| `set` | `k`, `v` | `void` | 写入键值；存在则覆盖 |
| `get` | `k` | `V` | 取值；键缺失报错 |
| `get_or` | `k`, `fallback` | `V` | 取值；缺失返回 `fallback` |
| `has` | `k` | `bool` | 键是否存在 |
| `remove` | `k` | `V` | 删除并返回值；键缺失报错 |
| `clear` | — | `void` | 清空 |
| `keys` | — | `[K]` | 键数组 |
| `values` | — | `[V]` | 值数组 |

### 12.3 `Set<T>` 方法

| 方法 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `len` | — | `int64` | 元素个数 |
| `add` | `v` | `bool` | 加入元素；已存在返回 `false` |
| `has` | `v` | `bool` | 是否包含 |
| `remove` | `v` | `bool` | 删除元素；不存在返回 `false` |
| `clear` | — | `void` | 清空 |
| `values` | — | `[T]` | 元素数组 |

### 12.4 `Queue<T>` 方法

| 方法 | 参数 | 返回 | 说明 | 别名 |
|---|---|---|---|---|
| `len` | — | `int64` | 元素个数 | |
| `push` | `v` | `void` | 队尾入队 | `enqueue` 同义 |
| `pop` | — | `T` | 队首出队；空队列报错 | `dequeue` 同义 |
| `peek` | — | `T` | 查看队首；空队列报错 | |
| `clear` | — | `void` | 清空 | |

### 12.5 `string` 方法

大小写转换与系统语言区域无关，可扩展为多个标量（`"ß".ToUpper()` 得到 `"SS"`，`"İ".ToLower()` 得到 `i` 加组合点），但不做大小写折叠或 Unicode 规范化。此规则固定为 [Unicode 17.0 §3.13](https://www.unicode.org/versions/Unicode17.0.0/core-spec/chapter-3/)，不随 Rust 或系统附带的 Unicode 版本变化。例如 Unicode 18 新增的 U+0277 → U+A7DD 大写映射不适用于 Wang 的 Unicode 17 规则。

长度和位置按 Unicode 标量值计算，不按 UTF-8 字节、UTF-16 码元或用户可见字形计算。例：`"汉🙂a".Len()` 为 3，`.IndexOf("a")` 为 2，`.Substr(1, 1)` 为 `"🙂"`。要按字节处理，先调用 `.AsBytes()`。

`string` 不可变。变量可重新绑定，旧值不变；不支持 `s[i]`。例如 `"e\u{301}\0👩\u{200d}💻x"` 有 7 个标量、16 个字节。`IndexOf("💻")` 是 5，`Substr(4, 1)` 只取连接符 U+200D。组合附标和零宽连接符可能与相邻标量构成一个字素簇，按标量截取不保证保留整个字素。比较按无符号 UTF-8 字节的字典序，公共前缀相同则短串在前；NUL 不截断，`"e\u{301}"` 不等于 `"é"`。

`AsBytes()` 与 `Bytes.FromString` 生成独立可写副本。对上述例子，字节半开窗 `data.View().Sub(4, 15)` 与标量截取 `s.Substr(3, 3)` 对应；写视图会改变 `data`，但不改变 `s`、`data.Slice(4, 15)` 先前取得的副本或已转换的字符串。`AsString()` 只解码选定字节；若窗口切断了标量，报错位置相对于窗口起点，不补替换字符。

| 方法 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `Len` | — | `int32` | 字符数 |
| `Contains` | `needle: string` | `bool` | 是否包含子串 |
| `StartsWith` | `needle: string` | `bool` | 是否前缀匹配 |
| `EndsWith` | `needle: string` | `bool` | 是否后缀匹配 |
| `Substr` | `start: int32`, `len: int32` | `string` | 负数或起点超过字符数时报错；长度超过剩余字符数时截到末尾 |
| `Split` | `sep: string` | `[string]` | 分隔为数组；空分隔符逐字符拆分 |
| `Trim` | — | `string` | 去除首尾 [Unicode 17.0 White_Space](https://www.unicode.org/Public/17.0.0/ucd/PropList.txt)；保留内部空白、嵌入 NUL 和非空白边界字符，如 U+200B、U+FEFF |
| `ToUpper` | — | `string` | Unicode 17.0 默认完整大写 |
| `ToLower` | — | `string` | Unicode 17.0 默认完整小写（含希腊词尾 sigma） |
| `ToInt` | — | `int32` | 严格解析有符号十进制 int32 |
| `ToI64` | — | `int64` | 严格解析有符号十进制 int64 |
| `ToF64` | — | `float64` | 解析为 float64 |
| `Replace` | `from: string`, `to: string` | `string` | 替换全部匹配 |
| `IndexOf` | `needle: string` | `int32` | 子串首个字符下标；未找到返回 `-1` |
| `AsBytes` | — | `bytes` | 拷贝为字节序列；详见 [`bytes.md`](./bytes.md) |

`ParseI32(text)` 与 `text.ToInt()` 同义，`ParseI64(text)` 与 `text.ToI64()` 同义。只忽略首尾 Unicode White_Space，再接受一个可选的 ASCII `+` / `-` 和至少一位 ASCII 十进制数字。空输入、内嵌空白或 NUL、后缀、进制前缀及溢出均报错，不读取有效前缀后静默返回。允许各自宽度的最小负数。`ToF64` / `ParseF64` 以及任务失败作用域不在此改动范围内。

## 12.6 `byte[]` 与 `memview`

> 详见 [`bytes.md`](./bytes.md)。Windows x64 native 支持字节缓冲、切片、视图、文件往返和套接字窗口；其余目标须独立验证。

| 函数 / 方法 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `Bytes.New(n)` | `n: int32` | `byte[]` | 零填充新建字节缓冲 |
| `Bytes.FromString(s)` | `s: string` | `byte[]` | 拷贝字符串为字节序列 |
| `b.len()` | — | `int32` | 字节数 |
| `b[i]` / `b.get(i)` | `i: int32` | `int32` | 读字节（`0..=255`）；越界报错 |
| `Bytes.TryGetOption(b, i)` | `b: bytes, i: int64` | `Option<uint8>` | 一次受检原始字节读取；越界为 `None`，零字节为 `Some(0)`；按 `Bytes` 模块裁剪 |
| `b[i] = v` / `b.set(i, v)` | `i: int32`, `v: int32` | `void` | 写字节；越界报错 |
| `b.slice(a, b)` | `a: int32`, `b: int32` | `byte[]` | 左闭右开拷贝切片；越界报错 |
| `b.view()` | — | `memview` | 整缓冲零拷贝视图 |
| `b.as_string()` | — | `string` | UTF-8 解码；非法 UTF-8 报错，不替换字符 |
| `v.len()` | — | `int32` | 视图窗口长度 |
| `v.get(i)` / `v[i]` | `i: int32` | `int32` | 读视图窗口 |
| `v.set(i, x)` / `v[i] = x` | `i: int32`, `x: int32` | `void` | 写穿透到底层 buffer |
| `v.sub(a, b)` | `a: int32`, `b: int32` | `memview` | 子窗口零拷贝视图；越界报错 |
| `Crypto.HexDecodeBytes(hex)` | `hex: string` | `byte[]` | 十六进制解码为字节序列 |

## 13. 组合示例

### 13.1 加载 JSON 配置并回写

```wang
fn main() {
    let text = r#"{"name": "wang", "stars": 5, "tags": ["dev", "game"]}"#;
    let cfg = Json.Parse(text);

    Io.Println("name={Json.AsString(Json.Get(cfg, "name"))}");
    Io.Println("stars={Json.AsI64(Json.Get(cfg, "stars"))}");

    Json.Put(cfg, "version", Json.FromString("0.1.0"));
    Json.Set(cfg, "stars", Json.FromI64(6));

    Io.Println(Json.Pretty(cfg));
}
```

### 13.2 读取 YAML 配置并转 JSON 处理

以下示例使用 VM 的浮点解析和 YAML 写回；不是 Windows 原生平面映射子集的兼容性示例。

```wang
fn main() {
    let doc = Yaml.Parse("engine: wang\nhot: true\nratio: 1.5\n");
    Io.Println("engine={Json.AsString(Json.Get(doc, "engine"))}");
    Io.Println("ratio={Json.AsF64(Json.Get(doc, "ratio"))}");

    let out = Json.Object();
    Json.Put(out, "engine", Json.FromString("wang"));
    Io.Println(Yaml.Stringify(out));
}
```

### 13.3 TCP echo 服务端骨架（仅 native 构建）

> 依赖 `net.tcp_*`，WebAssembly 运行时不可用。下面骨架只做连接级回显，按接受顺序串行处理；`go` 协程已 `[implemented]`（基础，见 [`./language-reference.md`](./language-reference.md) §12），可后续改为每连接一个 `go` 启动流，但当前骨架未使用。

```wang
fn main() {
    var server: int64 = Net.TcpListen("127.0.0.1:9000");
    Io.Println("listening on 127.0.0.1:9000");

    var count: int32 = 0;
    while (count < 2) {
        var client: int64 = Net.TcpAccept(server);
        var data: string = Net.TcpRecv(client, 1024);
        Net.TcpSend(client, "echo: " + data);
        Net.Close(client);
        count += 1;
    }

    Net.Close(server);
}
```

编译检查（不启动监听）：

```text
wang check echo.wang
```

### 13.4 WebSocket 双进程回显（仅 native 构建）

服务端 `examples/WsEcho.wang`：

```wang
fn main() {
    let listener = WebsocketListen("127.0.0.1:18765");
    Io.Println("ws server listening");
    let client = WebsocketAccept(listener);
    let message = WebsocketRecv(client);
    Io.Println("recv={message}");
    WebsocketSend(client, "echo:{message}");
    WebsocketDisconnect(client);
    WebsocketDisconnect(listener);
}
```

客户端 `examples/WsClient.wang`：

```wang
fn main() {
    let client = WebsocketConnect("ws://127.0.0.1:18765");
    WebsocketSend(client, "hello");
    Io.Println("reply={WebsocketRecv(client)}");
    WebsocketDisconnect(client);
}
```

先启动服务端，再运行客户端；实测客户端输出 `reply=echo:hello`，服务端输出 `recv=hello`。公网 TLS 把 URL 换成 `wss://...` 即可，证书根由 webpki roots 校验；已用 `wss://ws.postman-echo.com/raw` 实测 `wss-ping` 回显。

## 14. 内存回收（引用计数，无收集器）

容器/对象经 `Rc<RefCell<..>>` 引用计数管理：无环对象在最后一个强引用释放时即时析构。Wang 不提供 tracing GC、mark-sweep、stop-the-world 或 `gc.collect` API；互相引用形成的环是**设计内泄漏**，存活至进程结束，需要用 `weak<T>` / 帧 arena / 所有权检查断环。

```wang
class Node {
    children: List<Node>,
}

fn main() {
    let kept = new Node { children: List.New() };
    kept.children.push(kept);
    Io.Println("reachable children={kept.children.len()}"); // 1

    {
        let a = new Node { children: List.New() };
        a.children.push(a); // 自环，不被回收（leak by design）
    }

    let plain: List<int> = List.New();
    plain.push(1);
    plain.push(2);
    Io.Println("plain len={plain.len()}"); // 2
}
```

实测 `wang run examples/MemoryModel.wang` 输出：

```text
reachable children=1
plain len=2
```

边界：运行时不扫描栈/堆引用、不做 mark-sweep、不移动或压缩对象；避免在长期运行的对象图中制造环引用。

## 15. `uuid`

| 函数 | 参数 | 返回 | 说明 | AOT |
|---|---|---|---|---|
| `Uuid.New` | — | `string` | RFC 4122 UUID v4（随机） | Win64 自链接 |
| `Uuid.V7` | — | `string` | UUID v7，前六字节是大端 Unix 毫秒数 | Win64 自链接 |

```wang
fn main() {
    Io.Println(Uuid.New());
    Io.Println(Uuid.V7());
}
```

两者返回 36 字符小写字符串。源码 VM 与 WBC 运行时使用进程内 `random_u64()`。默认 Win64 自链接的独立程序每次向系统申请随机字节；调用失败会报告 `uuid: system random source unavailable` 并停止，不返回固定值。其他原生目标需单独验收。

v7 的前缀取墙钟毫秒数的低 48 位。同一毫秒内顺序不固定，校时也可能造成倒退。两者都不保证唯一或密码学安全，不用于密钥、令牌或其他安全敏感标识。已有程序需用更新后的工具链重新构建，已保存的标识不会自动改写。

## 16. `crypto` 密码学基础

仅覆盖可组合的基础原语，不替代专用密码库；密码哈希（Argon2/bcrypt）仍为规划项。

| 函数 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `Crypto.Sha1(text)` | `string` | `string` | SHA-1 小写十六进制；仅用于 MySQL 等遗留协议，不要用于新密码存储 |
| `Crypto.Sha1Hex(hex)` | `string` | `string` | 输入十六进制原始字节，输出 SHA-1 十六进制；二进制协议用 |
| `Crypto.Sha256Hex(hex)` | `string` | `string` | 输入十六进制原始字节，输出 SHA-256 十六进制 |
| `Crypto.HmacSha256Hex(key_hex, msg_hex)` | `string, string` | `string` | 原始字节的 HMAC-SHA-256，输入输出均为十六进制 |
| `Crypto.Pbkdf2Sha256Hex(password_hex, salt_hex, iterations)` | `string, string, int64` | `string` | 原始字节的 PBKDF2-HMAC-SHA-256；SCRAM/MySQL 认证用 |
| `Crypto.Sha256(text)` | `string` | `string` | SHA-256 小写十六进制 |
| `Crypto.Sha512(text)` | `string` | `string` | SHA-512 小写十六进制 |
| `Crypto.HmacSha256(key, text)` | `string, string` | `string` | HMAC-SHA-256 小写十六进制 |
| `Crypto.Pbkdf2Sha256(password, salt, iterations)` | `string, string, int64` | `string` | PBKDF2-HMAC-SHA-256，输出小写十六进制；`iterations` 必须 ≥ 1 |
| `Crypto.Base64Encode(text)` | `string` | `string` | 标准 Base64 |
| `Crypto.Base64Decode(text)` | `string` | `string` | 解码为 UTF-8 字符串；非法 UTF-8 以替换字符呈现 |
| `Crypto.HexEncode(data)` | `string` / `byte[]` / `memview` | `string` | 字符串按 UTF-8 编码；缓冲区与视图按实际字节窗口转小写十六进制 |
| `Crypto.HexDecode(text)` | `string` | `string` | 十六进制转 UTF-8 字符串 |

```wang
fn main() {
    Io.Println(Crypto.Sha256("abc"));
    Io.Println(Crypto.Base64Encode("wang"));
    Io.Println(Crypto.HmacSha256("key", "data"));
    Io.Println(Crypto.Pbkdf2Sha256("password", "salt", 100000));
}
```

原生后端的 `Compress` 支持 gzip/zlib stored DEFLATE 及 Base64 往返，检查块长度和校验和，拒绝固定/动态 Huffman 块。解释器采用完整压缩库，不能假设编码字节逐字节相同，或原生端能解开所有外部流。

## 17. `compress` 压缩

二进制结果统一用 Base64 字符串承载，避免语言层引入未定义的 `bytes` 类型；解压返回 UTF-8 字符串（非法字节以替换字符呈现）。

| 函数 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `Compress.GzipBase64(text)` | `string` | `string` | gzip 压缩后 Base64 |
| `Compress.GunzipBase64(text)` | `string` | `string` | Base64 gzip 解压 |
| `Compress.ZlibBase64(text)` | `string` | `string` | zlib 压缩后 Base64 |
| `Compress.UnzlibBase64(text)` | `string` | `string` | Base64 zlib 解压 |

```wang
fn main() {
    let packed = Compress.GzipBase64("hello wang");
    Io.Println(Compress.GunzipBase64(packed));
}
```

AOT 已支持 `compress.*` 的 gzip/zlib 往返（stored DEFLATE；不解析外部压缩块）。

## 18. `http` 客户端与服务端

native 与 AOT 可用；Wasm 显式不支持。返回 `json` 对象：

```json
{"status": 200, "headers": {"content-type": "text/plain"}, "body": "..."}
```

| 函数 | 参数 | 返回 | 说明 |
|---|---|---|---|
| `Http.Get(url)` | `string` | `json` | HTTP/HTTPS GET；跟随重定向；非 2xx 也返回 status/body |
| `Http.Post(url, body)` | `string, string` | `json` | `content-type: text/plain; charset=utf-8` |
| `Http.Serve(port, handler)` | `int32, string` | `void` | 阻塞式 HTTP/1.1 服务端；每个请求调用 `handler(raw_request) -> string` |
| `Http.Method(request)` | `string` | `string` | 请求行方法，如 `GET` |
| `Http.Path(request)` | `string` | `string` | 请求路径，去掉 query |
| `Http.Query(request)` | `string` | `string` | 原始 query 串，不含 `?` |
| `Http.Header(request, name)` | `string, string` | `string` | 大小写不敏感读取请求头；缺失返回空串 |
| `Http.Response(status, content_type, body)` | `int64, string, string` | `string` | 只构造响应文本；各行用 CRLF，空行后接原始正文。`Content-Length` 按 UTF-8 字节计数，正文内的 NUL 也计入；不附加终止符 |

```wang
fn main() {
    let r = Http.Get("https://example.com/");
    Io.Println("status={Json.AsI64(Json.Get(r, "status"))}");
    Io.Println(Json.AsString(Json.Get(r, "body")));
}
```

`Http.Serve` 是阻塞式 HTTP/1.1 最小服务端：handler 收到原始请求文本（含请求行、头、正文），返回完整 HTTP 响应文本；返回非 `HTTP/` 开头的内容会自动包成 200 文本响应。`Http.Method/path/query/header/response` 提供基础路由与响应构造；没有路由表、中间件、连接池、超时、streaming 或 HTTP/2。`examples/HttpRouter.wang` 是按路径分发的示例。

```wang
fn handle(request: string) -> string {
    if (Http.Path(request) == "/health") {
        return Http.Response(200, "text/plain", "ok");
    }
    return Http.Response(404, "text/plain", "not found");
}

fn main() {
    Http.Serve(8080, "handle");
}
```

边界：客户端 GET/POST 在 native 解释器可用；AOT 支持 `http://` 的 GET/POST、`Http.Serve` 与路由 helper（端口必须为整数字面量，handler 必须同程序声明；TLS/`https://` 仍拒绝）；Wasm 返回不可用诊断。TLS 使用 rustls + webpki roots。

## binary（内置包）

直接 `import binary;`。整数按 1–8 字节读写，后缀 `le` / `be` 分别表示小端 / 大端，`signed` 表示二补码。原 read_le / read_be 无符号上限为 int64 最大值。范围错误在写入前失败。详见 [binary](binary.md)。

- `read_le / read_be / read_signed_le / read_signed_be(data: byte[], offset: int32, width: int32) -> int64`
- `write_le / write_be / write_signed_le / write_signed_be(data: byte[], offset: int32, width: int32, value: int64)`
- `xor_bytes(a: byte[], b: byte[]) -> byte[]`：等长缓冲逐字节异或，结果独立。
- `copy(dst: bytes, dst_offset: int32, src: bytes, src_offset: int32, length: int32) -> bool` 支持重叠，非法窗口不写入。
- `read_uint64_le / read_uint64_be(data: bytes, offset: int32) -> uint64`，`write_uint64_le / write_uint64_be(data: bytes, offset: int32, value: uint64)`。固定八字节，保留全部位。
- `uvarint(value: uint64) / varint(value: int64) -> bytes`；`put_uvarint / put_varint(data: bytes, offset: int32, value) -> int32` 返回写入字节数，失败为 0。有符号入口先做 ZigZag。
- `read_uvarint(data: bytes, offset: int32) -> UVarint`、`read_varint(data: bytes, offset: int32) -> Varint`，结果含 ok、code、size、value（分别为 uint64、int64）。只接受规范最短表示。

## framing（内置包，已写待验）

`import framing;`，只依赖 [binary](binary.md) 和内存原语。参见 [分块解帧](framing.md)。

- `frame_le / frame_be / frame_varint(payload: bytes) -> bytes`，前缀为无符号四字节小端、大端或变长长度。
- `decoder(format: string, max_payload: int32) -> Decoder`：格式为 `le`、`be`、`varint`，上限非负，错误配置 Panic。
- `Decoder.next(chunk: bytes, offset: int32) -> Step`，字段为 ok、ready、code、next、payload。一次最多返回一帧。`Decoder.finish() -> string` 返回空串表示成功，否则为错误码。
