# `byte[]` 与 `memview` — 二进制一等公民

> 状态口径：`[implemented]` 表示解释器链路已通并有实机依据；`[partial]` / `[planned]` 按规格标注。规格见 [`../openspec/specs/stdlib-bytes/spec.md`](../openspec/specs/stdlib-bytes/spec.md)。
> 源码依据：`crates/wang-core/src/value.rs`、`types.rs`、`lexer.rs`、`parser.rs`、`ast.rs`、`checker.rs`、`interp.rs`、`builtins.rs`。

## 1. 为什么有这个类型

改动前 Wang 没有二进制类型，所有二进制都走**小写十六进制字符串**：`fs.read_bytes` 返回 hex、`fs.write_bytes` 吃 hex、net 二进制协议走 `tcp_send_hex/recv_hex`。代价是：

- 体积 **2× 膨胀**（1 字节 → 2 个 hex 字符）；
- 二进制必须先过 UTF-8 字符串，非法字节有损；
- 没有零拷贝视图，分片只能复制。

`byte[]` 是运行时一等字节序列；`memview` 是它的零拷贝窗口。本类型是后续 NET / 协议零拷贝的前置地基。

## 2. 类型

| Wang 类型 | 运行时表示 | 说明 |
|---|---|---|
| `byte[]`（别名标注名 `bytes`） | `Value::Bytes(Rc<RefCell<Vec<u8>>>)` | 拥有可变字节 buffer，引用计数共享 |
| `memview` | `Value::MemView(data, offset, len)` | 指向同一 buffer 的窗口，无独立副本 |

```wang
fn main() {
    let b: bytes = b"hello";
    let v: memview = b.view();
}
```

> 标注类型名当前写 `bytes`；类型显示名是 `byte[]`。`byte[]` 中缀标注写法为 [planned]（解析器类型标注尚不含方括号复合类型）。

## 3. 字面量

`b"..."`：转义规则与普通字符串一致，转义后按 UTF-8 编码成字节；**不做插值**。

```wang
let a = b"abc";
let b = b"A\x41\n";   // 0x41 0x41 0x0A，长度 4
```

`hex"..."` 字面量为 [planned]；十六进制构造当前用 `Crypto.HexDecodeBytes(hex)`。

## 4. 下标读写

- `b[i]` 读：返回字节值（`int64`，`0..=255`）。
- `b[i] = v` 写：写入 `0..=255` 的值。
- 越界（含负下标）**显式报错**，不静默截断、不回绕、不返回 0：

```text
byte[] index 3 out of bounds (length 3)
```

```wang
let b = b"abc";
Io.Println(b[1]);        // 98
b[1] = 120;               // b -> axc
```

### 可恢复的单字节读取

`Bytes.TryGetOption(buffer: bytes, index: int64) -> Option<uint8>` 先求值缓冲区，再求值下标，各只执行一次。负下标、空缓冲区和超出边界都返回 `Option.None()`，有效下标返回 `Option.Some(value)`，包括零字节。它只观察原缓冲区中的一个字节，不生成副本、视图或保留缓冲区的返回值。VM 和 Cranelift 使用现有的内联标量 Option；不扩展到 `memview`、动态值或宿主 ABI。禁用或裁剪 `Bytes` 时不可调用。需要越界立即报错时继续用 `b.Get(i)` 或下标。

~~~wang
fn read_or_missing(buffer: bytes, index: int64) -> int32 {
    return match (Bytes.TryGetOption(buffer, index)) {
        Option.Some(found) => found as int32,
        Option.None() => -1,
    };
}
~~~

## 5. 拷贝边界

| 操作 | 是否拷贝 | 说明 |
|---|---|---|
| 赋值 / 传参 | 否（共享引用） | 同一底层 buffer，写入互相可见 |
| `b.slice(start, end)` | **拷贝** | 左闭右开，返回独立 `byte[]` |
| `b.view()` | 否 | 整个 buffer 的 `memview` |
| `view.sub(start, end)` | 否 | 子窗口 `memview`，零拷贝 |
| `view.get(i)` / `view[i]` | 否 | 读底层 buffer |
| `view.set(i, v)` / `view[i] = v` | 否 | **写穿透**到底层 buffer |
| `string.as_bytes()` | **拷贝** | 独立 `byte[]` |
| `bytes.AsString()` / `memview.AsString()` | **拷贝**（合法 UTF-8 时） | 不可变字符串快照；非法 UTF-8 报首个坏序列的窗口内起点，不用替换字符 |

### 写穿透证据

```wang
let b = b"abcdef";
let v = b.view();
let w = v.sub(2, 5);
w.set(0, 120);   // 'x'
// b[2] == 120, v[2] == 120, w[0] == 120 —— 同一 buffer
```

视图越界报错：

```text
memview index 3 out of bounds (view length 3)
```

解释器视图持有底层 buffer 的强引用。Wang 目前暴露的 `byte[]` 与 `memview` 是定长的，允许就地写，不提供扩容或缩容方法。

### 异步边界：装入 `[any]` 不会复制视图

