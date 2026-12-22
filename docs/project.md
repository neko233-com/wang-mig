# 多项目工作区、构建钩子与工程模板

> 源码依据：`crates/wang-core/src/project.rs`（工作区发现）、`crates/wang-core/src/manifest.rs`（`[build]` 钩子配置）、`crates/wang-cli/src/main.rs`（`--all`、生命周期包装、`new --template`、`build-bin --backend`）。
> 包与依赖规则见 [`./packages.md`](./packages.md)；任务运行器见 [`./libraries.md`](./libraries.md) 与 [`../openspec/specs/task-runner/spec.md`](../openspec/specs/task-runner/spec.md)。

状态锚点：2026-12-07 debug 构建实测；下文标注 `[implemented]` 的条目均在本机跑通。

入口若是源码文件，沿既有父目录范围查找最近的 `wang.toml`；指定目录只读取该目录的清单。只有清单目录项不存在时才继续查找或使用无清单的默认入口。发现的清单无法访问、不是常规文件或未通过 TOML/清单类型校验时，命令报出该路径并停止，不会当成开放项目。源码 watcher 遇到这类错误仍保留上次成功装载的程序与授权，修复后可继续热更。

## 1. `wang.project.toml` 工作区 `[implemented]`

### 1.1 文件格式

仓库根放一个 `wang.project.toml`，用 `[workspace]` 段声明成员包：

```toml
[workspace]
members = ["apps/*", "libs/foo"]
```

| 字段 | 类型 | 默认值 | 说明 |
|---|---|---|---|
| `members` | string 数组 | `[]` | 成员包相对路径；条目可含 `*` 通配符（匹配单段目录名） |

- 路径相对工作区根解析；支持显式目录（`libs/foo`）与通配目录（`apps/*`）。
- 通配符只匹配**一段**目录名；`*` 不跨路径分隔符。
- 命中的基目录会继续**递归向下**收集所有含 `wang.toml` 的嵌套 Wang 项目；`build` / `dist` / `target` / `.git` / `.deploy` 目录跳过。

### 1.2 命令与输出

`check` / `build` / `test` 支持 `--all`，在当前路径向上查找 `wang.project.toml`：

```text
wang check --all
wang build --all
wang test --all
```

- 逐个成员执行；每个成员打印一行：`member <name> (<relative-path>) ... ok` 或 `... failed: <原因>`。
- 末尾打印汇总行：`workspace: <N> member(s), <M> ok, <K> failed`。
- 任一成员失败，命令退出码非 0；其余成员仍继续跑完。
- `wang test --all` 按已发现成员的目录划分测试文件。父成员不递归进入另一个已发现成员的根目录；子成员仍单独执行，VM、native 和 `--list-groups` 使用相同范围。严格模式中，父成员没有选中自有测试会失败，不能借子成员的测试通过。普通目录测试不受影响。
- 普通执行及组路径列举：**没有** `wang.project.toml` 时，`--all` 与省略它行为一致，保留命令指定的文件或目录。例如 `wang check tools/probe.wang --all` 检查该文件，`wang build tools/probe.wang --all --mode lib` 也不会改用清单的默认入口。`wang test tests/unit --all --list-groups` 仅列出该子树内的测试组，子目录本身无需是包。
- 若要操作整个普通包，请显式指定包目录。找到工作区时，`--all` 仍以声明的成员为准；工作区清单损坏会报错，不会退回单包。

### 工作区测试清单

`wang test . --list --all --json` 从已声明的本地工作区返回单份 `wang-workspace-tests/1` 清单，不启动测试、钩子、初始化或程序。省略 `--json` 可读缩进版。每个成员用相对于工作区的 UTF-8 路径识别（根成员为 `.`，分隔符为 `/`）；同名包仍分别列出，成员保留自己的文件、组、用例、排除记录和计数。

