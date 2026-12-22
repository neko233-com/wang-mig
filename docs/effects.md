# 编译期效果契约

效果契约是普通同步函数上的检查要求，不是优化提示。编译器在生成代码之前检查所有已加载模块中的标注，包含未被 `main` 引用的声明。只保留源码元数据的泛型类成员也检查标注位置，不能因未实例化丢掉契约。无法证明即拒绝，不能依靠 VM 回退绕过。

```wang
fn twice(n: int32) -> int32 {
    return n + n;
}

@NoAlloc @NoBlock @Pure @Deterministic @NoPanic
pub fn score(n: int32) -> int32 {
    var result = twice(n);
    if (n > 0) { result += 1; }
    return result;
}
```

局部变量允许修改。上例中 `twice` 不需要重复标注；检查器沿着解析后的函数标识检查实际函数体，而不是信任注解或根据名称猜测。把 `Time.SleepMs(1);` 放入 `twice` 也会使 `score` 的契约检查失败，错误定位在相应注解上，消息包含调用路径。检查同样覆盖实参、字符串插值、短路运算的右侧和条件分支。

## 可证明的范围

| 契约 | 检查内容 | 保守拒绝示例 |
|---|---|---|
| `@NoAlloc` | 不创建 Wang 堆对象或动态缓冲区 | 字符串值和插值、数组、对象构造 |
| `@NoBlock` | 不进入等待、调度、阻塞调用 | 休眠、锁、通道以及尚未证明进度的循环 |
| `@Pure` | 只依赖输入与局部值，不读写外部状态 | 全局变量、I/O、修改调用者对象 |
| `@Deterministic` | 给定相同输入，两次正常完成的计算结果不依赖时间、环境、调度或随机源 | 时钟、随机数、浮点运算 |
| `@NoPanic` | 不含已知的 Wang 运行时失败路径 | 动态或可能为零的整数除数、浮点有序比较（NaN）、断言、索引 |

首版采用共同白名单，因此某些实际上安全的函数也会被拒绝：

- 接受普通、同步、非泛型的命名函数，支持跨模块直接调用。基础值是整数、布尔、枚举及 `int32x4`。除各自限制外也允许浮点和字符串。允许局部赋值、算术、比较、条件、返回；循环不在 `@NoBlock` 范围内。
- 基础向量白名单包括 `Simd.Int32x4`、`Simd.Add`、`Simd.Sub`、`Simd.Mul`、`Simd.Lane`、`Simd.SizeOf`、`Simd.AlignOf`。仅 `@NoAlloc` 还允许按值的 `float32x4` 和 `Simd.Float32x4`、`Simd.AddFloat32`、`Simd.MulFloat32`、`Simd.LaneFloat32`。不允许整型或浮点向量的字节缓冲区读写；不据此扩大其他效果。
- `@NoPanic` 的整数除法/取模（含复合赋值）只放行按检查宽度已知非零的字面量或折叠常量；对有符号 `-1` 保守拒绝，不推断一般变量范围。已检查的具体 `float32` / `float64` 除法、取模和局部 `/=`、`%=` 可以通过，包括除数可能为零；无穷、NaN 和有符号零不是 Wang 运行时失败。操作数和辅助函数仍须通过证明，浮点有序比较仍拒绝。
- 仅 `@Deterministic` 可构造、局部使用和返回 1–4 个字段全为 `int32` 的非泛型扁平值结构。读字段时，用声明所在模块的完整类型键核对字段名和 `int32` 类型。检查覆盖字段的来源和每个初始化表达式，不能把时钟读数藏在未被读取的字段中。值结构形参、字段写入、嵌套记录、类与引用不在此范围内。
- 该契约还可证明已定型 `int32` 和 `int64` 之间的显式互转。检查包括操作数内的调用，并要求实际转换位宽与上下文结果一致。需要更宽位数时，先读出 `int32` 字段，再显式写 `as int64`。确定性不保证缩窄时不丢位，仍需按业务范围先检查。
- 除上述特例外，不接受聚合类型或类型转换。全局状态、方法与动态分派、FFI、任务、下标、模式匹配、递归和超过 64 个函数的直接调用链也拒绝。所有限制均应用到未标注的被调用者。
- 契约针对 Wang 函数体，不涵盖调用方求实参的开销、模块初始化、VM 管理帧的内部存储、宿主资源耗尽或已有调用栈。它们不承诺硬实时、零机器指令开销或跨线程安全。`@Pure` 本身不保证函数一定返回或不会失败。`@Deterministic` 也不保证任务在外部取消前完成，或多个任务按相同顺序调度。固定种子必须是显式输入，不使用环境随机数或时钟。

Windows [位置积分用例](../tests/NoallocFloat32x4HotLoop.wang)通过源 VM、历史 ABI2 归档 VM（旧源码归档格式已移除）和独立 PE 验证。PE 在 `WANG_AOT_MEMSTATS=1` 下的 Wang arena 分配事件为零，创建 class 的对照例大于零。VM 的 `live_slots` 只观察当前线程受追踪的存活容器／对象；它不是分配次数，也不计参数 `Vec`、解释器帧或 OS 内存。

## 诊断与验证

名称区分大小写，契约不接受参数。多个契约独立检查。其他用户注解保持原语义。

| 诊断码 | 原因 |
|---|---|
| `E_EFFECT_UNPROVEN` | 函数或其传递调用不在证明范围内 |
| `E_EFFECT_TARGET` | 标在类型、字段、方法、全局、extern、泛型或异步函数等不支持的位置 |
| `E_EFFECT_ARGUMENTS` | 传入了位置参数或命名参数 |
| `E_EFFECT_UNSUPPORTED` | `@MainThread`、`@HotReloadable` 目前无法保证，明确拒绝；`@ThreadSafe` 由任务捕获安全通行证管理（冻结 send-safe 记录），字段/方法级 `@ThreadSafe` 仅在 `@ThreadSafe` 声明内作为标记接受，普通声明上的字段/方法级标注仍报本码 |

保存上例为 `score.wang` 后可用 `wang check score.wang` 检查。正反例见 [effect_contracts.rs](../crates/wang-core/tests/effect_contracts.rs)，固定种子整数序列的 VM/原生对照见 [`p0-deterministic-seed.test.wang`](../tests/P0DeterministicSeed.test.wang)。规格见 [effect-contracts](../openspec/specs/effect-contracts/spec.md)。
