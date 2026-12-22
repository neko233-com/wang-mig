# Wang 所有权模型（owned 模式，无 GC）

> 状态：`[partial]`。静态检查 v0 已落地：`wang check <path> --ownership` 报 `E_MOVE_USE`（use-after-move），测试见 `crates/wang-cli/tests/cli_tools.rs::ownership_check_flags_use_after_move`。
> 已实现可追踪的借用返回与显式存储检查，以及限定的[显式转移](#显式-take-限定子集)和[独占可变借用](#显式-var-限定子集)。完整借用逃逸、`clone` 与 owned 模式 arena 未完成。
> 目标：给游戏引擎与超高性能系统用，**没有 GC 停顿**，但比 Rust 心智负担低。

---

## 1. 为什么不照抄 Rust

Rust 的心智负担主要来自三件事：

| Rust 的机制 | 代价 | Wang 的替代 |
| --- | --- | --- |
| 显式生命周期 `'a` | 每个含引用的类型/函数都要标注 | **不要引用类型**。对象只有“所有权”一种形态，区域由编译器推断 |
| `&` / `&mut` 到处出现 | 调用点全是符号噪音 | **参数默认借用（只读）**，写操作显式标 `var` |
| `&mut` 独占 + NLL 借用检查 | 借用跨语句、跨结构体字段时难推理 | 借用**不跨语句存活**，不能存进字段/容器；需要长生命周期就转移所有权 |

结论：Wang 不引入引用类型。要么拥有（`let a = obj`），要么临时借来看一眼（调用参数）。没有第三种。

---

## 1.5 可变性用 `val` / `var` 表达，不用 `&mut`

Kotlin 的 `val` / `var` 已经把可变性表达清楚了，Wang 直接沿用：

```wang
val hp = 100;        // 不可变绑定（= let）
var state = new Ctx { n: 0 };   // 可变绑定
```

- `val` 是 `let` 的别名，AST 与检查器完全一致；`wang format` 不改写关键字，两种写法都原样保留。
- 没有任何位置的 `&mut`：可变性只存在于**绑定**（`var`）和**参数修饰**（`var`，[限定子集](#显式-var-限定子集)）。
- 对比 Rust：`let mut x = Foo; foo(&mut x);` → Wang `var x = Foo; reset(x);`（`reset(var c: Ctx)` 声明可变借用）。
- 对比 Kotlin：`val`/`var` 一样；额外多了“单所有者”的移动规则，防止无 GC 下的悬垂。

---

## 2. 五条规则（全部）

1. **每个对象只有一个所有者。** `let b = a;` 把所有权从 `a` 移到 `b`，此后 `a` 失效。
2. **参数默认借用，不转移。** `fn draw(s: Sprite)` 里 `s` 是只读视图；调用方仍然拥有它。要拿走，写 `fn consume(take s: Sprite)`（仅支持下文限定子集）。
3. **借用不跨语句。** 借来的东西不能存进字段、容器、闭包或返回值；编译器报 `E_BORROW_ESCAPE`。需要留下就转移所有权。
4. **返回即转移。** `return local` 把所有权交给调用方，不需要任何标注。
5. **arena 是作用域，不是堆。** `arena { ... }` 内分配的所有对象在块结束时整体释放（O(1) 指针回退），不能逃逸；要逃逸写 `escape(value)` 做一次深拷贝。

没有第 6 条。没有生命周期参数，没有 `'static`，没有 borrow checker 的“这个借用活了多久”。

---

## 3. 写法对照

```wang
// 所有
let a = new Ctx { n: 0 };
let b = a;          // 移动：a 之后不可用
b.n = 1;            // ok

// 借用（默认）
fn tick(c: Ctx) { }  // c 只读借用，不消耗
tick(b);             // b 仍可用

// 需要可变借用
fn reset(var c: Ctx) { c.n = 0; }
let fresh = new Ctx { n: 1 };
reset(fresh);       // 独占借用，返回后 fresh 仍可用

// 需要留下引用 → 直接转移
let owned = b;       // b 失效，owned 拥有

// 每帧 arena（引擎热路径）
arena frame {
    let v = new Vec3 { x: 0.0, y: 0.0, z: 0.0 };
    // ... 本帧所有临时对象
}   // 整块释放，零 GC
```

Rust 里需要写 `fn tick<'a>(c: &'a Ctx)`，Wang 里什么都不用写。

---

### 显式 take 限定子集

```wang
class Item { count: int32; }

fn count_and_take(previous: int32, take item: Item) -> int32 {
    return previous + item.count;
}

fn use_item() -> int32 {
    let item = new Item { count: 21 };
    return count_and_take(item.count, item);
}
```

输入顺序重要：换成先取走 `item` 再去读它的字段会被普通检查拒绝。直接构造、刚由构造初始化且还没有暴露的局部值、以及同一直接调用链中的 take 形参可以转移。局部别名、把句柄交给未证明的普通调用、从全局或容器取得、或通过擦除类型取回的值，都不能作为这项证明。

这是具体非泛型类的浅层转移，不改变垃圾回收或底层分配策略。类的字段限标量、枚举和字符串。方法、接口、扩展、任务、外部函数、函数值及宿主调用不是可转移入口。原生产物中的 take 函数只用作内部链接符号。语言模块可按公开可见性直接调用它。wang symbols --json 在这些函数行额外给出从 0 开始的 take_parameter_indices。没有显式 take 的程序不会改变语义；其他移动与借用规则仍由 `--ownership` 检查。

### 显式 var 限定子集

```wang
class Item { count: int32; }

fn update(previous: int32, var item: Item) {
    item.count = previous + 1;
}

fn use_item() -> int32 {
    let item = new Item { count: 41 };
    update(item.count, item);
    return item.count;
}
```

`var` 形参只借用具体非泛型浅类的句柄，不转移所有权；返回后调用方可继续读取、再借用或显式 `take`。类字段只支持标量、枚举和字符串。函数体可读取并修改这些字段、复制字段值，但不能重绑定形参、保留或返回整个句柄，也不能把句柄转交其他调用（包括另一个 `var` 函数）。与 `take` 一样，仅模块级、直接、同步、无注解的普通函数受支持，原生符号不会导出。按模块可见性允许导入后的直接调用，宿主、任务入口和动态函数值不得绕过检查。

可借用实参必须是尚未暴露且能证明由独立构造得到的局部句柄，或仍拥有的 `take` 形参；不能直接借临时构造、全局、字段、容器或 `any` 句柄。`let`/`var` 局部绑定均可使用，只借用对象本身，不重绑调用方的变量。同一调用从左到右求值：先复制字段再借用可行（上例）；借用一旦开始，后续实参不能再访问同一对象，即使是字段读取。两个独立对象可以同时借用。此有限证明不需要 `--ownership`，也不改变没有显式修饰符的程序。`wang symbols --json` 只在对应符号行附加从 0 起算的 `mutable_parameter_indices`。

### 带一个强引用字段的局部值

普通检查允许一种明确的非 POD 值结构：**私有、非泛型、字段依次为 `uint32` 和 `Arc<int64>`**。声明不写 `pub`，类型首字母也不要大写，否则 Wang 会导出该类型。字段名不限。

```wang
struct ticket {
    serial: uint32;
    payload: Arc<int64>;
}

fn inspect() {
    var current = new ticket { serial: 7, payload: Arc.New(4000000000) };
    let first = current.payload.Downgrade();
    {
        let saved = current;
        current = new ticket { serial: 8, payload: Arc.New(5000000000) };
        AssertEq(saved.payload.Get(), 4000000000);
        AssertEq(first.StrongCount(), 1);
    }
    AssertEq(first.StrongCount(), 0);
}
```

这里的复制不是移动。`saved` 保留原对象，覆盖 `current` 时先取得新成员，再释放旧成员。即使是 `current = current`，最后的引用计数也不变。构造按字段声明顺序求值，与初始化器书写顺序无关。成员可直接来自 `Arc.New` 的 `int64` 结果，或由它初始化且从未重新赋值的当前局部变量。读取强成员只允许立即调用 `.Get()`，或在局部绑定中调用 `.Downgrade()`。

作用域正常结束、`return`、`break`、`continue` 和受支持的可恢复错误路径均释放当时的成员。进程因致命错误终止没有用户清理保证。逻辑布局为大小 16、对齐 8、偏移 0/8；不能把它当作同尺寸的裸标量记录存入连续行、嵌套、传参、返回或交给宿主。这个规则不提供通用析构函数。见[可运行示例](../tests/OwnedLocalArcRecords.test.wang)和[检查用例](../crates/wang-core/tests/owned_local_records.rs)。

## 4. 诊断码

| 码 | 含义 | 状态 |
| --- | --- | --- |
| `E_OWNED_RECORD` | 强成员来源、局部作用域或用途未获证明；不合规声明另报 `E_VALUE_LAYOUT` | 普通检查 |
| `E_MOVE_USE` | 使用已移动的值 | 已实现（v0，`--ownership`） |
| `E_BORROW_ESCAPE` | 逃逸显式 `var` 借用；返回或显式存储保留可追踪的默认输入借用 | 显式 `var` 普通检查；默认输入部分实现（`--ownership`） |
| `E_BORROW_WRITE` | 通过已追踪的只读参数借用写入字段、索引或已识别的内置修改操作 | 部分实现（`--ownership`） |
| `E_VAR_SIGNATURE` | 可变借用的函数签名或类型不支持 | 普通检查 |
| `E_VAR_TARGET` | 试图间接调用可变借用函数，或作为任务入口、全局初始化调用 | 普通检查 |
| `E_VAR_OWNER` | 可变借用实际绑定或类型无法证明独占 | 普通检查 |
| `E_VAR_EXCLUSIVE` | 在可变借用开始后，又在同一次调用的实参求值中访问该值 | 普通检查 |
| `E_ALLOC_IN_NOGC` | `#nogc` 函数里出现无法证明走 arena 的隐式分配 | 规划 |
| `E_ARENA_ESCAPE` | arena 内对象逃逸出作用域 | 规划 |

`--ownership` 检查局部拥有值移动后的确定存活性。直接返回也是读取。分支只合并仍可到达下一语句的路径，无 `else` 时保留未走分支的状态。赋值可恢复已移动绑定，但必须覆盖所有到达读取点的路径。内层同名变量与外层绑定独立。循环保留零次迭代路径；`continue` 回到循环头，`break` 仅到循环出口，`return` 不再回到函数内。

边界：这不是无初始值变量支持，也不改变 VM 或原生后端的内存管理。此移动检查不证明字段/容器的引用别名、类型擦除、跨线程传递或 arena 有效期，也不推断条件常量。用例见 [Rust 拒绝和诊断位置回归](../crates/wang-core/tests/f2_move_liveness.rs)、[VM/native 正例](../tests/F2OwnershipMoveLiveness.test.wang)。

`E_BORROW_ESCAPE` 检查返回值是否保留可追踪的参数或 class 接收者 `self` 引用。来源随局部变量、分支/循环、透明字段/下标/转换、`match` 结果、直接构造及部分已解析的内置投影传播。已知来源即使赋给 `any` 局部也会保留；返回字段中的标量、独立新对象或 `Bytes.Slice` 拷贝可以通过，直接返回输入的 `View().Sub(...)` 不可。另检查显式的全局/字段/下标赋值和指定的内置容器保留参数。它不覆盖构造时存储、任意调用副作用、已擦除的未知输入、异步/跨线程和 arena。见 [诊断回归](../crates/wang-core/tests/f2_borrowed_returns.rs) 与 [双后端正例](../tests/F2BorrowedReturns.test.wang)。
写入检查见 [拒绝位置回归](../crates/wang-core/tests/f2_borrow_retention.rs) 与 [双后端复制正例](../tests/F2BorrowRetention.test.wang)。容器方法使用已解析的类型与操作身份，用户类同名方法没有自动的保留语义。
---

### 可选只读写入检查

普通模式不改变。启用 `--ownership` 时，本包从入口、测试和全局初始化可达的代码，不能通过已识别的默认只读参数或其别名写入字段、索引、容器或字节视图。无应用或测试入口的独立库检查自身声明，不将内置和独立依赖的实现算作使用方。接收者 `self` 的既有可变行为和借用逃逸检查不变。

新建容器自身仍可写，即使其中含只读对象；再次取出引用时才按可追踪借用处理。同一容器的不同引用字段目前可能保守合并。所有到达路径都从独立值重新绑定后才可以写。此检查不证明经 `any` 未知输入、`Rc` / `Arc` 取值、动态分派、宿主或其他未识别调用的效果；显式 `var` 根据上节独立证明。

## 5. 引擎怎么用

| 层 | 模式 | 说明 |
| --- | --- | --- |
| 帧内热路径（ECS 更新、粒子、动画采样） | `#nogc` + 帧 arena | 每帧一个 arena，块结束整体释放；禁止堆分配 |
| 资源/句柄（纹理、网格、音频） | 单一所有者 + 句柄池 | `Res<T>` 句柄是整数，不参与所有权；真实对象由资源管理器独占 |
| 编辑器 / UI / 工具 | 引用计数 + 显式 arena | 无 tracing GC；开发期也不需要收集器停顿 |
| 热更模块 | 解释执行 + 所有权规则同语义 | 模块卸载时整块 arena 释放，天然无悬垂 |

历史性能目标（非[当前 §9 门禁](../PLAN.md#9-长稳与性能门禁)，不表示已达标）：帧 arena 路径下 10 万实体、每帧 1 万次更新，p99 帧时间 ≤ 普通引用计数路径 50%，运行期无收集器停顿。运行时不存在 `gc.collect` 或收集器开关。

---

## 6. 实现路线

| 阶段 | 内容 | 状态 |
| --- | --- | --- |
| v0 | `wang check --ownership`：`let b = a` 移动 + use-after-move 检测 + 测试 | `[implemented]` 2026-12-09 |
| v1 | `take` / `var` 参数修饰、`clone` 显式深拷贝、借用逃逸检查 | `[partial]` 限定 take、var 与可追踪返回值和显式写入；完整契约待做 |
| v2 | 解释器 arena 分配器、`arena { }` 语句、`E_ALLOC_IN_NOGC` | `[planned]` |
| v3 | AOT 侧 arena + 零分配验证（`wang bench --alloc`） | `[planned]` |
| v4 | `#nogc` 模块默认开启，BlackEngine 热路径迁移 | `[planned]` |

默认模式：引用计数即时回收无环值（无收集器），环引用为设计内泄漏。owned 模式是显式选择，不破坏现有代码。
