# binary_float：大小端 binary16 / binary32 / binary64 数值字段

`import binary_float;`，不需要外部依赖。在现有 `bytes` 的 `offset: int32` 处读写两、四或八字节，不要求对齐，不依赖宿主字节序。binary16 和 binary32 的写入值与读取结果使用 `float32`；binary64 使用 `float64`。

| 类型 | 字节序 | 读取 | 写入 |
|---|---|---|---|
| binary16，2 字节 | 小端 | `read_float16_le` | `write_float16_le` |
| binary16，2 字节 | 大端 | `read_float16_be` | `write_float16_be` |
| `float32`，4 字节 | 小端 | `read_float32_le` | `write_float32_le` |
| `float32`，4 字节 | 大端 | `read_float32_be` | `write_float32_be` |
| `float64`，8 字节 | 小端 | `read_float64_le` | `write_float64_le` |
| `float64`，8 字节 | 大端 | `read_float64_be` | `write_float64_be` |

```wang
import binary_float;

fn main() {
    let frame = Bytes.New(10);
    frame[0] = 2;
    frame[9] = 9;
    binary_float.write_float64_be(frame, 1, -12.5);
    AssertEq(binary_float.read_float64_be(frame, 1), -12.5);
    AssertEq(frame[0], 2);
    AssertEq(frame[9], 9);
}
```

- 同宽数值及 binary16 读取保留有限值（包括次正规值）、正负无穷和零的正负号。数值 NaN 采用正向静默 NaN：binary16 为 `0x7e00`，binary32 为 `0x7fc00000`，binary64 为 `0x7ff8000000000000`。若要原样转发任意 NaN 位型，用 [binary](binary.md) 的两、四字节整数读写或全宽 uint64 入口，不要转成浮点。
- 负偏移、缓冲空间不足或超出范围时，read 和 write 都报 `binary: invalid field`。写入先检查整个窗口，失败时不修改目标，成功时只改两、四或八个目标字节。
- `binary_float` 以原 `binary` 的定宽字段和 `Math` 的对应宽度位转换实现，不经 float64 转换 binary32。禁用 `Math` 时不可导入 `binary_float`；只导入整数 `binary` 不需要 `Math`。
- 已验证 Windows x64 的源码 VM 和默认 Cranelift PE；旧源码归档证据仅见历史记录。WBC 归档覆盖随当前 `WANGWBC1` 套件核对，未对其他平台或 Wasm 作验证声明。

## 顶点坐标等两字节字段

`float16` 只出现在函数名中，指 binary16 存储格式，不是 Wang 新类型。例如两个 UV 分量共占 4 字节：

```wang
import binary_float;

fn main() {
    let packet = Bytes.New(5);
    packet[0] = 1;
    AssertEq(binary_float.put_float16_le(packet, 1, 0.125), 2);
    AssertEq(binary_float.put_float16_le(packet, 3, 0.75), 2);
    AssertEq(Crypto.HexEncode(packet), "010030003a");
    AssertEq(binary_float.read_float16_le(packet, 3), 0.75);
}
```

- `read_float16_le/be(data, offset)` 精确扩展为 float32。任意 NaN 都读成 `0x7fc00000` 表示的数值 NaN。
- `write_float16_le/be(data, offset, value)` 和 `put_float16_le/be(data, offset, value)` 从 **float32** 按最接近值舍入，中点取末位为偶数的结果。不是从 float64 直接舍入。有限输入的绝对值在 65504 到 65520（不含）时写最大同号有限值，达到 65520 时写同号无穷。最小正次正规值是 2⁻²⁴；绝对值不超过 2⁻²⁵ 时写同号零。NaN 写为 `0x7e00`，无穷保留符号。
- 窗口有效时 put 返回 2，即使有舍入或溢出。偏移非法或空间不足时返回 0，缓冲保持原样，可以更换窗口重试。每次检查只覆盖本字段；要一次写一对 UV，先像[顶点示例](../examples/HalfVertices.wang)一样检查 4 字节空间。
- 每字段只用整数和已有 Math 位转换，不构造中间字节缓冲。非正规范围的处理最多循环 11 次。需要保留任意 NaN 载荷时，用 `binary.read_le(data, offset, 2)` 等整数接口。
