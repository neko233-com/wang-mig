# 显式所有权原语：`rc` / `arc` / `weak` / `arena`

> 解释器 [implemented]。Windows x64 与 Linux x86_64 Cranelift [partial]：局部整数 `rc` / `arc` / `weak`、帧 `arena`、退出作用域及循环跳转的释放、任务传入 `Arc<int>`、失效弱引用升级为空均有回归。非整数负载、通用句柄重赋值、跨帧逃逸与任意容器内嵌句柄不在保证范围，不能视为完整借用检查或所有路径无泄漏。
> 本页只描述 S1 落地的运行时句柄；借用检查、所有权转移、生命周期标注属后续切片，见 [`ownership-model.md`](./ownership-model.md)。

## 1. 内存模型

`let r = Rc.New(2);` 与 `let a = Arc.New(2);` 从实参推断载荷，`Get()` 返回 `int`，不需要先从 `any` 转型。

Wang 本轮只有**单一引用计数**模型，**全语言没有 tracing GC**：

- 无环对象随最后一个强引用离开作用域即时释放；
- 强引用互持形成的环是**设计内泄漏**，存活到进程退出或所属 arena 销毁；
- 不做栈扫描、不做堆压缩、不做循环收集器；
- 编辑器/渲染临时数据走**帧 arena**；长期对象用 `rc`（单线程）或 `arc`（跨线程）。

## 2. `rc<T>` — 单线程强引用

```wang
let a: rc<int> = Rc.New(100);
let b: rc<int> = a.clone();        // 计数 +1
Io.Println("{a.get()}");            // 取内层值
let w: weak<int> = a.downgrade();  // 派生弱引用
```

| 方法 | 说明 |
|---|---|
| `clone()` | 复制强句柄，计数 +1 |
| `get()` | 读取内层值 |
| `strong_count()` | 当前强引用数 |
| `downgrade()` | 派生 `weak<T>` |

最后一个 `rc` 句柄离开作用域时，内层值释放**恰好一次**。

## 3. `arc<T>` — 跨线程原子强引用

```wang
fn worker(a: Arc<int>, rounds: int64, ch: Channel<int>) {
    var i: int64 = 0;
    while (i < rounds) {
        let c: Arc<int> = a.clone();
        i += 1;
    }
    ch.send(1);
}

let a: Arc<int> = Arc.New(1);
let ch: Channel<int> = Channel.Create(8);
// arc 句柄可经 Task.Launch 跨线程传递
let t: Task = Task.Launch(worker, a, 1000, ch);
```

- 计数用原子操作，可跨 `task.spawn` / `Task.Launch` 传递；
- 内层负载只允许**可拷贝标量、字符串、数组**；可变容器与对象句柄不能放入 `arc`；
- 方法与 `rc` 相同：`clone` / `get` / `strong_count` / `downgrade`。

### 局部强引用替换（Windows x64 限定）

普通同步函数中，若 `var live = Arc.New(4000000000);`，则 `live = Arc.New(live.Get() + 1);` 先读出旧负载并构造新值，再替换局部槽、释放旧强引用。旧值没有其他强引用时，原有弱观察者立即看到计数为零。用 `live = peer.Clone();` 替换则保留另一持有者，源槽仍可用。`live = live.Clone();` 也先保留后释放，不等同于放行裸赋值 `live = live;`。

[示例](../tests/F2LocalStrongReplacement.test.wang)覆盖 `Rc<int64>` 和 `Arc<int64>` 的分支、局部块、范围循环与早返回。退出按当前路径清理槽的**现值**，不会再释放初始化时已被替换的值。

原生支持仅限 Windows x64 MSVC 默认自链接、关闭插件的普通程序。须能证明同步私有函数体内的强引用都是由同类 `New` 构造的不逃逸局部量；允许内建 `Get`、降级、弱计数和标量断言。形参持有者、字段或其他存储、转交、间接调用、跨任务、动态值和通用句柄赋值不在这项规则内。

普通的标量 Result 可以和这项局部替换组合：同一模块里的私有同步辅助函数只接收复制的标量，条件分支只直接构造同布局的 Ok 或 Err。对于循环外唯一的 let Result.Try(...) 绑定，Err 跳过后续语句并释放各离开的作用域当前持有的值；Ok 继续在原作用域执行，照常清理。不会把强引用传给辅助函数，也不会复用已经释放的旧值。[有界示例](../tests/F2ResultLocalStrong.test.wang)。此规则不改变其他 Result.Try 的用法，也不承诺 Trap 或任务失败时的清理。

### 返回标量 Option 的只读函数

普通同步函数只读取整数 `Rc` / `Arc`，且所有返回都是已核验的标量 `Option.Some(value)` 或 `Option.None()` 时，调用方可按实参位置管理临时强引用。直接传入的构造值或局部变量的 `.Clone()` 在后续参数求值和调用期间仍存活，正常返回后各释放一次。直接传入已有局部变量则不转移其所有权。[示例](../tests/F2OptionStrongTemporaries.test.wang)用弱引用检查这两个时点，并区分 `Some(0)` 与 `None()`。

该规则不覆盖携带所有权的 `Option<rc<int64>>`，也不单凭返回类型为存储、转交、间接调用或 `Result.Try` 授予清理权限。

## 4. `weak<T>` — 弱引用（唯一内置断环手段）

```wang
let w: weak<int64> = a.Downgrade();
let value = match (w.Upgrade()) {
    Option.Some(revived) => revived.Get(),
    Option.None() => 0,
};
```

