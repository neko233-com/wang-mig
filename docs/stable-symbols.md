# 检查后的包与公共符号身份 V1

`wang stable-symbols <源项目> --json` 只查询明确选择稳定身份的声明、schema 与字段。它读取实际 `wang.toml`、检查完整可达源模块和已安装 Git 来源，不执行入口、生命周期钩子或插件，不访问远端、下载依赖、切换 HEAD、改锁或修复缓存。它不是原有 `wang symbols` 的替代。

```toml
[package]
name = "my-room-server"
stable_id = "com.example.rooms"
version = "1.0.0"
entry = "src/main.wang"
```

```wang
@WangSymbol(id = "tick")
pub fn UpdateRoom() -> int {
    return 42;
}
```

`@WangSymbol` 支持顶层公开的 Wang 函数、class、struct、interface、enum 及全局变量，不接受方法、字段、私有声明、外部函数或重复标记。名字改成 `TickRoom` 不改变 ID；同一绑定包和模块内不能重复使用显式 ID。类/字段布局、ABI 或签名是否兼容必须另行判断。语法保持现有注解语法；普通 `wang check` 已强制 `@WangSymbol` 形态与重复标记，并保留包 `stable_id`/Git 锁来源校验给查询入口。

## 身份元组

- **包绑定**：显式 `[package].stable_id` 是作者登记的 namespace；加版本、Git origin 和完整锁定 commit。根项目的两个 Git 字段为空。同名库不合并；同 namespace 但不同版本或 commit 是不同绑定。显示包名、入口显示名、缓存路径及编译器版本不参与。根包 namespace 由作者自行管理，查询不提供中央注册、签名或域名所有权证明。
- **模块**：经检查的源文件相对于其实际包根的 UTF-8 规范路径，分隔符为 `/`；不使用任何导入别名、遍历序号或绝对检出路径。两个包根试图拥有同一物理模块时拒绝。
- **公共声明**：包绑定 ID、规范模块、声明种类及 `@WangSymbol(id = "...")` 的显式 ID。不混入显示名称、偏移、内存布局或类型键。移动到另一个模块或改变类型声明种类会变更 ID；不同包版本/commit 不承诺保持同一绑定。
- namespace 和显式 ID 是 1–128 ASCII 字符（字母、数字、点、连字符、下划线）。版本使用清单解析出的准确版本（包括 Wang 的清单默认值），查询接受 1–128 个 ASCII 字母、数字、点、连字符、下划线或 `+`，不做版本推断或区间选择。

两个 ID 都用 SHA-256：固定前缀字节 `WANG-PACKAGE\x01` 或 `WANG-SYMBOL\x01`，随后每个元组成员按上述顺序写入 `u64` little-endian UTF-8 字节长度与原始字节。输出为 `wpkg1:` 或 `wsym1:` 加小写十六进制。结果按稳定符号 ID 排序；机器协议为 `wang-stable-symbols/1`，失败输出对应诊断和非零退出码，不输出部分 ID。

## SchemaId 与 FieldId

显式标注 `@WangSchema`（热更）或 `@WangRecord`（便携记录）的类也出现在同一响应的 `schemas` 数组；数组按 `schema_id` 排序，每个条目包含 `kind`（`hot` / `record`）、`version`、`class`、所属 `package` 与规范 `module`，以及按数字编号排序的 `fields`（活动字段：`field_id`、`declared_id`、`name`、`ty`）和 `reserved`（退役墓碑：`field_id`、`declared_id`，有 `wire` 固定类型时附带 `wire`）。

