# soa：按列保存 int32 与 binary32 数据

`import soa;` 无需外部依赖。表是共享的可变对象，向量是可复制的值。完整程序见 [粒子位置更新](../examples/Soa.wang)。

```wang
import soa;

fn main() {
    let p = soa.int32_table(5, 2);
    p.store4(0, 0, Simd.Int32x4(1, 2, 3, 4));
    p.set(0, 4, 5);
    let x = p.load4(0, 0);
    p.store4(1, 0, Simd.Add(x, x));
    Io.Println(p.get(1, 3));
}
```

上例输出 8。两个字段按 `[x0 x1 x2 x3 x4][y0 y1 y2 y3 y4]` 存放，而不是交错排列。每个元素占 4 字节；小端连续，无填充。列首不保证 16 字节对齐，原生读写使用允许未对齐的 128 位访问。

- `soa.int32_table(rows, columns)`：非负行数、正列数；先检查乘法溢出，数据区不超过 2,147,483,647 字节。内存是否足够仍由宿主决定。只读字段 `rows`、`columns`、`data`；`data` 的内容可变。
- `get(column, row)` / `set(column, row, value)`：从 0 开始，字节偏移为 `4 * (column * rows + row)`。
- `load4(column, row)` / `store4(column, row, value)`：同列连续四行。整块必须在列内，不能借用下一列空间。余下 1–3 行用标量处理。加载后修改表不会改变先前的向量。
- 需要自定义字节布局时使用 [Simd.Load / Store](stdlib.md)，它们只检查字节范围，不理解列边界。向量逐通道运算回绕，不提供跨线程原子性。

## 复用布局与已有缓冲区

`soa.int32_layout(rows, columns)` 只计算容量，不分配数据区。返回的 `Int32Layout` 是按值复制的只读结构，包含三个 int32 字段 `rows`、`columns` 和 `size`（字节数）。逻辑布局 12 字节，对齐 4。最大合法单列为 536,870,911 行。

`soa.wrap_int32(layout, data)` 重新核对尺寸与 `data.Len()`，大小不完全相同就拒绝。返回的表与原始 Wang `bytes` 共享数据，不复制内容。两个表复用同一布局但传入不同缓冲区时数据独立；传入同一缓冲区时一方修改对另一方可见。表对象本身仍需分配，这不是对宿主指针的借用。

```wang
import soa;

fn main() {
    let layout = soa.int32_layout(7, 2);
    let data = Bytes.New(layout.size);
    let p = soa.wrap_int32(layout, data);
    Assert(p.try_fill(1, 0, 7, -2));
    Assert(p.try_add_scaled(0, 1, 0, 7, 3));
    AssertEq(p.get(0, 6), -6);
    Assert(!p.try_fill(0, 1, 7, 99));
    AssertEq(p.get(0, 6), -6);
}
```

## 一列中的字节窗口

`table.column_window(column, start, count)` 校验整表形状与缓冲区长度，再给出同一列 `[start, start + count)` 的 `start_byte`／`end_byte`。`Int32ColumnWindow` 为两个 int32 的值描述，大小 8 字节、对齐 4、偏移 0 和 4；不分配数据区。列号须合法，列末允许空窗口。跨列、负参数和不匹配的缓冲区报 `soa: invalid column window`，不会当成合法空窗口。

```wang
let table = soa.int32_table(5, 2);
let window = table.column_window(1, 2, 3);
let view = table.data.View().Sub(window.start_byte, window.end_byte);
view.Set(0, 41);
AssertEq(table.get(1, 2), 41);
```

在 **同一张表** 上建立的 memview 共享原缓冲区，视图长度为 `4 * count`，读写不复制负载。描述值自身不绑定所有者；不能把它当成类型级 Span、独占借用或传给不同布局的表。裸 `data.View().Sub` 仍是整块缓冲区的字节 API，不检查列边界。

## 批量更新

| 调用 | 对每行 i 的操作 |
|---|---|
| `try_fill(column, start, count, value)` | 将目标列第 i 行置为 value |
| `try_add_scaled(dst, src, start, count, scale)` | 写入 `dst[i] + src[i] * scale`，结果按 int32 回绕 |

两者操作半开区间 `[start, start + count)`，先检查所有列、行数和缓冲区长度。失败返回 false，整表保持不变。末尾的空区间合法，但列号仍需有效。源、目标可为同一列，每行用更新前的值计算一次。完整四行用 SIMD；末尾 1–3 行只读写各自的四字节，乘加用 int64 中间结果按 2³² 取模再转回有符号范围。成本随 count 线性增长，不分配临时列；不保证跨线程原子性。

