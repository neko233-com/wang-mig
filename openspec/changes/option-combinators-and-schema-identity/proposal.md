## Why

内联标量 `Option<P>` 只有构造、匹配和相等，缺少常用安全组合子；热更 `@WangSchema` 与便携 `@WangRecord` 已校验显式字段编号，但 `wang stable-symbols` 只返回 `wsym1:` 符号，包限定的持久 `SchemaId`/`FieldId` 还没有统一查询入口。游戏客户端/后端热更与跨进程存档都需要不改名、不依赖内存偏移的稳定身份，以及不引入 GC/闭包分配的保守 Option 组合 API。

## What Changes

- 为既有内联标量 `Option<P>` 新增 `Option.IsSome` / `IsNone` / `UnwrapOr` / `Map` / `AndThen` / `OrElse`：具名同步函数引用回调、标量载荷、无堆包装；VM、WBC 与 Cranelift AOT 共用同一受检 IR；非法操作数、回调形状或布局在检查期拒绝。
- `wang stable-symbols --json` 在同一 `wang-stable-symbols/1` 响应新增按 `schema_id` 排序的 `schemas`：包 namespace + 契约域 + 显式 schema id 生成 `wsch1:`，字段数字 id 生成 `wfld1:`；跨版本/类改名/字段重排稳定，保留墓碑 ID 且不复用。
- 带 `[package].stable_id` 构建的 `WANGWBC1` 新增可选 section 13，携带同一组 schema/field 身份；无 stable_id 时不写该段，解码校验排序/前缀/字段形状后由 `Lib2Image.schema_identities` 暴露。
- 同步语言参考、稳定符号文档、WBC 文档、foundation 能力摘要与回归用例；不改动既有普通 ABI 或旧命令行为。

## Capabilities

### New Capabilities

- `language-core`: scalar Option combinator API.
- `stable-public-symbols`: package-scoped persistent schema and field identities.

## Impact

不引入 GC、闭包/匿名函数、owned Option 载荷或自动迁移链；WBC section 13 是可选新增段，旧归档无需改写。是否需要 `Option.Filter`/owned payload 与 WBC 内嵌 schema 元数据仍按 PLAN 后续推进。
