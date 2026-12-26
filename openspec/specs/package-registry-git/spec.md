# package-registry-git — `wang.toml`、Git tag 依赖、`wang.lock` 与包缓存

## Purpose

> 范围：包清单字段、依赖四形态、解析与克隆、lock 文件、本地缓存、库包入口装载、CLI 包命令。
> 不含：文件导入解析规则（见 [`../language-core/spec.md`](../language-core/spec.md) R12）、模块装载内部（见 [`../interpreter/spec.md`](../interpreter/spec.md)）。
> 实现：`crates/wang-core/src/manifest.rs`、`crates/wang-core/src/loader.rs`、`crates/wang-cli/src/main.rs`。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-manifest-fields | `[package]` 字段与默认值 | [implemented] |
| R2-dependency-forms | 依赖四形态与 path 优先 | [implemented] |
| R3-lock-file | `wang.lock` 结构与写入时机 | [implemented] |
| R4-cache | 缓存目录与浅克隆命令 | [implemented] |
| R5-package-entry | 库包 `entry` 装载 | [implemented] |
| R6-cli-commands | `new` / `add` / `get` / `clean` | [implemented] |
| R7-offline-reuse | 离线复用缓存与清理 | [implemented] |
| R8-tag-pinning | tag 不可变性风险与 commit pin | [implemented] |
| R9-branch-support | branch 形态与 CLI 接线 | [partial] |

---

## Requirements

### Requirement: R1-manifest-fields — `[package]` 字段与默认值 [implemented]

`wang.toml` 的 `[package]` 段 MUST 支持 `name`（必填）、`version`（默认 `0.1.0`）、`entry`（默认 `src/main.wang`）、`description`（默认空串）、`authors`（默认空数组）。

- 依据：`crates/wang-core/src/manifest.rs`（`PackageInfo` 与 `default_version` / `default_entry`）
- 约束：清单缺失时目录含 `src/main.wang` 或 `main.wang` 可作为匿名包；直接给 `.wang` 文件路径走单文件模式（见 language-core R1）；清单解析错误 MUST 报 `invalid wang.toml: ...`。

#### Scenario: R1-manifest-fields 场景
- **Given** 最小 `[package]` 段只写 `name = "demo"`，**When** `wang get` 解析，**Then** `version` 为 `0.1.0`、`entry` 为 `src/main.wang`；`wang new --lib` 生成的库包 entry 为 `src/lib.wang`。

### Requirement: R2-dependency-forms — 依赖四形态与 path 优先 [implemented]

`[dependencies]` 每项 MUST 支持四种形态：`git` + `tag`、`git` + `branch`、仅 `git`、`path`；`path` 形态 MUST 优先于 `git` 解析，路径经 `canonicalize` 规范化；既无 `path` 也无 `git` MUST 报 `dependency needs either \`git\` or \`path\``。

- 依据：`crates/wang-core/src/manifest.rs`（`Dependency { git, tag, branch, path }`、`resolve_dependency`）
- 约束：`path` 相对包根目录解析；`git` 形态缺省解析到默认分支（`head`）；`tag` 与 `branch` 同时存在时以 `tag` 优先参与缓存目录命名（实现取 `tag.or(branch)`）。

#### Scenario: R2-dependency-forms 场景
- **Given** `mylib = { path = "../mylib" }`，**When** 装载，**Then** 直接规范化本地路径，不触发 `git clone`；既无 `path` 也无 `git` 时诊断含 `dependency needs either`。

### Requirement: R3-lock-file — `wang.lock` 结构与写入时机 [implemented]

`wang.lock` MUST 为 TOML：`version = 1` + `[[packages]]` 列表，每项含 `name`、`git`、`tag`（或 branch）、`commit`；lock MUST 在 `resolve_all` 递归解析全部依赖后写入包根；无实际 Git 依赖（纯 path，包括 path 优先的覆盖）时 MUST 不创建、改写或删除根锁。

- 依据：`crates/wang-core/src/manifest/graph.rs`（`Walk` 采集经核对的提交，`collect` 在整图解析后写入根锁）。
- 约束：`commit` 仅 Git 依赖记录，path 依赖不记录来源、引用或提交。`tag` 字段取标签或分支原值；同一 Git 缓存根只遍历一次，锁文件按依赖名和准确来源各记一行。

