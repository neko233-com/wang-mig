# Design

## Option combinators

- 检查器只接受 `Type::InlineSum(InlineSum::Option(payload))` 且 `SumPayload` 为 bool / 有符号与无符号定点整数 / `float32` / `float64`。
- 回调必须是具名同步函数引用：`Map` 取一载荷返回受支持标量；`AndThen` 取一载荷返回新的标量 Option；`OrElse` 无参返回同布局 Option；`IsSome`/`IsNone`/`UnwrapOr` 不取回调。
- 新增 `Res::OptionCombinator` / `CallTarget::OptionCombinator`，由寄存器 IR 降低为既有 `InlineSumVariant`/`InlineSumPayload`/`InlineSumPack` 和静态 `Call`；VM 解释器、WBC 归档与 AOT 共享该 IR。`IsSome`/`IsNone`/`UnwrapOr` 走既有 Builtin 通道。
- 调用语义：`Map`/`AndThen` 仅 `Some` 调用回调；`OrElse` 仅 `None` 调用回调；回调求值错误与回调调用错误沿用普通受检函数错误路径。

## Schema and field identity

- `WANG-SCHEMA\x01` + length-prefixed `(package.namespace, kind, declared_id)` 生成 `wsch1:<sha256>`；有意排除版本、Git commit、模块路径、类名和字段顺序。
- `WANG-FIELD\x01` + `(schema_id, declared_id decimal)` 生成 `wfld1:<sha256>`；`@WangReservedField` 保留同一编号产生同一 FieldId，固定 wire 类型随条目返回。
- `wang stable-symbols` 复用已有源检查、锁来源验证、错误不输出部分结果与 `wang-stable-symbols/1` 协议；只新增 `schemas` 数组。
- WBC 构建对每个声明了 readable `wang.toml` + `stable_id` 的包收集同源 `WbcSchemaIdentity`，按 `schema_id` 排序写入可选 section 13；`Lib2Image::decode` 校验 schema/field 前缀、数值字段递增、墓碑形状、唯一/排序与计数上限，失败返回 `InvalidSchemaIdentities`。未新增迁移执行。
