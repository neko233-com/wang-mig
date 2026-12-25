# 局部紧密列表：PackedList<float32>

需要可增长、连续存储的二进制 32 位浮点序列时，在普通同步函数中显式选择 `PackedList<float32>`。普通 `List<float32>` 与 `[float32]` 的布局、赋值和 API 均不改变。

```wang
fn main() {
    let samples: PackedList<float32> = List.NewPackedFloat32(1);
    let other = samples;
    Assert(samples.TryPush(1.5));
    let saved = samples.Get(0);
    Assert(other.TryPush(2.0));
    other.Set(0, -3.5);
    Io.Println(saved);
    Io.Println(samples.Len());
}
```

这里 `saved` 始终是 1.5，`samples.Get(0)` 变成 -3.5，两种名字可见的长度和容量都变成 2。绑定不可改，内容可改。示例只创建一个所有者，别名不复制元素或保存数据地址。

## 边界

- 每个无注解、非泛型、非外部、同步自由函数最外层最多创建两个所有者。每次构造须显式写出类型，用 `let` 绑定；不同构造的长度、容量和后备存储各自独立。该层的直接 `let alias = samples;` 或同类型标注仍只引入原所有者的别名。调用另一个函数时，它拥有独立的局部存储。
- 构造需要内建 `List` 和 `Bytes` 均获准。底层存储不是 Wang 变量，不可拿到原始字节或视图。不可把列表本身当作参数、返回值、字段、容器成员、`any`、`List<T>`、可重绑变量、借用或异步状态。没有 `[]`；下标操作必须通过方法。VM 与 Cranelift native（Windows x64 自链接及 hosted macOS/Linux）支持这一层；受检任务帧拒绝，不是可导出的 ABI。
- `List.NewPackedFloat32(capacity: int32)` 以长度零创建。容量范围 0 到 536870910；非法容量或初始分配失败走错误路径，不返回可继续使用的空壳。正常离开函数时按构造逆序释放本次调用的所有者。
- `Len()` 和 `Capacity()` 返回以元素为单位的 `int32`。 `Get(index: int32)` 读出 `float32` 值副本，`Set(index: int32, value: float32)` 替换一项，不改变长度。范围为 `0 <= index < Len()`；越界报错，不以零代替。按源顺序将每个实参求值一次，随后才检查范围。
- `TryPush(value: float32)` 成功时追加并返回 `true`。空间用完时从 0 增到 1，此后翻倍，最后一次截到上限。达到上限或无法预留新缓冲时返回 `false`；追加本身不改原内容、长度、容量和别名关系。参数表达式已发生的效果不会回滚。
- 元素按 `Math.Float32ToBits` / `Math.Float32FromBits` 的数字语义存取，包括有符号零、无穷和规范化的 NaN（0x7fc00000）。要保留任意 NaN 位型请显式使用字节 API。

## 容量与费用

连续区域为 4 字节小端长度，后接容量个 4 字节小端槽。有效载荷是 `4 * Len()`，不是整个分配。首部、未使用的容量、运行时描述、终止字节和分配器开销另计。扩容保留原内容，在更新数据前可能同时占用新旧两块空间；确认成功后更新新槽，最后发布长度。VM 堆记录与 Win64 运行时分配器不同，不据此承诺通用零分配、操作系统立即回收或无内存峰值。

见[正常用例](../tests/fixtures/PackedFloat32List.wang)和[有限验证方案](../openspec/changes/add-checked-packed-float32-list/validation.md)。

## 作用域内按区间读取

已有局部列表时，可在嵌套块中创建一个不复制元素的 `PackedRead<float32>`：

```wang
{
    let rows: PackedRead<float32> = samples.ReadSpan(1, 2);
    Io.Println(rows.Get(0));
}
```

`start` 和 `count` 是两个 `int32` 元素数，不是字节。按从左到右各求值一次；求完后须同时满足 `0 <= start <= samples.Len()` 和 `0 <= count <= samples.Len() - start`。可在末尾申请零长度；读取只通过相对下标 `Get`，合法范围为 `0 <= index < rows.Len()`。Get 返回普通浮点值，不返回引用。

