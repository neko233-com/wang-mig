# 强制常量求值（P1 受限子集）

用无参数的 `@ConstEval` 标记一个普通同步、非泛型、零形参的命名函数。函数须返回 `bool` 或定宽整数，函数体只能有一个 `return` 表达式。不需要另加 `@Pure`，但可与它叠加；两项检查彼此独立。

```wang
fn plus_one(value: int32) -> int32 {
    return value + 1;
}

@ConstEval
fn wrapped() -> int32 {
    return plus_one(2147483647);
}
```

检查器最多访问 128 个表达式节点，表达式及调用嵌套共 16 层，辅助函数每帧最多 8 个标量形参。执行复用已检查的整数宽度、回绕和算术陷阱，只支持布尔非、定宽整数算术、局部形参读取以及同形态的直接辅助函数调用。不会进入平台宿主、VM、动态/外部调用或 Wang 对象分配路径。不支持全局读取、转换、浮点、比较、容器、条件或循环；不是通用 CTFE。

未被调用的声明也必须证明。标注对象/形式不合约分别报告 `E_CONSTEVAL_TARGET`、`E_CONSTEVAL_ANNOTATION`；不支持的操作、预算上限、数值陷阱分别使用 `E_CONSTEVAL_UNSUPPORTED`、`E_CONSTEVAL_BUDGET`、`E_CONSTEVAL_TRAP`。诊断指向实际表达式（包括导入辅助函数所在文件）或不合约的声明体，不会降级为运行时执行。

通过后 VM 和 Cranelift 使用同一个已检查的标量返回值。原始源码、依赖和裁剪规则继续保留；调用、返回、任务取消和热重载检查点的协议不变。检查与 WBC/lowering 构建在编译期重新求值并计算，不携带可信缓存；`WANGWBC1` 容器只承载已检查降低结果，旧源码归档路径已移除。普通 `@Pure` 调用仍可使用[可选折叠和回退](bounded-constant-calls.md)。

Windows 定向验证：`cargo test --locked --offline -p wang-core --test required_const_eval --test constant_call`，`wang test tests/P1RequiredConstEval.test.wang --strict` 及同用例的 `--native --strict`。