筛选、`--profile` 与 `--group` 按各成员执行同一选择规则，组路径相对成员；只要有成员找不到所指定的组或检查失败，就退出 1，返回诊断和空 `members`，不返回部分目录。只读取受信本地工程、内置包和声明的本地路径依赖，不启动 Git 或写锁及缓存。这不是文件系统沙箱，不改变普通单工程 `wang-tests/1` 或实际测试运行。

### 工作区输出目录

`wang build --all -o out` 选中多个成员时，`out` 是共同的输出根。每个成员拥有不同的子目录：工作区根成员写入 `out/workspace-root`，其余成员写入 `out/member-<sha256>`。摘要使用规范化的工作区相对路径（用 `/` 分隔，不含绝对路径或包名）。成员同名不影响位置，重复构建使用同一位置；命令按成员打印 `member output (<relative-path>): <dir>`，可据此获取产物。输出映射冲突、成员规范路径不在工作区内或目标槽位不是普通目录时，在执行任何成员钩子前报错。工作区仅有一个成员或没有工作区时，原来路径不变。

`wang build --all --mode lib` 选中多个成员且没有 `-o` 时，每份库和清单写入各自的 `<成员根>/build/`，不再共用调用目录的 `build/`。例如根成员和 `apps/child` 都叫 `sample`，将在 `build/` 和 `apps/child/build/` 分别得到 `sample.wanglib` 和 `sample.pack.json`。想集中收集产物时用 `-o out`。隐式目录也在所有成员钩子前检查，拒绝规范路径越界、重复或已有的非普通输出目录。单成员、单包、`build-lib` 以及默认的原生和 Web 输出路径不变。

### 1.3 边界

- 旧的 `--all` 只做发现与逐个执行，不按依赖排序。
- 成员包自身的 git / path 依赖解析规则不变（见 [`./packages.md`](./packages.md) §3）。
- `--all` 仅支持 `check` / `build` / `test`；`run` / `pprof` / `analysis` / `build-bin` / `build-lib` 不批量执行。
- 显式成员路径不存在时直接报错；通配符无命中视为空成员集，不报错。

### 只读成员依赖计划

```toml
[workspace]
recursive = false
members = [".", "libs/shared", "apps/server", "apps/client"]
```

```text
wang workspace-plan .
wang workspace-plan . --profile dev
```

在显式选中的本地目录读取 `wang.project.toml` 和成员各自直接的 `wang.toml`。首次只支持 1–256 个字面成员目录（`.` 为根包）、4,096 条依赖声明、每份清单最多 64 KiB。不扫描子树，不使用通配符。成员标识是区分不同目录的规范相对路径，不是包名。

每个 `[dependencies]` 项必须只含 `path`，并指向另一个已声明成员；路径相对该成员，用 `/` 分隔，`..` 只能在向下进入目录之前使用，且不能离开工作区。例如 `apps/server/wang.toml` 可以声明 `shared = { path = "../../libs/shared" }`。Git、混合选择器、缺失或未声明的成员、重定向目录都报告错误，不生成不完整的计划。

输出单个 `wang-workspace-plan/1` JSON：`plan.members` 保留依赖键和目标路径，`plan.ready_batches` 把所有先决包放进更早的一批；同一批按路径排序。同一个成员通过两个依赖键引用时，保留两个键，但只计一次先决包。命名 profile 必须在所有成员中存在，各成员独立报告其实际 allow/deny（`allowed_modules: null` 表示清单未限制）；不授予或合并权限。失败退出码为 1，`plan` 为 `null`；循环诊断给出一条确定的带依赖键的闭环。

也可以传入多次 `--changed`，得到一个独立的 `wang-workspace-affected/1` JSON：

```sh
wang workspace-plan . --changed libs/shared/src/lib.wang --changed apps/demo/src/main.wang
```