#### Scenario: R3-lock-file 场景
- **Given** 一个 git tag 依赖已解析，**When** 执行 `wang get`，**Then** 包根生成 `wang.lock`，内容片段形如：
```toml
version = 1
[[packages]]
name = "mylib"
git = "https://github.com/neko233-com/mylib"
tag = "v0.1.0"
commit = "..."
```

### Requirement: R4-cache — 缓存目录与浅克隆命令 [implemented]

git 依赖 MUST 落到本地缓存：根目录取环境变量 `WANG_HOME`，缺省 `%USERPROFILE%\.wang`（回退 `$HOME/.wang`）；子目录 `pkg/<git 名>-<tag|head>`，git 名去除 `.git` 与协议前缀并把 `/ : \ @` 替换为 `-`；克隆命令 MUST 以隔离配置执行 `git clone --depth 1 --template= --no-recurse-submodules [--branch <tag|branch>] <git> <target>`，并关闭提示、重定向与 lazy fetch。获取入口 MUST 在启动 Git 前按进程策略准入传输：`https://` 默认允许，`file://` 需显式允许 `file`，其他协议以 `E_GIT_TRANSPORT` 拒绝；策略排除 HTTPS 或本地来源时同样拒绝。

- 依据：`crates/wang-core/src/manifest.rs`（`wang_home`、`package_cache_dir`、`resolve_dependency` 的 `Command::new("git")`）
- 约束：缓存目标含 `.git` 时直接复用，不再克隆（离线复用不受传输准入影响）；克隆失败 MUST 报 `git clone <git> failed: <stderr>`；缓存目录名不含 commit，版本固定由 lock 的 `commit` 承担（见 R8）。证据：`manifest::git_isolation_tests::git_transport_admission_matches_policy`、`git_isolation_tests::transport_git_hardens_env_and_args`、`wang-cli/tests/git_package_unix.rs`、`wang-cli/tests/git_https_fixture.rs`（loopback TLS/smart-HTTP 首装与 `--update`，证书拒绝与 `GIT_SSL_NO_VERIFY` 清除）。

#### Scenario: R4-cache 场景
- **Given** `mylib = { git = "https://github.com/neko233-com/mylib", tag = "v0.1.0" }`，**When** 首次 `wang get`，**Then** 缓存落在 `$WANG_HOME/pkg/github.com-neko233-com-mylib-v0.1.0`，克隆深度为 1。

### Requirement: R5-package-entry — 库包 `entry` 装载 [implemented]

`import 包名;` MUST 先查内置官方包；未命中时装载该依赖包清单的 `package.entry` 指向文件，而不是依赖包根目录；库包 MUST 把 entry 指到 `src/lib.wang` 才能被其它包导入。

#### Scenario: R5-package-entry 场景
- **Given** 库包 `mylib` 的 `wang.toml` 为 `entry = "src/lib.wang"`，**When** 主包 `import mylib;`，**Then** 装载 `mylib/src/lib.wang` 并可调用其 `pub` 导出项；entry 误指不存在路径时报无法打开该文件的诊断。

**R5-package-entry 约束与验证依据**

- 依据：`crates/wang-core/src/loader.rs`（内置包分支 `builtin_packages::lookup`；外部包 `dep_manifest.entry_path(&dep_root)` → `load_module`）、`builtin_packages.rs`、`manifest.rs::Manifest::entry_path`
- 约束：内置包命中时不需要 `wang.toml [dependencies]`；未声明且非内置的包名报 `` package `<x>` is not declared in wang.toml [dependencies] ``；依赖自身清单加载失败按诊断处理；跨模块调用形式 `别名.fn()`、`new 别名.Type { }`（见 language-core R12）。

### Requirement: R6-cli-commands — `new` / `add` / `get` / `clean` [implemented]