- **SchemaId** 用前缀 `WANG-SCHEMA\x01` 与 `wsch1:`，哈希元组为 `(package.namespace, kind, declared schema id)`。它有意不包含包版本、Git commit、模块路径、类名或字段顺序：同一作者 namespace 下的 `game.room` schema 从 `version = 1` 升到 `version = 2`、类改名或字段重排后 `SchemaId` 不变；换 namespace 的 `game.room` 是不同身份。`@WangSchema` 与 `@WangRecord` 保留独立契约域（`hot` / `record`）。
- **FieldId** 用前缀 `WANG-FIELD\x01` 与 `wfld1:`，哈希元组为 `(SchemaId, 声明的 u32 数字字段 id)`。因此改名不改变 `FieldId`，删除后保留为 `@WangReservedField` 的编号仍保持同一 `FieldId` 而不能被新字段复用；带旧类型约束的墓碑还把 `wire` 类型带回查询结果。
- `SchemaId`/`FieldId` 是检查期持久身份，不复用对象偏移、内存布局、加载序号或类名。跨版本/跨进程的实际读写仍须按 [便携记录](portable-records.md) 与 [热更 schema](hot-reload.md) 的版本/迁移规则验证；查询本身不执行代码、不写锁、不推断历史或认证来源。
- 由带 `[package].stable_id` 的源码项目构建的 `WANGWBC1`（`wanglib/1`）容器会把这些条目写入可选 section 13；`Lib2Image::decode` 校验排序、唯一性、前缀和字段形状后通过 `schema_identities` 暴露 `schema_id`、`package_namespace`、`module`、`kind`、`declared_id`、`version`、`class` 及字段/墓碑 ID。无 `stable_id` 的构建不写该段，不从归档路径/显示名合成身份；该段不代替签名、来源核验、热更字段迁移执行或跨版本自动迁移链。

示例输出（节选）：

```json
{
  "format": "wang-stable-symbols/1",
  "ok": true,
  "symbols": [],
  "schemas": [{
    "schema_id": "wsch1:...",
    "kind": "hot",
    "declared_id": "game.room",
    "version": 2,
    "class": "Room",
    "module": "src/main.wang",
    "fields": [{"field_id": "wfld1:...", "declared_id": 1, "name": "hp", "ty": "int"}],
    "reserved": [{"field_id": "wfld1:...", "declared_id": 2}]
  }]
}
```

## 来源边界

- Git 依赖要求其导入者的真实 `wang.lock` 唯一锁定该依赖的完整 commit，锁中的标签/分支必须与声明一致。只接受无凭据的 `https://<小写主机>/<仓库路径>`，可选末尾 `.git` 不参与 origin 身份。要求缓存 origin 和 HEAD 精确匹配且工作树干净；发出 ID 前，被检查的源文件字节也必须与锁定 Git blob 完全一致（包括行尾）。查询不会创建、刷新或修复缓存。来源验证不等于远端认证、签名或全仓兼容性证明。
- 对传递 Git 依赖，应用根锁里可以不重复登记。若存在与该导入键和清单原始 Git 来源字符串都相同的行，它必须唯一，且完整小写提交号与声明包的锁一致。此处按原始来源选行，不按显示名、导入别名或去掉 `.git` 的身份字符串匹配。冲突时先对齐两份锁和本机检出，再重试；应用锁不能补替声明包缺失的锁，也不改变声明引用的核对。
- 本地 path 依赖仍可参与语义检查，但没有 Git pin，不能导出其稳定身份。未来未安装或未锁的 Git 依赖也不猜测其身份。
- 普通 `.wanglib` 返回 `E_STABLE_SYMBOL_ARCHIVE`：稳定符号身份只从源项目生成。新归档可在 `.pack.json` sidecar 携带[可选来源声明](./archive-provenance.md)，但声明未认证，不能凭归档中的值生成持久 ID；`--verify-source` 旧归档核验已移除。旧 `wang symbols` 的 `mN` 键只在单次检查有效；VM 热更中的模块路径/入口角色也不是持久 ID。
- 稳定符号查询不会修改既有归档、执行键或 C ABI，也不承诺设备消费、签名或从无证明的历史产物恢复身份。

复现：`cargo test --locked --offline -p wang-cli --test stable_symbols`（含 schema/field ID 跨版本稳定、类改名、字段重排与跨 namespace 区分用例）。依赖仓库和锁都在隔离测试目录通过本机 Git 构造；不会触达生成地址。