## 不移动实体的稳定行索引

用 `table.try_order_rows(dst, key, start, count, descending) -> bool` 按一列的有符号 int32 键生成索引。前四个参数都是 int32，最后一个为 bool。适合按深度绘制粒子，同时保留模拟中的位置、速度和实体行号。

```wang
let t = soa.int32_table(7, 2);
t.store4(0, 2, Simd.Int32x4(3, -1, 3, -1));
Assert(t.try_order_rows(1, 0, 2, 4, true));
// 第 1 列的第 2 到 5 行现在是 [2, 4, 3, 5]。
let row = t.get(1, 3);
AssertEq(row, 4);
AssertEq(t.get(0, row), 3);
```

- 只覆盖 dst 列的 `[start, start + count)`。每个结果是**原表绝对行号**，不是相对于 start 的偏移。键列、其他列、目标列窗口外的字节都不变。共享后备缓冲的其他表也能看到新索引。
- descending 为 false 时按键升序，为 true 时降序。两种方向下，同键均按原行号升序。每次从原始行序建立索引，不读取旧索引作为次键。键列更新后，索引不会自动刷新。
- dst 和 key 必须是不同的合法列。表形状、缓冲容量、列号或行范围无效时返回 false，整表不变。合法空窗口返回 true，不改任何字节；单行写入该行号。
- 用目标窗口存放索引堆，直接比较键和行号，不做有溢出风险的减法或取负。非递归，最坏时间 O(count log count)，除目标列外算法辅助空间为常数。不要并发读写操作中的表；不承诺运行时零分配、原子可见性或帧耗时。

[粒子示例](../examples/Soa.wang) · [Windows x64 局部验证](../openspec/changes/order-soa-row-indices/verification.md)。

## 查询绘制层和插入位置

四个方法的前五个参数都是 `(index, key, start, count, descending)`，对应 `try_order_rows` 的索引列、键列、起点、行数和排序方向。列、位置、数量和查询键均为 int32，方向为 bool。**返回位置是索引列中的绝对槽号**。先从索引列读出原行号，才能取模拟数据；不是字节偏移，也不相对于 start。

| 方法 | 结果 |
|---|---|
| `is_ordered_rows(...)` | 完整检查，返回 bool。所有行号恰好覆盖窗口一次；键按指定方向排列，同键按原行号升序。 |
| `lower_bound(..., value)` | 升序第一个键 ≥ value 的槽，降序第一个键 ≤ value 的槽。 |
| `upper_bound(..., value)` | 升序第一个键 > value 的槽，降序第一个键 < value 的槽。 |
| `ordered_range(..., min_key, max_key)` | 选取闭区间内的全部键。两种方向都要求 min_key ≤ max_key。返回值 `Int32OrderRange` 的两个 int32 字段表示半开区间 `[start_slot, end_slot)`。 |

排序成功后可以直接查询。若索引来自外部，或键列、索引列可能被**共享缓冲区的其他别名**修改，先重新排序，或用相同参数完整检查一次，只有返回 true 才继续。查询时不要并发改表。检查成本为 O(count)，二分查询为 O(log(count + 1))。二分只校验访问到的行号，不能发现所有顺序错误或未访问的坏槽；返回值不是有效期凭证。四个方法均不写表，也不分配临时列。

```wang
let t = soa.int32_table(7, 2);
t.store4(0, 2, Simd.Int32x4(3, -1, 3, -1));
Assert(t.try_order_rows(1, 0, 2, 4, true));
Assert(t.is_ordered_rows(1, 0, 2, 4, true));
// 降序键为 3、3、-1、-1，索引列的有效槽是 [2, 6)。
let layer = t.ordered_range(1, 0, 2, 4, true, 3, 3);
AssertEq(layer.start_slot, 2);
AssertEq(layer.end_slot, 4);
AssertEq(t.get(1, layer.start_slot + 1), 4);
AssertEq(t.lower_bound(1, 0, 2, 4, true, 2), 4);
AssertEq(t.upper_bound(1, 0, 2, 4, true, 2), 4);
```

- 找不到目标时上下界重合，空区间保留插入点。若没有符合条件的槽，边界可为 `start + count`，不能解引用这个位置。合法空窗口的两个边界都等于 start。
- 表形状、后备长度、列号、窗口不合法，索引列等于键列，或查到的行号越出原窗口时，完整校验返回 false，边界查询返回 -1，区间查询返回 `(-1, -1)`。数值端点颠倒或任一边界失败时也不交付半个区间。
- 有符号键覆盖整个 int32 域，不需要对目标键加一或取反。查询结果只描述当前排列，键值改变后应重新获取。