同一所有者一次只允许一个活跃只读区间；块内通过原名或任一列表别名调用 `Set` 或 `TryPush` 都被拒绝，即使不需要扩容。离开块（含 `break`、`continue` 和返回）后才可改动该列表；没有可保留到后续扩容的指针。这不是可传递值，不能作为参数、返回、装箱、另起任务或转换为 bytes/memview，也不能给区间本身起别名。普通独立函数创建自己的列表不受调用者区间影响。这种只读区间不表示通用借用或跨平台验收。

见[正常样本](../tests/fixtures/PackedFloat32ReadSpan.wang)及[验证方案](../openspec/changes/add-checked-packed-read-spans/validation.md)。

## 作用域内独占编辑

已有局部列表时，可在嵌套块中独占一段现有元素，不复制行，也不创建可逃逸的地址：

```wang
{
    let edit: PackedWrite<float32> = samples.WriteSpan(1, 2);
    let before = edit.Get(0);
    edit.Set(0, before * 2.0);
}
Io.Println(samples.Get(1));
```

`WriteSpan(start, count)` 的单位、顺序和范围与 `ReadSpan` 相同：先各求值一次，再按当前长度检查区间。零长度只允许 `Len()` 等合法的无访问用法；`Get` / `Set` 对它报告越界。独占期间只能通过该窗口使用 `Len()`、`Get(index: int32)` 和 `Set(index: int32, value: float32)`，按下述规则跨列复制或在当前窗口内复制，或在严格嵌套块中暂借一个子窗口。通过原列表或任一别名读写、读长度/容量、扩容或再借都在检查时被拒绝。只读区间仍允许原列表的 `Len`、`Capacity`、`Get`。

`Set` 先从左到右各求值一次，再验证窗口相对下标，只在成功后以现有 binary32 数字语义写一个槽；不会改长度、容量或范围外的值。已经发生的实参效果不回滚。退出词法块即结束该次独占，先前成功写入保留；也适用于循环跳转与提前返回。窗口本身不支持起别名、传参、存入容器、装箱、异步、反射或取得原始地址；没有通用视图 ABI，也不承诺通用借用或其他平台已验。

见[正常样本](../tests/fixtures/PackedFloat32WriteSpan.wang)及[单所有者独占窗口的验证](../openspec/changes/add-exclusive-packed-write-spans/verification.md)。

## 同一帧的两个独立列

一个所有者的窗口不限制另一个所有者。可在同一词法区间读取速度列并独占更新位置列；位置窗口存续时，若速度自己的窗口已结束，也可扩充速度列。两个窗口各自采用已有的相对下标与借用规则；通过别名再借同一所有者仍不允许。见[位置与速度更新样本](../tests/fixtures/PackedFloat32PairedFrame.wang)和[双所有者的定向验收方案](../openspec/changes/admit-paired-packed-float32-owners/validation.md)。不涉及普通 List、任意数量所有者、跨函数传递已借窗口或通用帧布局。

## 嵌套更新一小段位置列

在一个直接由列表创建的活动独占窗口内，可在严格嵌套的块中再借一个 `PackedWrite<float32>`：

```wang
{
    let positions: PackedWrite<float32> = samples.WriteSpan(1, 4);
    {
        let active: PackedWrite<float32> = positions.WriteSpan(1, 2);
        active.Set(0, active.Get(0) + 0.5);
    }
    Io.Println(positions.Get(1));
}
```

子窗口的 `start/count` 相对于父窗口，而不是列表。求值时父窗口仍可用，先检查相对范围，再计算绝对元素偏移。进入子窗口后，即使长度为零，父窗口和所属列表／别名也不可访问；另外的所有者及其已借窗口不受影响。离开子窗口后恢复仍处于词法作用域的父窗口；循环跳转和提前返回不会留下悬存子窗口。不允许同块再借、多层链、读窗口升级、将子窗口当值传递、或取得后备指针。见[正常位置列样本](../tests/fixtures/PackedFloat32WriteReborrow.wang)与[窄 Windows 验收方案](../openspec/changes/reborrow-packed-write-subwindows/validation.md)。

## 把活动粒子复制到另一列

