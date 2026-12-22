# 受检标量寄存器 VM

普通同步 Wang 自由函数如果只使用具体宽度的有符号整数、无符号整数和 `bool` 参数与返回值、局部绑定和标量赋值、词法块、`if` / `else`、返回、有符号整数算术、比较、短路、签名匹配的直接调用，有符号 `int` / `int64` 区间、布尔 `while` 与带兜底的同型标量 `match`，VM 可执行从同一个检查后语句模型生成的私有寄存器程序。指令和寄存器有上限；普通跳转只能向前，只有已验证的循环边能返回本循环头。执行前验证循环入口及出口、区间归纳寄存器的写保护、`while` 条件的本轮写入、操作数类型、所有入边的确定写入、调用签名和返回路径。运行时程序不带表达式树。整数失败和正常调用沿用原 VM 的错误、栈和计数。

同模块、独立通过寄存器验证且不含调用的标量叶函数，可在已执行的寄存器调用点直接复制参数与返回值，不构建 `Vec<Value>` 参数或 `Value` 返回。仍经过相同的深度限制、异常跟踪和性能统计。非叶、跨模块和没有寄存器证明的目标保持原调用边；被调用者签名相同但函数体不受支持时进入结构化执行器。调用参数依旧从左到右各求值一次；出错后不会重跑已执行的寄存器帧。没有证明的函数体在入口就保持原结构化执行。入口、注解函数（包括 `@ConstEval`）、初始化、watch、异步、Task/取消/失败帧、泛型、外部函数、`var` / `take` 参数以及无符号或其它宽度的区间、非局部赋值、非限定标量运算等不属于这一切片。

无符号算术按检查器记录的宽度回绕，不能由 `i64` 载体的符号位或宽度改变。比较、除法和取余按无符号值处理，`uint64` 可保留全部 64 位。窄值在寄存器调用与返回边界检查类型标签与位宽；混宽和转换不会被当作同宽复制。

区间先求起点，再求终点，各一次；有符号比较，不含终点。`continue` 走步进，`break` 不走步进，`return` 立即退出。两类循环可互相嵌套；`while` 每轮按短路规则重新求条件，包括最终使循环退出的检查。支持不同词法层的同名局部变量；局部读取捕获的是当时的值，而不是可写寄存器的别名。

同型标量 `match` 支持由具体整数或布尔常量与通配符组成的分支；最后必须是无守卫的 `_`。只求值一次匹配对象，按顺序先试常量模式再求可选布尔守卫，只有选中的分支写入共同结果。验证器检查所有进入结果位置的边都已写入。遇到失败不会重跑。没有这种兜底的布尔穷举、枚举、字符串、数组模式和内联和类型仍走原执行器。其他无法执行的分支操作也会让函数在运行前保留原路径。见 [Windows 匹配验证](../openspec/changes/execute-checked-register-match/verification.md)。

源码检查和源码热重载可生成该层程序；`.wanglib` 是 `WANGWBC1` WBC 字节码/元数据容器，不保存源码（构建不写诊断源码段），也不写入这些私有寄存器指令。新检查的函数与旧同名函数不共用私有程序。watch 期间使用原执行器，现有发布和重启规则不变，不迁移活动寄存器帧。默认自链接 Win64 且关闭插件时，Cranelift 直接降低无回边的已验证标量图，并消费其中已检查的同模块标量直调。每个目标仍用既有函数 ABI，即使该目标的函数体不使用寄存器图。原生测试中仅接纳带合规直调的普通标量辅助函数，继续使用原 case 失败检查，先验证返回状态才写结果槽，测试入口仍走原路径。已检查的任务失败帧、续体、异模块调用、转换、循环与清理不进入新增直调路径。

宿主的 `AnalysisState.register_calls` 记录实际进入寄存器程序的次数，`AnalysisState.direct_register_leaf_calls` 单独统计其中直接传递私有寄存器值的叶调用。两者都不是预测或 IR 文件计数。`wang ir` 仍是只读查询，不提供字节码输入、下载、回放或稳定 ABI。当前有 Windows x64 对照证据，没有一般寄存器覆盖、跨平台或性能结论。

见 [Windows 标量验证](../openspec/changes/run-checked-scalar-register-programs/verification.md)、[Windows 区间验证](../openspec/changes/execute-checked-register-ranges/verification.md)、[Windows while 验证](../openspec/changes/execute-checked-register-while/verification.md)、[Windows 无符号验证](../openspec/changes/execute-checked-register-unsigned/verification.md)、[Windows 窄有符号验证](../openspec/changes/execute-checked-register-narrow-signed/verification.md)、[Windows 直传叶调用验证](../openspec/changes/execute-direct-register-leaf-calls/verification.md) 和 [受检语句控制流](executable-statement-flow.md)。