路径是所选工作区内现存的普通文件，使用相对路径和准确大小写。计划按声明的依赖关系，列出变更文件所属的最深成员及其传递依赖方，只给出候选测试成员的标签和批次，不生成执行命令。现有的 `wang test MEMBER` 可能继续扫描嵌套成员，不能把这些标签直接当成排他执行范围。命令本身不运行 Git、测试或 hook，不写缓存或锁。工作区或成员配置变化，或存在生命周期 hook 时，会保守地返回全成员计划。文件已删除、路径不明或跨出边界时，命令拒绝给出部分计划，请改跑全量检查。未列出的测试不代表可以安全跳过：计划不分析声明之外的影响。


这是根据清单生成的次序，不是依赖版本解析、源码可达性或平台兼容性验证。它不运行测试、钩子或构建，不访问 Git，不写锁或缓存，也不改变旧的 `--all` 顺序。工作区要由调用者信任并保持稳定；这不是文件系统沙箱。


#### Run one exact declared member (local VM)

```text
wang test . --workspace-member=. --list --json
wang test . --workspace-member=libs/shared --strict
```

Use the literal member path printed by `workspace-plan`; the positional path
is the workspace root, not the test folder. The root member ID is `.`.
Declared nested members are separate. An undeclared nested package/workspace,
redirected or ambiguous path, lifecycle declaration, or non-local dependency
makes this route refuse. It does not automatically execute an affected plan.
The initial bound is 4,096 walked entries, 16 selected test files, 512 cases,
64 source modules and 4 MiB of filesystem source per checked test file.
Standard test build/output directories are not walked.

The JSON remains `wang-tests/1` with an explicit `workspace_member` on
success; file/group labels are relative to that member. Listing and the
sequential ordinary VM schedule only test annotations in each selected entry
file; imports can still run permitted initialization or code called by the
selected tests. This is not a runtime sandbox or proof that other tests can be
skipped. The opt-in route does not run hooks, native builds or Git, and does not
write project locks or caches itself. Existing directory and `--all` tests
are unchanged.

### 只检查一个声明成员的程序入口

```sh
wang check . --workspace-member=apps/client --profile client --json
wang check . --workspace-member=apps/server --profile server
```

成员 ID 大小写和路径拼写必须与明确声明相同；`.` 只在声明为成员时选择工作区根。
命令先验证现有显式本地工作区图（包括其他成员的清单、路径边以及无钩子条件），
只接着读取所选成员在其清单中声明的包内相对入口，和它实际导入的源码闭包。
本模式的相对源码导入不接受 `..`；所选声明依赖图的本地键不能与内置包同名。
不走测试发现，不读取无关成员源码，不调用 Git 或钩子，也不读写锁文件或生成产物。
命名 profile 按普通入口检查，仅要求所选工程声明该 profile，并对其实际导入执行权限检查。
仍使用普通 `wang-check/1` 和现有诊断输出；支持 `--ownership`，但不与 `--all` 或
编辑器 `--session` 合用。无需提供新根配置，不改变默认 `check`。这是有限本地检查，
不是自动调度、源码监视器或运行时沙箱。

## 2. 构建生命周期钩子（Wang 脚本）`[implemented]`

`wang.toml` 支持 `[build]` 段，声明在构建 / 测试 / 打包前后由**解释器**执行的 Wang 脚本：

```toml
[package]
name = "mygame"
version = "0.1.0"
entry = "src/main.wang"

[build]
before = "scripts/before.wang"
after = "scripts/after.wang"
on_fail = "scripts/on_fail.wang"
```

| 字段 | 说明 |
|---|---|
| `before` | 主操作开始前执行；失败即中止，不进入主操作 |
| `after` | 主操作成功后执行；失败按操作失败处理 |
| `on_fail` | 主操作失败后执行；其失败不覆盖原始错误 |

语义：

- 钩子脚本路径相对包根解析；脚本本身也是 Wang 程序，`fn main()` 返回非零整数即失败，运行时错误同样失败。
- 钩子失败透传退出码：`before` 失败 → 中止后续；主操作失败 → 先跑 `on_fail`，再返回原始错误；`after` 失败 → 返回钩子错误。
- **只允许 Wang 脚本**；不提供、也不允许在 `wang.toml` 里塞外部 shell 命令。
- 挂载点：`build`、`test`、打包（`build-bin`、`build-lib`）。`check` 不挂钩子。