CLI MUST 提供：`wang new PATH [--lib]`（生成 `wang.toml` + `src/` + `.gitignore`）、`wang add NAME --git <url> [--tag <t>] | --path <p> [--project <dir>]`（追加 `[dependencies]` 条目）、`wang get [PATH] [--update]`（递归解析并写 lock，打印 `resolved N package(s)` 与各包路径；`--update` 刷新 rev 到当前 tip）、`wang clean [PATH]`（删除 `build/` 与 `dist/`）。

#### Scenario: R6-cli-commands 场景
- **Given** 空目录 `demo`，**When** 执行 `wang new demo`，**Then** 生成 `wang.toml`、`src/main.wang`、`.gitignore`，输出 `created package ...`。
- **Given** 包根存在 `wang.toml`，**When** 执行 `wang add utils --git https://github.com/neko233-com/utils --tag v1.0.0`，**Then** 追加 `utils = { git = "...", tag = "v1.0.0" }` 并打印 `added dependency \`utils\``；`wang get` 打印 `resolved N package(s)` 及各包路径并写 `wang.lock`。

**R6-cli-commands 约束与验证依据**

- 依据：`crates/wang-cli/src/main.rs`（`cmd_new` / `cmd_add` / `cmd_get` / `cmd_clean`）
- 约束：`wang new` 在目标已存在且非空时报 `<path> already exists and is not empty`；`wang add` 写入成功打印 `added dependency \`<name>\``；`.gitignore` 内容为 `/build/`、`/dist/`、`/wang.lock`；`wang add` 当前只写出 `git+tag`、纯 `git` 与 `path` 三种行形式，`branch` 形态需手编 TOML（见 R9）。

### Requirement: R7-offline-reuse — 离线复用缓存与清理 [implemented]

缓存目标已存在 `.git` 时 MUST 直接复用本地副本，不要求网络；清理 MUST 经 `wang clean` 删除构建产物目录，包缓存本身不由 `clean` 清除。

- 依据：`crates/wang-core/src/manifest.rs`（`target.join(".git").exists()` 复用分支）、`main.rs::cmd_clean`（仅 `build` / `dist`）
- 约束：离线复用不校验缓存与远端 tag 是否一致（见 R8）；手动删除 `$WANG_HOME/pkg` 可强制重新克隆；缓存内依赖清单变更会随递归解析重新读取。

#### Scenario: R7-offline-reuse 场景
- **Given** 缓存中已有该依赖且断网，**When** 再次 `wang get`，**Then** 直接复用缓存路径，不发起 `git clone`；`wang clean` 只删 `build/` 与 `dist/`，缓存保持不变。

### Requirement: R8-tag-pinning — tag 不可变性风险与 commit pin [implemented]

lock 文件 MUST 记录每个 git 依赖解析时的 `commit`；后续解析 MUST 读取 lock，并在调用方（`wang get` / `wang run` / `wang check` 的依赖装载）中强制缓存检出该 commit。

#### Scenario: R8-tag-pinning 场景
- **Given** `wang.lock` 已固定 `commit`，**When** tag 被强推移动后再次普通 `wang get`，**Then** 缓存被 checkout 回 lock commit，lock 记录仍是旧 rev，编译内容不随 tag 漂移。
- **Given** lock commit 在远端已不可达，**When** 解析，**Then** 输出无法 checkout pin commit 的错误并非 0 退出。
- **Given** lock 已固定旧分支提交，**When** 执行 `wang get --update`，**Then** 缓存 detach 到该远端分支本次获取的提交，lock 重写为核验过的新 HEAD。

**R8-tag-pinning 约束与验证依据**

