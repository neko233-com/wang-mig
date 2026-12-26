# Design

- `validate_stackmaps` 从方法代码计算 `required` PC 集合并核对栈图 PC 集合完全相等；同时验证 handler `catch_type` 为 `u32::MAX` 或镜像 `types` 中存在该 handle。
- `validate_program_tables` 在 `LoadedLib::from_image` 中校验 program 异常/async resume 表，避免只在下标层通过而指向越界指令或寄存器。
- `Option.Filter` 复用 `Res::OptionCombinator`/`CallTarget::OptionCombinator`/`InlineSum*` 寄存器 IR；回归夹具加入 VM 5/5、native 5/5 与 WBC 归档对拍。
