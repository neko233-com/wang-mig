## Why

命名载荷枚举当前只接受 `bool`/`int32`/`uint32`，而 Wang 已有定宽 `int8`/`int16`/`uint8`/`uint16` 标量；游戏协议字段常使用这些窄宽度。WBC 镜像校验还会忽略重复导出名、重复字段名和指向不存在类型的接口引用，可能让后写导出覆盖先写项或带来悬空元数据。

## What Changes

- 命名载荷枚举新增 `int8`/`int16`/`uint8`/`uint16` 载荷（保留 `bool`/`int32`/`uint32`）；构造要求精确类型与范围，匹配绑定恢复符号/宽度；VM、WBC 与 native AOT 一致，64 位/浮点/字符串仍拒绝。
- WBC `WangImage::validate` 拒绝重复导出名、重复类型字段名与悬空 interface TypeHandle。
- WBC 字节码 `PayloadExtract` 对窄有符号/无符号 lane 执行归一化，保证 WBC 与 VM/AOT 符号扩展和范围一致。

## Impact

合法旧归档/源码无需迁移；仅新增可表示的窄标量载荷并收紧畸形镜像拒绝边界。不扩展容器公共布局或 C ABI。
