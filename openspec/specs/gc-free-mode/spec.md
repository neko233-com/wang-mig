# gc-free-mode — 引擎热路径的无 GC 内存模式

## Purpose

> 范围：`--gc=off` / `#nogc` 模块开关、arena 分配、零隐式分配检查、与托管模式的边界与同语义保证。
> 不含：托管模式的引用计数（见 [`../gc-memory/spec.md`](../gc-memory/spec.md)）、所有权/借用长期模型（见 [`../ownership-memory/spec.md`](../ownership-memory/spec.md)）。
> 实现：规划层，以下 `--gc=off` / `@gc` 为历史规划术语，当前未实现。当前仅有 Rc 引用计数（无收集器、无 tracing GC API、无 arena 静态模式）；不得据此宣称已提供收集器或自动回收。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| N1-mode-switch | `--gc=off` 与模块级 `#nogc` | [planned] |
| N2-arena | `arena { }` 作用域与 `arena.alloc` | [planned] |
| N3-no-implicit-alloc | 隐式堆分配编译期拒绝 | [planned] |
| N4-value-types | `struct` 值语义与切片视图零拷贝 | [partial]：可嵌套的不可变小型值结构，最多 4 个 `int32` / `float32` 叶字段；通用零拷贝切片另行验收 |
| N5-boundary | `@gc` 逃逸与 arena→GC 深拷贝 | [planned] |
| N6-determinism | 每帧分配量可测、帧时间可预测 | [planned] |
| N7-parity | 同源码在两种模式下行为一致（除分配策略） | [planned] |
| N8-ownership | 单一所有者 + 借用默认的所有权模型（`--ownership`） | [partial]（v0：`E_MOVE_USE`） |
| N9-clone-take | `clone` 显式深拷贝、`take` / `var` 参数修饰 | [partial]（直接调用的浅层具体类可显式 take；其余未实现） |

## 约束

- **N1** MUST 是编译期开关；同一二进制内混用只允许通过 `@gc` 标注的边界函数。
- **N3** 字符串拼接、容器扩容、闭包捕获在 `--gc=off` 下无法证明走 arena 时必须报 `E_ALLOC_IN_NOGC`（带 span），禁止运行期退化到堆分配。
- **N2** arena 释放 MUST 为 O(1) 指针回退；禁止逐对象析构（析构钩子只在 `@manual` 下显式调用）。
- **N7** 同一 `.wang` 的 stdout MUST 在两种模式下逐字节一致；差异只允许出现在分配统计接口。
- **N6** `wang bench --alloc` MUST 输出每帧 alloc/free 字节数与峰值；确定性回归超过 5% 视为失败。
- **逃生舱**：`@gc` 函数回托管模式，跨边界值 MUST 深拷贝，禁止 arena 指针逃逸到 GC 堆。

## Requirements

### Requirement: N8 — 所有权模型（单一所有者，无生命周期标注）

设计参考见 `docs/ownership-model.md`。MUST 满足：

#### Scenario: 启用所有权检查后使用已移动值

- **WHEN** 启用所有权检查后使用已移动值
- **THEN** 报告 E_MOVE_USE。

**N8 约束与验证依据**

1. **不引入引用类型**：对象只有“所有者”一种形态，区域由分析推断；禁止要求用户写生命周期参数。
2. **移动可见**：`let b = a;` / `a = b` 把所有权从 `a` 移到 `b`，`a` 之后使用 MUST 报 `E_MOVE_USE`（含 span 与 name），不得运行期 panic。
3. **参数默认借用**：函数参数是只读借用，传参不转移所有权；可变借用需 `var` 修饰（v1）。
4. **借用不跨语句**：借用存入字段/容器/返回值/闭包 MUST 报 `E_BORROW_ESCAPE`（v1），不得产生悬垂。
5. **返回即转移**：`return local` 把所有权交给调用方，无需标注。
6. **保守合并**：控制流分支内的移动在汇合后视为已移动；allowed to over-report, never under-report.
7. **opt-in**：默认模式（引用计数即时回收，无收集器）行为不变；`--ownership` 只做静态检查，不改变运行语义。

证据：`crates/wang-core/src/ownership.rs`、`crates/wang-cli/tests/cli_tools.rs::ownership_check_flags_use_after_move`。
状态：局部 E_MOVE_USE 已实现；限定浅类的显式 take 与 var 在普通检查强制执行。E_BORROW_ESCAPE 与可选的 E_BORROW_WRITE 对默认输入仍仅支持限定类型及数据流，clone 未实现。