在 `async` 函数中调用同模块的非泛型同步函数时，如果该函数直接返回一个新建的 `[any]` 字面量，且检查器能在类型擦除前证明其中有原始 `memview`，调用处报 `E_VIEW_ASYNC`，不会执行。要传递独立数据，可用 `b.Slice(start, end)` 复制字节；原缓冲区后续的写入不会改动该副本。这个检查只覆盖可证明的直接字面量，不追踪任意嵌套集合、别名或后续写入，也不改变运行时行为。

## 6. 转换与互通

| 函数 | 入参 | 返回 | 失败 |
|---|---|---|---|
| `bytes.AsString()` / `memview.AsString()` | `byte[]` / `memview` | `string` | 非法 UTF-8：`bytes.as_string: invalid UTF-8 at byte {pos}`；从转换范围的第 0 个字节计，指向首个坏序列的起点 |
| `string.as_bytes()` | `string` | `byte[]`（拷贝） | 不失败 |
| `Crypto.HexEncode(value)` | `string`（检查期）；运行时另接受 `byte[]` / `memview` | hex `string` | 传 `byte[]` 仅解释器放行；AOT 类型打通为 [planned] |
| `Crypto.HexDecodeBytes(hex)` | hex `string` | `byte[]` | 非法 hex 报错 |

`byte[]` 与 `string` 不能直接 `+` 拼接；检查期报错，需先显式 `as_string()` / `as_bytes()`。

### 文本解码与原始字节

`Crypto.HexDecode` 和 `Crypto.HexDecodeBytes` 只裁输入首尾的 Unicode White_Space，允许大小写 hex 混写。空输入和全空白都会成功，结果长度为 0；奇数个数字、内部空白或非法数字（即使恰好一对）都会报错。U+FEFF 和 U+200B 不是可裁空白。`Crypto.Base64Decode` 使用标准字母表、规范填充和零尾位，不去空白、不改用 URL 字母表。三者遇到错误编码都不返回部分结果。

- 要文本：`Crypto.HexDecode` 和 `Crypto.Base64Decode` 对**已成功解码**的字节按 UTF-8 转换，非法序列用 U+FFFD 替换。NUL、BOM、组合字符都保留。例如 `Crypto.HexDecode("f09f4142")` 得到一个 U+FFFD 后接 AB。
- 要原始字节：`Crypto.HexDecodeBytes("f09f4142")` 返回全部 4 字节；标准带填充 Base64 可用 `baseenc.base64(true).decode(text)` 并先检查 `ok`。字节的 `AsString()` 是严格转换，不替换错误字节。
- 要文件：`fs.read_text_result` 读取整个文件，非法 UTF-8 返回 `IoError`。`io.read` 和 `fs.Reader.read_chunk` 每次按**输入字节数**独立替换，跨块切开一个合法字符也会损失信息。需要逐字节还原时用 `fs.read_byte_buf`，不要把替换后的文本再转回字节。

以 VM 为准。Windows 原生需使用修复后的运行时重建，并通过[同一组对照](../openspec/changes/verify-text-byte-ingress/verification.md)。旧产物不会自动更新。

## 7. IO 接驳

解释器新增真字节通路（不经 hex）：

| 函数 | 状态 | 说明 |
|---|---|---|
| `fs.read_byte_buf(path) -> byte[]` | [implemented] | 整文件读为原始字节，不经 hex / UTF-8 |
| `fs.write_byte_buf(path, bytes)` | [implemented] | 整文件写原始字节 |
| `Io.ReadBytes(handle, n) -> byte[]` | [partial] | Rust 内置已实现，尚未挂到 `io` 包 Handle 门面，端到端未测 |
| `Io.WriteBytes(handle, bytes) -> int64` | [partial] | 同上，返回写入字节数 |

既有 hex 通路（`*_hex`、旧 `fs.read_bytes`/`write_bytes` hex 字符串形式）保留兼容。二进制网络收发使用 `Net.TcpSendBytes` / `Net.TcpRecvInto` 及对应 UDP 入口，见 [net](net.md)。

## 8. 后端边界

- **解释器**：本 revision 的 `byte[]` / `memview` 全部能力在解释器实现。
- **native AOT（Cranelift）[partial]**：Windows x64 已覆盖分配、索引、独立切片、共享视图、UTF-8 校验、hex 解码、含 NUL 与非 UTF-8 数据的文件往返和 TCP/UDP 回环。此结论不延伸到 Wasm。
- **Linux x86_64 musl**：Kiri 内的 native `tests/conformance/buffers` 六组共 6,144 条通过。`fs.read_byte_buf` 按长度读取，不做 UTF-8 校验；`bytes.test.wang` 覆盖 NUL 与无效 UTF-8 文件往返。`tests/native-network.test.wang` 覆盖 TCP/UDP 字节与子视图，纯内存操作不引用文件或网络入口。
- **wasm**：触及即显式报不可用；wasm 冒烟本就是可选门禁。

## 9. 已知限制 / 非目标

- 无指针 / 借用模型；`memview` 是受所有权与引用计数约束的窗口，不是裸指针，也不依赖 GC。
- 无 for-each 迭代协议；遍历按下标区间。
- `b[2..5]` 中缀切片语法为 [planned]；当前用 `b.slice(2, 5)`。
- 视图越界即报错。当前没有可触发重分配的公开字节缓冲 API；不从该行为推断裸指针或未来可扩容容器的生命周期保证。
