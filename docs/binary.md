# binary — 定宽整数、变长编码与缓冲区

`import binary;`，无需清单依赖。缓冲类型可写为 `bytes` 或 `byte[]`，反射名是 `byte[]`。所有偏移从 0 开始，单位为字节，不依赖宿主字节序或对齐。

```wang
import binary;

fn main() {
    let header = Bytes.New(4);
    binary.write_le(header, 0, 3, 66051);
    header[3] = 255;
    AssertEq(Crypto.HexEncode(header), "030201ff");
    AssertEq(binary.read_le(header, 0, 3), 66051);
    AssertEq(binary.read_signed_be(header, 3, 1), -1);
}
```

| 操作 | 无符号 | 有符号二补码 |
|---|---|---|
| 小端读取 | `read_le` | `read_signed_le` |
| 大端读取 | `read_be` | `read_signed_be` |
| 小端写入 | `write_le` | `write_signed_le` |
| 大端写入 | `write_be` | `write_signed_be` |

读取参数是 `(data: bytes, offset: int32, width: int32)`，返回 `int64`。写入在这三个参数后加 `value: int64`，直接修改原缓冲。宽度限 1–8，非法窗口或值先报错，不静默截断；无符号 8 字节读取不能超过 9223372036854775807。需要完整无符号位模式时可按有符号值读写，或直接保留原始字节。

`xor_bytes(a: bytes, b: bytes) -> bytes` 对等长输入逐字节异或，返回独立副本。不是恒定时间密码学实现。`Crypto.HexEncode(data)` 也能编码原始缓冲及其 `memview`，不要求内容是 UTF-8；只有已知为文本时才用 `.AsString()`。

## 写入现有缓冲，失败不抛错

当包头空间或整数宽度取决于输入时，可以先尝试写入，再决定是否扩容或拒绝这条记录。以下四个入口都是 `(data: bytes, offset: int32, width: int32, value) -> int32`：

| 数值类型 | 小端 | 大端 |
|---|---|---|
| int64，二补码 | `put_int_le` | `put_int_be` |
| uint64 | `put_uint_le` | `put_uint_be` |

成功返回写入的字节数，即 width（1–8）。宽度或偏移非法、缓冲剩余空间不足、数值超出指定位宽时返回 0，不截断，不修改任何字节。8 字节无符号字段支持整个 uint64 范围。每次只检查自己的字段；连续写入多个字段不会自动撤销之前成功的调用。

```wang
import binary;

fn main() {
    let packet = Bytes.New(5);
    let n = binary.put_uint_be(packet, 0, 2, 300);
    if (n == 0) { Panic("invalid id"); }
    let m = binary.put_int_le(packet, n, 3, -257);
    if (m == 0) { Panic("invalid delta"); }
    AssertEq(Crypto.HexEncode(packet), "012cfffeff");
    AssertEq(binary.put_int_be(packet, 0, 1, 128), 0);
    AssertEq(Crypto.HexEncode(packet), "012cfffeff");
}
```

## 全宽定长与复制（已写待验）

固定八字节的 `read_uint64_le(data, offset)` / `read_uint64_be(data, offset)` 返回 uint64，写入对应 `write_uint64_le(data, offset, value)` / `write_uint64_be(data, offset, value)`。例如全 FF 不再需要先读成有符号值。上面原有的 int64 入口仍拒绝超限值。

`copy(dst, dst_offset, src, src_offset, length) -> bool` 以字节为单位。窗口有负数或越界返回 false，不作部分复制。允许重叠，不需要创建临时切片。零长度可以指向缓冲尾后的位置，但不能超过它。

完整的 16 字节块用 `Simd.Load` 读取值副本后再 `Simd.Store`，两端都不要求对齐或额外填充。向右重叠先搬高位，其他情况先搬低位；不足 16 字节的前缀或后缀仍逐字节处理。[Windows 局部对照](../openspec/changes/move-unaligned-buffer-blocks/verification.md)中的大块和 WAV 编码耗时明显下降；不能套用到短字段。该探针的 15 字节复制中位耗时增加约 6.9%，PE 文件增大 1024 字节。

需要直接读写数值 `float32` 或 `float64` 时，另行 `import binary_float;`，见[定宽浮点字段](binary-float.md)。原 `binary` 只处理整数或字节，不依赖 `Math`，保留包括任意 NaN 载荷在内的全部原始位。

## 按行复制像素或交错字段