- 依据：`crates/wang-core/src/manifest.rs`（`manifest/graph.rs::Walk` 记录 `commit`；`manifest/graph.rs::Selections` / `ensure_commit` 读取并 checkout pin；`manifest/update.rs::refresh_to_tip` 供 `--update` 精确更新；`loader.rs` 依赖解析走 locked 版本）
- 约束 1：普通解析时缓存 HEAD 与 lock commit 不一致，先查本地提交对象，缺少才尝试获取，再 `git checkout --detach <commit>`。
- 约束 2：拿不到 pin commit 时 MUST 报错并中止，不得回退到 tag 当前指向。
- 约束 3：Git 依赖的 lock 缺失时按 tag 克隆并写锁；已存在但无法读取、损坏或版本不受支持的 lock MUST 明确拒绝，不得按缺失处理。`get` 与 `get --update` 也检验已解析 path 依赖自己的锁，包括无下级依赖的叶子；拒绝时不得写根锁。源码 watch MUST 跟踪包根及导入依赖的 lock，包括尚未存在的文件。
- 约束 4：普通 `wang get`（未带 `--update`）MUST 保留既有 lock 条目的 `commit`，重写 lock 时沿用旧 rev；缓存检出与 lock 记录都不得被漂移后的 tag / 分支头覆盖。
- 约束 5：单个直接 Git 依赖顺序执行 `wang get --update` 时，MUST 在创建或访问缓存前按 Git 完整引用格式校验所选名称。无论新克隆还是复用缓存，MUST 精确获取 origin 的 `refs/tags/<tag>`、`refs/heads/<branch>` 或未指定时的远端 `HEAD`（标签优先）。MUST 只在本次单引用获取成功后解析到完整提交号，以该提交号 detach 并核对实际 HEAD 后才能写入更新记录。
- 约束 6：普通解析在本地发现声明的 tag/branch 指向与 lock commit 不一致时，MUST 打印一条 `[wang] lock: ... moved; keeping pinned commit ...` 告警，但仍保持 lock commit；仅 `--update` 允许前进。

#### Scenario: Distinguish branches, annotated tags and remote HEAD
- **WHEN** a branch has advanced but a same-name annotated tag and the default branch point elsewhere
- **THEN** an explicit update MUST use only the selected remote reference peeled to a commit, not the current checkout, local branch or previous fetch result
- **AND** an ordinary get with the pinned object installed MUST retain that pin offline

#### Scenario: Preserve the lock on a failed direct refresh
- **WHEN** the selected reference is invalid, missing, cannot resolve to a commit, or checkout fails or disagrees with that commit
- **THEN** the update MUST fail before writing the root lock, retaining its original bytes
- **AND** a selected tag with the same locked dependency name, origin and reference MUST NOT advance to a different commit even on a fresh clone; changing the declared tag explicitly selects a new reference

#### Scenario: Reject ambiguous selected Git pins before cache access

- **WHEN** multiple lock rows match the same selected dependency name and exact declared Git origin, even if the rows have different references or identical commits
- **THEN** ordinary load, source watch, durable identity resolution, get and get with update MUST reject the ambiguity before accessing that dependency cache and MUST NOT rewrite the lock
- **AND** a different name or origin alone MUST NOT collide, and a local path override MUST NOT select or emit a Git pin for its dormant Git metadata

#### Scenario: Do not emit an ambiguous version-1 lock

- **WHEN** two collected Git records would have the same name and origin in the root lock
- **THEN** get MUST reject the conflict before writing the root lock, rather than allowing a subsequent load to interpret the first row

#### Scenario: One transitive selection across get, source loads and configuration snapshots

- **WHEN** an application imports a package that declares a Git dependency
- **THEN** ordinary resolution MUST use the exact dependency name and Git origin to select the application and declaring package pins from the validated lock inputs, without a second lookup from disk for that edge
- **AND** one available pin is binding, two matching pins agree, and disagreement or a selected Git row without a full lowercase commit MUST fail before accessing that edge's Git cache
- **AND** no pin is inferred from a different name or origin, local path overrides do not consult dormant Git rows, and durable identity queries keep their independent proof rules

#### Scenario: Explicit transitive refresh respects a maintained child lock

- **WHEN** the application requests an explicit update and an independent declaring package lock selects a Git commit
- **THEN** the exact fetched tip MUST agree with that child pin before it can replace an older application branch pin, with no weakening of the same-tag guard
- **AND** a missing child pin permits a normal explicit update; the command MUST NOT create or update a lock in that declaring package

#### Scenario: Publish a coherent version-1 graph

- **WHEN** dependencies share a canonical checkout during a single resolution
- **THEN** the first selection MUST NOT be replaced by a conflicting later edge; get records each distinct name and exact origin once while traversing that package once
- **AND** get and update MUST validate the locks of all selected packages including Git leaves, require verified Git commits, and finish validation and encoding before writing the root lock
- **AND** on a resolution or validation failure the original root lock bytes or absence MUST be preserved; this does not promise cache rollback, concurrent writer isolation or crash-safe file replacement

