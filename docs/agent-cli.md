# Agent 与人类共用的 CLI 契约

Wang CLI 默认输出面向人类可读；给 Agent/CI 的操作使用单份带 `format` 版本的 JSON，失败时非零退出且不输出半成品。不要从 IR 视图推断执行路径，不要把 `capabilities` 声明当作实机证据。

## 推荐查询顺序

| 目的 | 命令 | 输出格式 / 边界 |
|---|---|---|
| 版本与语言契约 | `wang version` / `wang capabilities --json` | `wang X.Y.Z` / `wang-capabilities/1`；不探测工具链 |
| 发布变化与审计 | `wang changelog` / `wang changelog --json` | 人类可读发布说明 / `wang-changelog/1`；可加 `--version VERSION` 或 `--all` |
| 检查且不执行 | `wang check PATH --json` | `wang-check/1`；诊断含稳定 `code`、UTF-8 `span` 与行列 |
| 布局与类型身份 | `wang layout PATH --type NAME --json` | `wang-layout/1`；类对象不暴露布局 |
| 符号与 CFG | `wang symbols PATH --json` / `wang stable-symbols PATH --json` / `wang ir PATH --json` | `wang-symbols/1` / `wang-stable-symbols/1` / `wang-ir/1`；`stable-symbols` 同时返回 `symbols`（`wsym1:`）、`schemas`（`wsch1:`）与字段（`wfld1:`），内部编号不是持久身份 |
| 诊断解释 | `wang explain CODE` | 注册码的严重度、摘要、修复建议；未注册码明确报告 |
| 单文档符号查询 | stdin + `wang editor --offset N [--rename NAME]` | UTF-16 偏移；只验证候选名，不写文件 |
| 语义重命名计划 | `wang refactor find-usages ...`、`rename ...`、`rename-patch ... --multi-file` | `wang-refactor-*/1`；先校验快照摘要，只读计划/补丁，不写源码 |
| 测试发现/结果 | `wang test PATH --list --json`、`wang test PATH --result-json` | 机器可读测试清单与执行结果 |
| 性能/分析 | `wang pprof PATH --json`、`wang analysis PATH --json` | `wang-pprof/1` / `wang-analysis/1`（解释器范围） |
| 包图/构建计划 | `wang package-graph PATH --json`、`wang build . --all --out dist --plan --profile local` | 只读检查，不执行钩子/Git/构建；计划输出 `wang-build-plan/1` |
| 热更/守护 | `wang run . --watch --error-format json` | stderr `wang-source-watch/1` 单行事件；批次提交协议见 `hot-reload.md` |

## 约定

- 所有 `--json` 查询先核对 `format` 与退出码；诊断按 `file`、源码区间排序。错误与拒绝路径不会静默回退解释器或伪装成成功。
- 破坏性改动不保留兼容层：字段分隔符只用 `;`，类型名只用 Go 风格全称，旧 `WANGLIB` 归档明确拒绝。
- 变更与审计证据同时面向人类维护：用户读 [CHANGELOG.md](../CHANGELOG.md)，完整改革/变更/审核台账见 [change-records.md](change-records.md)。
- 本页是查询入口说明，不新增语言契约（`wang capabilities` 仍列出 24 项基础契约）；所有命令的具体输出字段以对应规格/测试为准。