```wang
import binary;

fn main() {
    // 源有两行 RGB，每行 3 字节，行间有 2 字节填充。
    let src = Crypto.HexDecodeBytes("ff0000eeee00ff00");
    let dst = Bytes.New(6);
    if (!binary.copy_rows(dst, 0, 3, src, 0, 5, 3, 2)) { Panic("short rows"); }
    AssertEq(Crypto.HexEncode(dst), "ff000000ff00");
}
```

`copy_rows(dst, dst_offset, dst_stride, src, src_offset, src_stride, row_bytes, rows) -> bool`。两个缓冲是 `bytes`，其他参数为 `int32`。偏移、步幅和行宽以**字节**计；步幅是相邻两行起点的距离，不是行间空隙。第 i 行从各自的 `offset + i * stride` 开始，只复制 `row_bytes` 个字节。目标行间的填充、前缀和后缀不变。源和目标可以是同一缓冲，即便步幅不同或交叉覆盖，结果也按调用前的源字节计算。

- 所有数值参数须非负，两侧偏移不能超过对应缓冲长度。满足这些条件时，零行或零宽返回 true，不读写数据。
- 非空时每侧步幅必须至少为行宽，最后一行的有效字节必须完整，不需要最后一行之后的填充。参数不合法或任一侧空间不足时返回 false，不会写入前面几行。修正参数或更换缓冲后可以重试。
- 非空复制耗时与有效字节总数成正比，不创建临时图像或行缓冲。调用时需自行排除并发读写冲突。负步幅、像素转换、图像文件解码均不在此接口范围内。

[图集示例](../examples/AtlasRows.wang)分别演示把紧密 RGBA 图块放到更宽的图集中、从交错 RGBA 提取连续的 alpha 通道。

## 变长整数（已写待验）

每字节低七位传数据，最高位表示后续还有数据，较低的组先发。只接受最短编码，最多十字节。无符号支持整个 uint64 范围；有符号是 ZigZag 再按无符号编码，不是带符号 LEB128，也不是把负 int64 的补码直接当 uint64。

| 操作 | 无符号 uint64 | 有符号 int64 |
|---|---|---|
| 编为独立 bytes | `uvarint(value)` | `varint(value)` |
| 写入已有缓冲 | `put_uvarint(data, offset, value)` | `put_varint(data, offset, value)` |
| 读一个字段（到缓冲末尾） | `read_uvarint(data, offset)` | `read_varint(data, offset)` |
| 只读指定字节窗口 | `read_uvarint_window(data, offset, count)` | `read_varint_window(data, offset, count)` |

```wang
import binary;

fn main() {
    let packet = Bytes.New(20);
    let n = binary.put_uvarint(packet, 0, 300);
    let m = binary.put_varint(packet, n, -150);
    let used = n + m;
    // 后面的空间可保留其他记录，不能补完本次逻辑窗口内的字段。
    packet.Set(used, 119);
    AssertEq(Crypto.HexEncode(packet.Slice(0, used)), "ac02ab02");
    AssertEq(binary.read_uvarint_window(packet, 0, 1).code, "truncated");
    let id = binary.read_uvarint_window(packet, 0, used);
    if (!id.ok) { Panic(id.code); }
    let adjustment = binary.read_varint_window(packet, id.size, used - id.size);
    Assert(adjustment.ok);
    AssertEq(adjustment.value, -150);
}
```

写入返回字节数，空间不足或偏移非法时返回 0 且目标不变。读取结果为 UVarint 或 Varint，检查 ok 后再取 value、size。size 是相对当前 offset 消耗的字节数，成功时至少 1，不吞掉后续字段。失败时 size 和 value 为 0，code 为：

- `invalid_offset`：旧入口的负偏移或超过缓冲末尾。
- `invalid_window`：窗口入口的负偏移、负长度或窗口超出缓冲。
- `truncated`：有效窗口内没有完整字段，包括合法空窗口；补齐后可以重试。
- `overflow`：第十个字节大于 1（含继续标志），超出 64 位。
- `non_canonical`：本可缩短的编码，例如 80 00。

窗口参数为 `int32`，按字节使用半开区间 `[offset, offset + count)`。先验证整个窗口再读；不切片、不复制载荷、不修改缓冲。第十字节的溢出规则只在该字节属于窗口时生效。返回的 `size` 仍相对当前偏移；旧入口仍读取到缓冲末尾。

实现只用 Wang 和 Bytes、Panic 等原语，不依赖套接字或 framing。分块与限额策略见 [framing](framing.md)，实用示例见[库存变动](../examples/StockDelta.wang)。窗口入口的解释器、WBC 归档与 Win64 证据待单次定向验收。

测试入口：`crates/wang-core/stdlib/tests/Binary.test.wang`，负例见 `crates/wang-core/tests/language.rs`。
