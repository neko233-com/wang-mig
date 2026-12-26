## Why

加载期安全审计发现两处可收紧边界：`LoadedLib::from_image` 只在栈图里逐条检查已出现的 safepoint，未要求真实跨边界/异常点全部被覆盖，空栈图可绕过；WBC program 的异常表/resume 表只检查下标存在，未核对实际代码边界/寄存器与 catch 类型。另一方面 `Option` 已有 Map/AndThen/OrElse，缺少常用的谓词筛选组合子。

## What Changes

- 加载期强制每个方法的真实 safepoint 集合（跨边界调用/抛出/任务启动及异常处理器入口/清理 PC）与栈图精确相等；缺失、多余、重复或非 safepoint pc 在安装前拒绝；异常处理器 catch 类型必须存在于镜像类型表。
- 加载期校验 `WbcProgram` 异常表与 async resume 表：函数 exception_table 下标、handler/cleanup/try PC 边界、resume await PC、result/live 槽位寄存器边界。
- 新增标量 `Option.Filter(value, predicate)` 具名函数回调组合子：仅 Some 调用 bool 谓词；true 保留原 Some，false 返回 None；None 不调用回调。VM/WBC/native AOT 共用受检 IR。

## Impact

不改变合法 WBC 镜像格式或 runtime 行为；非法/不完整加载输入现在显式拒绝。`Option.Filter` 纯新增，不支持 owned/匿名闭包载荷仍与现有 Option 组合子一致。
