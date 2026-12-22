# bigint — 有符号任意精度整数

**已写待验**，未宣称任一后端已通过。[源码](../crates/wang-core/stdlib/BigInt.wang)只用 Wang 实现，按内置包注册；无需 Git 依赖、宿主大整数命名空间或额外动态库。适合精确计数、进制和大整数计算，不是恒定时间的密码学实现。

```wang
import bigint;

fn main() {
    let n = bigint.pow("2", 128);
    Io.Println(n);
    let parts = bigint.div_rem("-17", "5");
    Io.Println(parts.quotient);
    Io.Println(parts.remainder);
    Io.Println(bigint.modulo("-17", "5"));
}
```

按契约应依次输出 `340282366920938463463374607431768211456`、`-3`、`-2`、`3`。这是期望值，不是执行记录。

## 值与操作

公开输入为字符串，避免 Wang 字面量在进入包之前受整型宽度或浮点精度限制。十进制允许可选的单个 ASCII 正负号和至少一个 ASCII 数字；不接受空格、下划线、小数点、指数或前缀。返回值不含前导零或正号，零始终为 `"0"`。传给其他函数前可用 `is_valid` 检查外部输入。

| API | 返回与边界 |
|---|---|
| `is_valid(s)`、`normalize(s)` | 十进制合法性 bool；规范化字符串 |
| `sign(s)`、`compare(a, b)` | int32：-1、0 或 1；比较数学大小而非字典序 |
| `abs(s)`、`neg(s)` | 绝对值、相反数 |
| `add(a, b)`、`sub(a, b)`、`mul(a, b)` | 精确加、减、乘 |
| `div_rem(a, b)` | 一次求出 `Division` 的 `quotient` 与 `remainder` 字符串；满足 a = b × q + r，且 abs(r) < abs(b) |
| `div(a, b)`、`rem(a, b)`、`modulo(a, b)` | 商向零截断，余数与 a 同号或为零；模始终在 [0, abs(b))，不受 b 的符号影响 |
| `pow(s, exponent: int64)` | 非负整数次幂，包括 0 的 0 次幂为 1 |
| `gcd(a, b)`、`lcm(a, b)` | 非负最大公约数、最小公倍数；gcd(0, 0) 为 0，含零的 lcm 为 0 |
| `from_base(s, radix: int32)`、`to_base(s, radix: int32)` | 基数 2–36；分别转成十进制、从十进制转出。字母输入大小写均可，输出小写，不带进制前缀 |

除 `is_valid` 外，非法数字、除零、负指数和非法基数会触发 `bigint:` 前缀的 Panic。内部以 10⁹ 为基数，低位在前。乘法每步进位，单次中间量不超过 10¹⁸−1。除法区分单块除数和逐块长除法；幂用平方乘。精度受内存、容器长度和执行预算约束。应用应限制不可信输入长度和指数。

## 分发和验收

无模块策略时直接 `import bigint;`。启用 allow 时须允许 `bigint` 及用到的宿主原语（如 `Bytes`、`List`、`ToString`、`Panic`），调用方本身的 `Io` 等另计。无需文件、进程、网络或时钟权限。内置注册不等于把此包加入所有程序：没有导入边的用户模块图与 WBC 打包镜像不应出现该包。VM 宿主仍携带标准库注册表。

集中验收输入：[算术与进制](../crates/wang-core/stdlib/tests/BigInt.test.wang)、[导入与归档](../crates/wang-core/tests/package_contracts.rs)、[失败与策略](../crates/wang-core/tests/stdlib_policy.rs)、[综合示例](../examples/Tests.test.wang)。需分别核对 VM、native 及归档重载；Wasm 按实验目标单列。