## 定长 binary32 原始列

`soa.float32_column(rows)` 申请一个由 Wang 持有的定长缓冲区。每行使用正好 4 个连续小端字节，初始位型为 0。`get_bits(row)` 与 `set_bits(row, uint32)` 直接读写 IEEE-754 binary32 位型，不把数字强制转换为整数；符号零、无穷、次正规数以及 NaN 的符号和负载均原样保留。

```wang
let column = soa.float32_column(1000000);
column.set_bits(0, 1069547520); // 1.5 的 binary32 位型
AssertEq(column.get_bits(0), 1069547520 as uint32);
AssertEq(column.data.Len(), 4000000);
```

100 万行的有效负载是 4,000,000 字节，不包含列对象、缓冲区头部和 native 字节运行时使用的额外终止字节。越界行或伪造的长度在访问前报错。本节不代表 `[float32]` 改用相同物理布局。无需裸指针，原有 int32 列仍独立使用。

[Windows x64 VM 存储实测](soa-float32-vm-storage.md)分别核对了百万行的长度、容量、数据请求和固定开销。该样本中，列的 7 块固定元数据另占 310 字节，不含解释器临时请求。

需要按数值读取或写入时，在调用处显式使用这两个 Math 转换；原始列本身不依赖 Math：

```wang
column.set_bits(0, Math.Float32ToBits(1.5));
let value = Math.Float32FromBits(column.get_bits(0));
AssertEq(value, 1.5);
```

数值 NaN 经转换后统一为 `0x7fc00000`；如果需要保留 NaN 位型的每一位，直接用 `get_bits/set_bits`。

## 可选的 float32 数值读写

直接导入 `soa_float` 后，只在该模块内可用 `get(row)` 和 `set(row, value)` 扩展，行号是 `int32`，数值是 `float32`。这两个调用沿用原始列的行号与后备长度检查，不分配第二份列数据。也可显式调用 `soa_float.read(column, row)` 和 `soa_float.write(column, row, value)`。

```wang
import soa;
import soa_float;

fn main() {
    let column = soa.float32_column(2);
    column.set(0, 1.5);
    let first: float32 = column.get(0);
    soa_float.write(column, 1, first);
    AssertEq(column.get_bits(1), 1069547520 as uint32);
}
```

有模块白名单时，在原有 `soa` 及其依赖之外，需允许 `soa_float` 和 `Math`。启用别名不改变授权；若禁止 `Math`，只导入 `soa` 继续使用原始位接口。数值读写保留正零和负零的区别；读取 NaN 不会改写原始行，但把该数值再写到另一行时得到规范 NaN。保存文件中的原始 NaN 负载请复制位型，不要绕经数值。示例和权限见[小列测试](../crates/wang-core/stdlib/tests/SoaFloat.test.wang)与[隔离策略](../tests/fixtures/soa-float-policy/wang.toml.in)。

### 计算两段行的点积

直接算分时使用 `soa_float.dot(left, left_start, right, right_start, count)`，其返回 `Result<float32, int32>`。成功后可直接继续做 binary32 运算，例如在同错误类型的函数中使用 `let score = Result.Try(soa_float.dot(features, 8, weights, 0, 5));`。原有 `dot_bits` 仍返回 `Result<uint32, int32>`，对同一成功数值调用现有的 `Math.Float32ToBits`；两者共用左折叠、行窗口检查和 1/2/3 错误优先级，均不修改输入。

`soa_float.dot_bits(left, left_start, right, right_start, count)` 适合用一段权重给一段特征打分。两列都是 `soa.Float32Column`，起点和长度为 `int32`，单位是行而非字节。两段可以在同一列重叠。计算只读，不要在调用中途改动列数据。

```wang
// features 和 weights 已经填好。从第 8 行起取 5 个特征，权重从第 0 行起。
let score = soa_float.dot_bits(features, 8, weights, 0, 5);
let line: int64 = match (score) {
    Result.Ok(bits) => bits as int64,
    Result.Error(code) => (0 as int64) - (code as int64),
};
Io.Println(line);
```

返回 `Result<uint32, int32>`。成功时可用 `Math.Float32FromBits(bits)` 取数值。负长度先返回 `Err(1)`，左列存储或窗口不合法返回 `Err(2)`，右列不合法返回 `Err(3)`。起点可以等于行数，此时只能取零行。两段都通过检查才读取数据，空点积为 `Ok(0)`。示例中的负数只是用于输出错误码，API 不使用哨兵值。