示例脚本 `scripts/before.wang`：

```wang
fn main() {
    Io.Println("[hook] before build");
}
```

失败钩子示例（退出码 1）：

```wang
fn main() -> int {
    Io.Println("[hook] failing on purpose");
    return 1;
}
```

## 3. `wang new --template` `[implemented]`

```text
wang new <path>                  # 默认最小工程（应用或 --lib 库包）
wang new <path> --template plugin # 可运行热更插件工程
wang new labels --template extension # Wang 语言扩展库（已写待验），见 language-extensions.md
```

`plugin` 模板生成：

| 文件 | 作用 |
|---|---|
| `wang.project.toml` | 工作区描述，`members = ["."]` |
| `wang.toml` | 包清单，含 `[build]` before / after 钩子示例 |
| `src/main.wang` | 入口，引用热更模块 |
| `src/plugin.wang` | 热更模块：`hot var` + 导出函数 |
| `tests/main.test.wang` | `@test` 用例；测试文件后缀固定为 `*.test.wang` |
| `scripts/before.wang` / `scripts/after.wang` | 生命周期钩子示例 |
| `.gitignore` | 忽略 `build/` / `dist/` |

生成后在工程目录直接可用：

```text
wang test            # 收集 *.test.wang 并发执行
wang test --native   # 用原生 AOT 二进制跑 *.test.wang；不支持的构造计入 unsupported
wang run             # 解释执行入口
```

## 4. `build-bin` 后端选择 `[implemented: core subset]`

`wang build-bin` 默认使用 Cranelift。`--backend native` 与默认行为相同，所有原生错误均导致非零退出，不会产生 VM 包。需要解释器包时选择 `--backend vm` 或其显式简写 `--vm`，两者不能同时写。`--runtime` 只在显式 VM 模式可用；`--target` 和 `--prune` 只面向原生构建。

从 `--backend auto` 迁移时需明确选择原生或解释器包。用 `wang.pack.json` 的 `target` 区分 `bin-aot` 与 `bin`。

## 5. 模块能力开关 `[modules]`（check 拒绝 + VM 装载回查 + native AOT 裁剪已落地）

`wang.toml` 可声明允许 / 拒绝的模块集合，用于按 profile 限制可用模块：

```toml
[modules]
allow = ["core", "http", "json"]
deny = ["gpu"]

[modules.profiles.server]
allow = ["core", "http", "db", "otel"]
```

解析语义（已落地，见 `manifest.rs::ModulePolicy`）：

- `deny` 优先于 `allow`：同一模块同时出现在两边时按禁用处理。
- 命名 profile 覆盖默认 `allow`；profile 的 `deny` 与默认 `deny` 取并集。
- 未出现在任何生效 allow 列表里的模块视为禁用。
- `check` / `build` / `test` / `build-bin` / `run` 均支持 `--profile <name>`；未知 profile 前置报错并列出可用 profile。
- 清单无 `[modules]` 段（空策略）时整体放行，不限制任何模块。

编译期拒绝（2026-12-08 实测）：被禁用模块的外部包 `import` 与 `mod.*` builtin 命名空间调用在 `check` 阶段报 `E_MODULE_DENIED`（错误码 + 模块名 + span + 允许列表 note），退出非 0，不静默回退解释器。

**内置包授权变更（已写待验）**：内置包免写依赖声明，不再免模块授权。受限工程应把实际使用的内置包和传递依赖加入生效 allow，并保留各自的宿主命名空间授权。例如 `import bigint as wide;` 检查 `bigint`，不是 `wide`；选中 profile 的 deny 仍压过 allow。文件路径导入不根据同名文件推断包权限。无策略工程无需改动。