已有独立列的活动读、写窗口时，可以调用 `dst.CopyFrom(reader, dstStart, srcStart, count)`。源必须是另一所有者的活动 `PackedRead<float32>` 名字，不能传普通值、原列表、别名句柄或暂停的窗口。目标也可以是活动写子窗口，但不能是仍暂停的父窗口。此调用不结束或传递借用。

三个 `int32` 元素数按从左到右求值一次，偏移分别相对于各窗口。源和目标的完整逻辑范围都对才开始复制，成功返回 `true`；越界正常返回 `false`，调用本身不写任何字节。两个有效空窗口位置（包括窗口末尾）可以成功且不读写元素。此前已发生的参数副作用不会回滚。

复制保留原有数值位（包括符号零、次正规数、已规范化 NaN），不复制窗口本身，不改两列长度或容量，不分配临时列。实参表达式的成本不归入复制保证。这不是同一所有者内的重叠移动、通用跨度或跨任务共享。见[活动区转移样本](../tests/fixtures/PackedFloat32CrossWindowCopy.wang)及[待验方案](../openspec/changes/copy-checked-packed-windows/validation.md)。

## 在活动窗口内就地整理

给定唯一活动的写窗口，可以用 `view.CopyWithin(dstStart, srcStart, count)` 将活动粒子向前压紧，或向后移出空间。偏移和数量都是相对于窗口的 `int32` 元素数，先从左到右各求值一次。两个完整范围及实际列表边界全部验证后才访问元素；超出范围返回 `false`，不写数据。合法的零数量和同位置复制不读取或写入元素。

重叠时效果等同于从调用前的源读取，目标之外不改变。复制的是现有 binary32 位，包括符号零、次正规数与已规范化的 NaN；长度、容量和词法借用不变，操作本身不分配临时存储。子窗口活动时仍不能使用父窗口。该操作不替代跨所有者的 `CopyFrom`，也不提供裸地址、通用视图或跨任务共享。见[验证方案](../openspec/changes/copy-within-checked-packed-window/verification.md)。

## 一次读写四个浮点元素

活动的 `PackedRead<float32>` 可调用 `Load4(offset: int32) -> float32x4`；活动的独占 `PackedWrite<float32>` 可调用 `Store4(offset: int32, packet: float32x4)`。偏移相对于窗口，以元素计。两个操作均要求 `Simd` 获准，不替代已有的 `Bytes` 和 `List` 能力。

先从左到右将实参各求值一次，再重新取得该次借用对应的实际存储。四个连续位置必须同时在窗口和所属列表已初始化长度内。否则走原有窗口越界错误，不接触任何一槽；之前的参数副作用不回退。位置按下标增序对应各 lane。写入沿用标量的 binary32 NaN 规范化，其他位型（含正负零）不变，也不更改长度或容量。

受检原生路径（Windows x64 自链接及 hosted macOS/Linux）以一次不要求对齐的四路内存读或写完成访问，不暴露后备地址；受检任务帧拒绝。此范围不包括其他元素类型、普通列表、裸地址、异步借用或公开 ABI。见[正常样本](../tests/fixtures/CheckedPackedFloat32Packets.wang)与[Windows 局部验收](windows-w95-validation.md)。

## 局部有符号行号与无符号标记

用 `List.NewPackedInt32(capacity)` 或 `List.NewPackedUInt32(capacity)` 和明确的 `PackedList<int32>` 或 `PackedList<uint32>` 创建所有者。读写窗口必须使用相同的元素类型。字段按既有四字节小端槽保存；`int32` 读出时保留符号，`uint32` 保留高位而不变成负数。它们不经过浮点转换，原有 float32 数值规则不变。

三种类型合计仍至多两个所有者；同类型的直接别名跟随原所有者扩容。活动窗口存续时不允许通过同一所有者或别名扩容，另一独立列不受限。只有同一元素类型才能 `CopyFrom`，即使槽大小一样也不会隐式解释位。没有任意泛型元素、可传给其他函数的窗口、可逃逸地址、异步借用、装箱或公开 ABI。见[Windows 定向验收方案](../openspec/changes/admit-packed-int32-and-uint32-lanes/verification.md)。