### Requirement: Durable queries reconcile selected transitive Git pins

Durable identity consumers MUST require a matching application pin, if present, to agree with the declaring package's required Git commit.

#### Scenario: Application and declaring package select the same dependency

- **WHEN** stable source symbols or the provenance sidecar writer follows a transitive Git edge
- **THEN** it MUST use the validated lock snapshots and require the declaring package's unique full commit and matching manifest reference
- **AND** a selected application row with the same dependency key and exact declared Git origin MUST be unique, have a full lowercase commit and identify the same commit before access to that leaf checkout
- **AND** disagreement or invalid selection MUST report a lock diagnostic without emitting identities, publishing a package or repairing the checkout

#### Scenario: Independent rows cannot select or supply a declaring pin

- **WHEN** the application has no exact row or only rows for another name or another origin
- **THEN** those rows MUST NOT prevent an independently proven declaring pin from being checked
- **AND** an application row MUST NOT replace a missing declaring pin, relax its reference check, or change ordinary path selection

### Requirement: R9-branch-support — branch 形态与 CLI 接线 [partial]

清单结构 MUST 允许 `branch` 字段，缓存目录与 lock 字段把 `branch` 当作 tag 的同等待择项；但 `wang add` CLI 当前未提供 `--branch` 写入开关。

- 依据：`crates/wang-core/src/manifest.rs`（`Dependency.branch`、`resolve_dependency` 的 `dep.branch`、lock 中 `tag.or_else(|| branch)`）、`main.rs::cmd_add`（仅 `--git` / `--tag` / `--path`）
- 约束（残缺）：branch 依赖可手编 `wang.toml` 为 `{ git = "...", branch = "main" }` 并被解析；`wang add` 不会生成 branch 行；分支漂移风险同 R8。

#### Scenario: R9-branch-support 场景
- **Given** 手编清单 `utils = { git = "https://github.com/neko233-com/utils", branch = "main" }`，**When** `wang get`，**Then** 以 `--branch main` 浅克隆到 `-head` 之外的 branch 缓存目录，lock 记录 branch 名与 commit。

#### 审计实测备注（2026-12-07，lane-libs 报告）

- **branch 形态实测通过**：手编 TOML `{ git = "...", branch = "main" }` 可被解析、浅克隆、写 lock 并在解释器与 AOT 跑通；`wang add` 仍不生成 branch 行（R9 残缺保留）。
- **tag 快照与现行语法存在代差**：部分已发布远程 tag 的库源码仍用旧的逗号字段分隔写法，现行解析器显式拒绝（`expected ';' after field`）。此类 tag 依赖能完成克隆/检出/写 lock，但编译失败；`main` 分支源码已刷新到 `;` 写法。消费方在 tag 修复前应锁 branch 或本地 `path`。
- **lock 重写口径已收紧（2026-12-08）**：普通 `wang get` 重写 lock 时沿用既有 lock 的 `commit`，不再用漂移后的 HEAD 覆盖；`wang get --update` 才 fetch 并 detach 到 tag/branch tip 后刷新 rev。本地 tag ref 缺失时漂移告警为 best-effort，不影响 pin 语义。
- **依赖名匹配口径**：lock 条目按 `name + git` 双键匹配；path 依赖不写 commit。
- **清单 local-only 口径**：`libraries/libraries.json` 中远端 404 或尚未推送的条目 MUST 标 `"local_only": true` 且 `"tag": null`；版本号只写在库自身 `wang.toml`，清单不得登记远端不存在的假 tag。
- **2026-12-08 离线工具库登记**：新增 13 个不依赖活服务的外部库（url / base64 / semver / retry / pool / ringbuffer / bloom / validation / log / otel / timeutil / uuid / http），各自 `wang.toml` 均 `entry = "src/lib.wang"`；在授权推送前一律按 local-only 登记，`tag` 为 `null`。`wang-otel` 与 `wang-http` 为 `partial`：前者只序列化 OTLP-ish JSON、不开网络导出；后者只做请求/路由构建、不开 socket。