内存构建按导入取嵌入源码；VM 在迁移旧状态前同时回查原始包名和宿主命名空间。`wang build --mode lib --profile NAME` 用所选 profile 检查并降低 WBC；`WANGWBC1` 容器以 section 9 `required_capabilities` 记录所需模块根与 `Ffi` / `NativePointer`，以 section 10 策略快照（`Lib2Image.policy`，构建期写出排序 allow 与排序裁剪 deny，显式空 profile 通过 `profiles.default` 保留）记录生效模块策略；VM/Embed 在安装前按宿主 `allowed_modules` / `allow_ffi` / `allow_native_pointer` 与归档内 profile 策略校验（拒绝保留旧代）；容器在 section 11 记录所选 profile 名并用于 profile 名诊断，在 section 12 记录静态路径清单供宿主安装前预检（Embed `allowed_paths` 与 `wang-host::HostPolicy`）；`wang-host` 路径式 C ABI 新增 `wang_host_run_with_modules` / `wang_host_run_watch_with_modules`，C 会话 ABI 新增 `wang_host_session_create_with_modules`（默认 `create` 保持不限制）；`wang_host_run_with_policy` 与 `wang_host_session_create_with_policy` 接受宿主 manifest `HostPolicy`（模块策略、profile 名与 `allowed_paths`），在安装前及后续 apply 校验 `required_capabilities` 与静态路径清单（拒绝返回 3，无效名单返回 1），未传名单的 `wang_host_run[_watch]` 保持默认不限制（见 `openspec/specs/module-gating/spec.md` M7）；该行为不等于归档签名校验；归档策略拒绝时的 profile 名诊断来自 section 11 所选 profile 名。

运行时回查：源码 VM 装载完成后比对程序引用的模块集合 ⊆ 允许集合；越界返回结构化 `E_MODULE_DENIED` 诊断并终止，不打印警告继续跑。`wang run` 从构建结果注入允许集合；`Vm::load_hybrid_module` / `reload_hybrid_module` / watch 与 `wang-embed` 安装前按 WBC `required_capabilities` 及归档 section 10 profile 策略接入预安装准入，`wang-host` 路径式 C ABI 的 `with_modules` 入口与 C 会话 ABI 的 `wang_host_session_create_with_modules` 接入预安装准入，默认入口未传名单时保持不限制。

native AOT 裁剪（2026-12-10 实测）：`build-bin --backend native` 把清单 `[modules].deny`（含选中 profile 的 `deny` 并集）连同 CLI `--prune=<name>,...` 一起作为裁剪集合注入 `Build.pruned_modules`。AOT 后端按模块可达性处理：被裁模块的用户函数体、模块全局 / 静态数据不发射；可达扫描一旦碰到被裁模块的函数，或代码生成碰到被裁 builtin 命名空间调用，**编译期直接报错**（不生成调用、不拖到链接期崩）。`--profile` 透传不变。VM bundle（`--backend vm` / `build-lib`）不做代码剔除，仍走 check 拒绝 + VM 装载回查。

> 已写待验：native 构建按实际生成的调用声明运行时导入，并在 `wang.pack.json` 记录[保留路径与对象、映像证据](native-retention.md)。能证明调用被拒、对象未声明某个符号和最终制品没有对应代码或数据，是三件不同的事。

诊断机器可读：`check` / `run` 支持 `--error-format json`，每条诊断一行 JSON（`code` / `severity` / `message` / `file` / `line` / `column` / `end_line` / `end_column` / `notes`）；默认文本格式不变，同一输入两次 JSON 逐字节一致。

> 边界：反射按字符串取模块、完整能力注册表及插件宿主权限仍要分别核验。按需导入不是运行时安全边界，见 [module-gating](../openspec/specs/module-gating/spec.md)。

## 6. 已知缺口

- 工作区有只读声明依赖计划，但尚不提供依赖驱动执行、并行构建或成员级环境变量覆盖。
- 钩子目前在 CLI 进程内用解释器串行执行；不支持钩子参数注入与钩子间共享状态。
- `build-bin` 原生后端仍是 core subset，语言面缺口见 [`./aot-cranelift.md`](./aot-cranelift.md)。