- `Weak<int64>.Upgrade()`（`int` 是 `int64` 的别名）返回 `Option<rc<int64>>`：`Some` 保留原控制块，不复制负载、不分配 Option 对象，`None` 表示强引用已全部离开，不会复活对象。`Rc` 和 `Arc` 来源都产生局部句柄，不能作为 `Arc` 传给任务。旧的直接绑定 `rc<int64>` 写法请改成匹配；其他 Weak 负载不支持 `Upgrade()`；
- 该 Option 可用于显式初始化的不可变局部或直接同步 Wang 调用。`Some` 只能由已检查的 Upgrade 产生；显式 `Option.None()` 需要类型上下文。它不是外部 ABI 或集合布局；动态擦除、字段、全局、比较与 Task 传输等未纳入支持。这个切片已在 VM 与 Windows x64 原生验证；
- 父 ↔ 子互相引用时，回指方向用 `weak<T>` 而不是第二个强引用，父释放后子即可被回收；
- `strong_count()` 返回存活强引用数（不含弱引用本身）。

### 同步返回弱引用

假设 `observe(x: Arc<int64>)` 的函数体只有 `return x.Downgrade();`。调用 `observe(Arc.New(4000000000))` 后，临时强引用已释放：返回的弱引用仍可查询，但 `StrongCount()` 为 0，`Upgrade()` 得到 `None`。如果传入 `owner.Clone()`，调用后只释放这次克隆；原来的 `owner` 仍存活，可以成功升级。

这项[直接调用规则](../tests/F2WeakReturnTemporaries.test.wang)只适用于已证明不保留实参的普通同步函数：强引用形参必须为 `Rc<int64>` 或 `Arc<int64>`，每个返回必须直接对其中一个形参调用内建 `.Downgrade()`。后续参数求值时，先前的临时强引用仍然有效。经由局部别名、中间函数、扩展方法或存储转交的引用，不凭返回类型套用这项规则。

## 5. 帧 `arena` — 按帧管理临时槽位

```wang
let frame = Arena.Begin();
let first: arenaref<int64> = frame.Alloc(42);
frame.Alloc(17);
AssertEq(first.Get(), 42);
frame.End();
AssertEq(frame.Len(), 0);
```

| 方法 | 说明 |
|---|---|
| `Alloc(value)` | 分配一个槽位，返回 `arenaref<T>` |
| `End()` | 将帧标记为已结束，清空槽位。重复调用不会使帧复活 |
| `Len()` | 当前槽位数 |

- 嵌套帧按 LIFO 顺序释放；
- 对直接以 `Arena.Begin()` 初始化的局部帧、从该帧分配的槽位及同类型的局部直接别名（如 `let other = frame;`），普通检查会拒绝可能在 `End()` 后执行的 `Alloc()` 或 `Get()`，诊断为 `E_ARENA_ENDED`。赋值会清除目标的来源，不改变先前复制出的别名。跨函数、容器、类型转换等未跟踪来源仍需运行时防护；
- 源码 VM 和 WBC 归档运行时（当前 `WANGWBC1`）可使用活帧的局部别名。Win64 原生后端仍不支持复制 arena 或 arenaref 句柄；需要原生构建时请直接使用原局部绑定；
- VM 在 `End()` 返回前释放本帧的槽位数组，即使另一个局部变量还持有同一帧，数组容量也已归零。槽位不再持有值；无其他所有者的无环值随之释放，外部仍持有的值继续有效。另一帧不受影响；
- Win64 自链接原生的整数帧只把槽位数组交给进程堆。扩容先校验容量和字节数，成功分配、复制后才替换并归还旧数组；扩容失败保留原数据。显式 `End()` 或最后一个帧所有者离开时归还当前数组。尚存的槽位引用只保留已结束的帧描述，不保留该数组，也不能继续读取它。

Win64 的 `WANG_AOT_MEMSTATS` 统计通用分配器，不包含上述独立槽位数组。不能用它证明槽位零分配或进程占用下降。帧描述和每个 `OwnRef` 仍沿用原有分配、释放路径。

帧结束时仍有析构成本，不能据此推断耗时恒定或进程占用立即下降。VM 和原生的 `Alloc()` 仍会创建槽位句柄，不保证每槽零分配或无停顿。整数用例见 [帧寿命测试](../tests/CheckedArenaLifetimes.test.wang)。

## 6. 类型规则

- `rc<T>`、`arc<T>`、`weak<T>`、`arenaref<T>` 进检查器，泛型参数报错风格与现有 `class` / `interface` 一致；
- **`rc<T>` 传给 `arc<T>` 参数必须在编译期报错**，不做隐式转换；反向同理；
- `weak<T>` 升级回强引用后才可取内层值。

## 7. 边界与未做项

- **本轮无借用检查器**：所有权转移、借用逃逸、生命周期标注是后续切片（S3），见 `ownership-model.md`；
- Windows x64 与 Linux x86_64 Cranelift [partial]：局部整数 `rc` / `arc` / `weak`、帧 `arena`、退出作用域及循环跳转的释放、任务传入 `Arc<int>`、失效弱引用升级为空均有回归。非整数负载、通用句柄重赋值、跨帧逃逸与任意容器内嵌句柄不在保证范围，不能视为完整借用检查或所有路径无泄漏。
- 环引用不会被自动回收；`weak<T>` 是唯一内置断环方式；
- `arc` 不可携带可变容器 / 对象句柄；
- 示例：`examples/OwnershipRc.wang`、`examples/OwnershipArena.wang`、`examples/OwnershipArc.wang`。
