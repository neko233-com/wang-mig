# local-development

## Purpose
定义基座重构期 Windows x64 本地开发验收、同批测试的证据要求和失败处理。优先复用已初始化的 x64 MSVC 工具环境，保持编译选项和产物一致，不替代发布矩阵或远端审查。

## Requirements

### Requirement: Local main candidate
基座重构期 MUST 在本地 main 完成一批改动和测试。验收入口 MUST 使用当前工作树源码构建并检查 CLI，不拉取、不推送、不操作 PR、不等待远端 CI。稳定候选的额外检查仅产生本地证据。

#### Scenario: Offline candidate
- **WHEN** 在依赖已缓存的 Windows x64 开发环境运行 verify-main.ps1 -Stable
- **THEN** 执行本地 Rust、规格、Wang 格式、VM、严格 native 检查和生成用例、样例、文档、一致性复核；成功不触发远端操作或发布。

#### Scenario: Invalid evidence
- **WHEN** 子命令失败、严格套件结果缺失、零通过、出现失败、意外跳过、VM/native 通过数不同或 native 报 unsupported
- **THEN** 脚本以非零退出，不把旧二进制或历史结果当作成功，保留诊断供本地修复。

### Requirement: Change and audit records
行为、兼容性、发布或验证相关的改动 MUST 同步更新 `CHANGELOG.md`、`docs/change-records.md`、对应规格/文档/测试，并记录实际执行的命令、结果、平台范围与未覆盖项。原生只读 `wang changelog [--version VERSION] [--all] [--json]` MUST 从内嵌 `CHANGELOG.md` 暴露 `wang-changelog/1`；不得把旧提交、单平台或未执行结果写成当前门禁通过。

#### Scenario: Current version changelog is queryable
- **WHEN** 在任意目录执行 `wang changelog --json`
- **THEN** stdout 为单份 `wang-changelog/1`，`current_version` 等于 `Cargo.toml` workspace 版本，且 `releases` 包含当前版本的 `date` 与分节条目

#### Scenario: Unknown changelog version is rejected
- **WHEN** 执行 `wang changelog --version 9.9.9`
- **THEN** 退出码非 0、stdout 为空、stderr 指明未知版本，不产生部分 JSON

### Requirement: Stable test identities
稳定开发候选 MUST 核对公开发现清单与一轮严格 VM、一次严格 native 的逐项身份，以规范化相对文件路径和测试函数名为键。测试数相同不是充分证据。Windows 功能收敛验收或专项风险复核可显式选 Deep，增加 VM 串行、重复一致性、输入鲁棒性和任务竞争轮数。

#### Scenario: Missing or substituted execution
- **WHEN** 同数不同名、重复、遗漏、未解释跳过或不合法签名出现
- **THEN** 验收失败；成功时保存 CLI 摘要、发现清单和各模式可比较的清单，不能把跳过算作运行。