从正零开始，每四行用 SIMD 算四个乘积，再按 0、1、2、3 的次序逐个累加；余下 0 到 3 行用标量处理。每次乘、加都单独舍入到 binary32，不使用融合乘加，也不把四组部分和最后相加。NaN 的结果位型为 `0x7fc00000`，不改写原列。这是[这项归约](../tests/fixtures/SoaBinary32Dot.wang)的运算次序约定，不承诺整个游戏跨平台确定、无分配或加速。

## 可复现的 10,000 帧粒子回放

[particle_replay.wang](../examples/ParticleReplay.wang) 用种子 233 初始化 8 个粒子的四列 `x/y/vx/vy`，输出 `帧号:加权X:加权Y`（权重 1 到 8）。默认仍以 `1, 2, 3` 循环推进整数时间。可传一个精确的 `0`、`1` 或 `2` 作为从该周期哪个位置开始的偏移；不传就是 `0`。这是样例输入，不是运行时模式或通用时钟接口。

令 `S(n) = 6 * (n / 3) + r * (r + 1) / 2`，其中 `r = n % 3`、除法取整数商。相位为 `p` 时，第 `n` 帧的累计时间是 `t = S(n + p) - S(p)`。每帧分别断言两轴加权和为 `6617 + 55*t` 与 `-8726 - 43*t`，因此不能只凭两后端输出一致便通过。

稳定验证的默认样例与数量不变，首尾记录仍是 `1:6672:-8769` 和 `10000:1106562:-868683`。比较器逐帧验证编号和记录格式，报告首个不同、缺失、多余或格式错误的帧及两端记录；记录相同仍核对原始字节。

Windows x64 专项命令在同一个源码 VM 和新生成的默认原生 PE 中注入相位 `2`，核对 10,000 帧与退出码。另用同一 PE 的相位 `1` 验证第 1 帧不一致，用一个改动的中间记录验证定位第 5,000 帧。

```powershell
pwsh -NoProfile -File scripts/verify-windows-particle-replay.ps1 -Wang ./target/debug/wang.exe
```

回放程序自身还会在输出每帧前核对 **8 行 × 4 列**。用独立固定的初值和速度按标量公式 `x₀ + t·vx₀`、`y₀ + t·vy₀` 求期望位置，并检查两列速度不变。每列读取从第 0、4 行开始的两个完整四行窗口，按 x、y、vx、vy 的列顺序和从 0 起的行号确定首处差异。失败时报帧、列、行、期望值和实际值，不输出失败帧。10,000 帧最多 30,000 个 tick，初始位置绝对值不超过 512，速度不超过 5；位置和加权和均在 int32 内，不依赖回绕。

[逐帧状态核对](../openspec/changes/verify-particle-replay-state/verification.md)能发现同一轴上相互抵消的位置变化和最后一帧的速度变化。[原始记录比较器](../openspec/changes/diagnose-particle-replay-first-frame/verification.md)仍然只看两轴加权和。仅凭输出不能重建所有状态，也不能证明任意游戏、浮点、调度、系统时钟、引擎或跨平台确定性。

## Windows 帧内分配与用时观测

[独立粒子样例](../benchmarks/wang/particle_frame/Kernel.wang)用固定的 130 行整数 SoA，同一个更新函数走 32 个完整 SIMD 组和 2 行标量尾部。用闭式计算逐行核对两个位置和速度，不改上面的回放金值，也不加入日常门禁：

```powershell
pwsh -NoProfile -File scripts/verify-windows-particle-frame.ps1 -Wang ./target/debug/wang.exe -Measure
```

- 不加 `-Measure` 只做时钟和分配专项。分配样例无计时或输出，在同一个新 Win64 PE 中比较仅初始化和 10,000 帧的 Wang arena 分配及释放计数；另用每帧创建缓冲区的对照证明计数能观察到变化。计数不覆盖 VM 自身、宿主分配或 RSS，也不是 `@NoAlloc` 的静态证明。
- 加 `-Measure` 时，源码 VM、历史 ABI2 归档 VM（旧源码归档格式已移除）、默认 Win64 PE 各先预热 256 帧，再记录 10,000 个帧更新耗时。样本缓冲区预分配，写样本、断言结果与打印均在计时区间外。另记录 10,000 对空时钟读取，按就近秩分别报告 p50/p95/p99 和最大值，不扣除两组分位数。
- 原始记录和汇总在本次临时目录。某次测量只反映这台机器、本次工具链和该固定负载；不是性能门槛、引擎整帧预算、停顿归因或全进程零分配证明。
