# 专项验证与交付手册

[返回贡献协议](../AGENTS.md)。以下命令均以仓库根目录为工作目录。具体实现状态以[基础契约](foundation.md)和当前源码为准；旧次数不是本次证据。

## 改动纪律

- **发布前标准库硬门禁（2026-12-26）**：所有内置标准库（34 项）必须从 `partial` 收口为 `implemented`，且每项具备适用后端的正反例证据；跨平台目标必须按 [平台能力矩阵](platform-capabilities.md) 显式屏蔽或宿主桥接模块（如 Web 的 `fs` 桥接），不得静默回退或伪装可用。未满足时禁止推送发布标签/发布资产。
- 任何语法 / 语义改动必须同步五处：`openspec/specs/` 规格、`docs/` 文档、测试用例、用户可读 `CHANGELOG.md` 与 `docs/change-records.md` 台账。只改源码不改记录，不予合入；行为/兼容性/迁移/拒绝边界与审计证据必须能在台账中追溯。原生查询可用 `wang changelog --json` 核对当前版本日志。
- **语言风格基线**：类型名用 Go 风格全称（`int` / `int64` / `byte` / `float64`），不再新增短名兼容；class 和 struct 字段以 `;` 结束；`if` / `while` 条件写括号；代码格式化命令是 `wang format`，禁止写 `fmt` 或新增 `fmt` 子命令。
- **解释器语义是基准**：`crates/wang-core/src/interp.rs` 的行为定义语言语义；Cranelift 原生产物必须与解释器对齐。
- **AOT 验收标准**：同一 `.wang` 在解释器与 AOT 产物下 stdout 逐字节一致——退出码、`io` 输出、全局状态（含 hot var 重载后的值）逐项比对；任一不一致即验收失败。含时间戳的日志输出（如 `examples/Logging.wang`）按去掉 ISO 时间戳后的文本比对。并发示例（如 `examples/Coroutine.wang`）允许线程交错顺序不同，按“每个 worker 的事件序列 + 全部事件集合”比对。
- 原生支持范围按 [能力矩阵](foundation.md)、[AOT 说明](aot.md) 与当前候选实测判定。不要用旧样例数和旧工具链体积当承诺。
- **PE 链接器铁律**：镜像基址固定 `0x400000` 且 `RELOCS_STRIPPED`；`__ImageBase` 必须解析为 RVA 0（不是 runtime.c 里那个 C 变量），否则 MSVC 的 RVA 相对寻址会算错基址；导入目录里 DLL 名必须整体排在描述符数组之前（加载器按 20 字节步长遍历，交错会漏解析第二个 DLL）。
- 新增底层原语前先在 `docs/stdlib.md` 登记 Wang 层无法表达的原因、签名、权限、行为与裁剪方式。可用 Wang 实现的能力走内置包，不新增宿主库命名空间绕开该规则。
- 报错文案是接口的一部分：改错误提示前检查是否被测试或文档引用。

## 编辑器插件长期维护（2026-12-12）

- **Rider 优先**，IntelliJ IDEA 共用 JetBrains 插件；同时维护 VS Code 和独立的 [OpenIDEA](https://openidea.sh/en)（不是 Open VSX，不加载 IntelliJ ZIP）。入口见 `editors/README.md`、`openspec/specs/tooling-lsp/spec.md`、`docs/editor-plugins.md`。
- 改动 Wang 版本、词法、类型、语法、格式化器或 CLI 时，同步检查三套插件。唯一格式基准是 `wang format` / `wang_core::formatter`，不得分叉风格。工作区版本驱动打包；按文档运行插件测试与构建，优先复核最新稳定 Rider。
- 区分构建通过、宿主实测、市场上架和用户端更新。自动构建不代表已发布；长期授权允许门禁通过后自动 commit/push、打标签与发布，凭据不入库；无商店凭据时市场上架不作为门禁。GitHub Linguist 收录单独评估，使用真实公开项目证据。
- **OpenIDEA 插件**：独立仓库 `neko233-com/wang-openidea` 先推送，再更新主仓 `editors/openidea` 子模块。市场收录走社区注册表 `l0ng-ai/openidea-plugins` 的已签名 `.oiplugin` PR，步骤与账号/私钥阻塞见 [OpenIDEA 市场发布](openidea-marketplace.md)；私钥、token 不入库。插件 Wasm 直接由 Wang 编写是 `[blocked]` 目标（缺 `wasm32-wasip2`/WIT 组件后端），不得用 Rust 胶水冒充。
- 四个 Git 子模块固定在 `editors/{jetbrains,vscode,openidea,typescript}`。先推子仓库，再更新主仓 gitlink；与禁止子模块的 `libraries/` 无关。跳转、引用、重命名和 TypeScript 网页 API 共用 `crates/wang-core/src/editor.rs`。单文档不是跨项目 LSP；扩展重构必须验证同名遮蔽、插值、Unicode 偏移、冲突和撤销。

## 官方库与独立仓库

- 官方能力分两条通道：**Wang 编写的内置标准库**与**Wang 编写的独立官方二方库**。MySQL、Redis、Kafka 等服务适配属于后者。
- `datetime`、`cron` 等每个项目都需要的官方能力是**内置包**：源码在 `crates/wang-core/stdlib/`，注册在 `crates/wang-core/src/builtin_packages.rs`，经 `include_str!` 编译进二进制。`import <name>;` 不写 `wang.toml` 依赖，解释器 / native AOT / Wasm / `.wanglib` 必须同行为。
- 新增内置包必须同步：`builtin_packages.rs`、`libraries/libraries.json 中登记的大小写精确测试路径`、`docs/stdlib.md`、`docs/<name>.md`、`examples/Tests.test.wang` 至少一个用例，并跑解释器 + AOT 冒烟（wasm 冒烟自 2026-12-07 起为可选项，见下）。
- `libraries/` 下每个**外部库**是独立 Git 仓库，不是 submodule，也不是主仓库源码；`libraries/wang-datetime` 与 `libraries/wang-cron` 是冻结历史镜像，不再开发。
- 主仓库只跟踪 `libraries/README.md`、`libraries/libraries.json` 与 `scripts/sync-libraries.*`；`.gitignore` 用 `/libraries/*` 排除库内容。
- 每个外部库必须有自己的 `wang.toml`（`entry = "src/lib.wang"`）、`tests/`、README 与 `vMAJOR.MINOR.PATCH` tag。
- 外部库通过 `wang.toml` 的 `git + tag` 或 `path` 依赖被消费；禁止在生产代码里用兄弟目录相对路径 import。
- 新增外部库必须同步三处：`libraries/libraries.json`、`libraries/README.md`、`docs/libraries.md`。
- 纯 Wang 库的完成定义包含解释器与 AOT smoke；依赖解释器专用 builtin 的库必须标 `partial`，不得写成已支持。
- 修改 Cranelift 原生运行时 后，必须重建 CLI 并重跑受影响库的 AOT smoke。
- 禁止把外部库内容直接 commit 进主仓库；内置包源码必须留在 `crates/wang-core/stdlib/`。子库自己的 commit / push / tag 按长期授权在验证通过后自动执行。

## 文件所有权与并行开发

- 并行车道划分见 `../PLAN.md`（W1–W6 工作域）；每车道独占自己负责的文件，车道之间不得互相改动对方文件。
- 以下为 **公共契约** 文件，任何车道改动都必须评估对其他车道的影响，并在提交说明中列出受影响车道：
  - `crates/wang-core/src/ast.rs`
  - `crates/wang-core/src/parser.rs`
  - `crates/wang-core/src/checker.rs`
  - `crates/wang-core/src/builtins.rs`
  - `crates/wang-core/src/manifest.rs`
- 禁止事项：
  - 不得跨车道修改对方独占文件；确需改动先协调归属车道。
  - 不得在公共契约上做不兼容改名 / 删字段而不更新全部引用。
  - Wang 测试用例文件必须命名为 `*.test.wang`，禁止再用 `tests.wang` / `test_*.wang` 之类的约定；测试发现由文件名后缀驱动。

## 质量门禁

**当前 Foshan Windows 功能优先**：开发只运行受影响的局部测试组；待 Windows 功能和计划内重构全部落地，再对同一精确提交执行[整仓门禁](local-ci.md)。Windows 签收之前不启动跨平台门禁。局部失败、非预期跳过或 unsupported 均需查清，不用阶段结果冒充生产稳定。

Windows x64 使用 VS 开发者 pwsh 7.5+、MSVC Rust、Windows SDK、Python、OpenSpec 及缓存的 Cargo 依赖。下方仅用于 Windows 功能和重构全部落地后的整仓验收，不需要 GitHub：

```powershell
pwsh -NoProfile -File ./scripts/verify-main.ps1 -Jobs 8 -Stable
```

默认重建运行时与 CLI，检查工作区、Rust 测试（含所有目标和文档测试）、规格、Wang 格式以及严格 VM/native。稳定候选用 `wang test . --list --json` 核对一轮 VM 与一轮 native 的相对路径及函数名，写入 `build/stability/cases-<id>/`；同时查生成用例、README、样例和真实 Windows 宿主。Windows 功能完成或专项风险需要时显式传 `-Stable -Deep`，追加 VM 串行复核、重复一致性和[输入鲁棒性](input-robustness.md)，任务竞争从一轮增至五轮。VM 和 native 通过数必须一致；Windows 跳过清单只含一个显式跳过示例和三个 Linux 专项。按影响加跑本页专项门禁。脚本不改 Git 状态；运行时对象由构建脚本重建，提交前须核对差异。通过不代表跨平台、外部库、引擎或发布验收。

手动检查时，除上面各项外不要遗漏基础检查：

```powershell
cargo check --workspace
cargo test
```

- `cargo check --workspace` 必须通过。
- `cargo test` 必须通过。
- **官方库门禁**：改动 `crates/wang-core/stdlib/`、`builtin_packages.rs` 后跑 `wang task test-builtin`；改动 `libraries/` 或 AOT runtime 后跑 `wang task test-libraries`、`wang task native-libraries` 与 `wang task aot-libraries`。按完整目录清单报告缺失仓库；仅指定子集通过不得视为全量通过。单库命令见 `docs/libraries.md`。`wang-mysql` 的 wire client 未实现前不得声称 AOT 网络可用。
- **Wang 一致性测试已可用**：`wang test` 支持单文件与目录入参；目录会递归发现 `*.test.wang`（跳过 `target/`、`build*/`、`dist/`、`node_modules/`、`.git/`、`.worktrees/`）。改动语言语义后应跑：

  ```powershell
  .\target\debug\wang.exe test examples -j 8
  .\target\debug\wang.exe test . -j 8
  ```

  单文件模式仍兼容（`wang test examples\Tests.test.wang -j 8`）。目录模式下测试名为 `<相对路径>::<函数名>`，末尾仍是一行 `result: N passed, M skipped, K failed, T total`。

- **原生 AOT 测试（`wang test --native`）**：用 Cranelift 原生二进制跑同一批 `*.test.wang`，不支持的构造显式报 `native: <file> unsupported: <原因>` 并计入 unsupported，不静默回退解释器。详细语义见 `docs/aot-cranelift.md`。

- **任务运行器已可用**：`wang task` 基础版落地，读根目录 `wang.tasks.toml`；可用 `wang task check`、`wang task build`、`wang task test` 代替手敲对应命令（`wang task test` 内含 Rust 测试 + Wang 一致性套件）。
- **多项目工作区已可用**：根目录 `wang.project.toml` 的 `[workspace] members = ["apps/*", "libs/foo"]`（支持单段 `*` 通配、相对路径）会递归发现嵌套 Wang 项目（每个含 `wang.toml`）；`wang check --all` / `wang build --all` / `wang test --all` 逐个成员执行，打印 `member <name> (<rel>) ... ok|failed` 与 `workspace: N member(s), X ok, Y failed`，任一失败退出码非 0。没有 `wang.project.toml` 时行为与单包完全一致。规格 `openspec/specs/task-runner/spec.md`，文档 `docs/project.md`。`run` / `pprof` / `analysis` / `build-bin` / `build-lib` 暂不支持 `--all`，不得写成已支持。
- **构建生命周期钩子已可用**：`wang.toml` 的 `[build] before/after/on_fail` 指向 `.wang` 文件，由解释器执行（不塞外部 shell 命令）；before 失败即中止并透传退出码，on_fail 失败不覆盖原始错误。挂载点：build（含 native）/ test / build-bin / build-lib，`check` 不挂钩子。
- **`wang new --template plugin`** 生成可运行插件工程（含 `wang.project.toml`、`wang.toml`、`src/`、`scripts/`、`tests/*.test.wang`），生成后 `wang run` 与 `wang test` 直接可用。
- **插件热更：字段级状态迁移已实现（2026-12-07 实测）**：`hot var` 标量与 class 实例按字段名递归迁移，v2 新增字段取类型零值或 `@default(...)`，删除字段打印 `[wang] hot-swap: dropped field <name>`，字段类型不兼容 MUST 拒绝装载并保持旧模块继续服务（回滚，不回退默认值）；替换期间进程不重启。class 新增嵌套字段按声明递归构造，紧凑 struct 不在热更槽位内。仍为 `[planned]` 的边界：`@hot_migrate` 版本钩子、按单 module 增量替换、AOT 侧插件状态。规格 `openspec/specs/hot-reload-modules/spec.md`，文档 `docs/hot-reload.md`。

- **快检入口（2026-12-26）**：开发循环用 `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Paths a.rs,b.c`（或 `-Base <rev>`）聚合受影响 Rust/Wang 快检；`-Batch` 一次性扫描本机全量问题，重型跨平台门禁仍只在阶段/发布边界执行。
- **批量扫描 + 增量快验证（2026-12-26）**：先聚合扫描并整批修复本阶段全部问题，再跑定向增量回归；开发中只做受影响范围快检，重型全量/跨平台/Kiri 门禁只在功能组边界与发布候选执行一次；后台任务不轮询，聚合命令减少 terminal 往返。
- **分阶段 push 与发布版本（2026-12-26）**：每个通过门禁的功能阶段即可 push；发布需有明确的一组功能落地。只允许补丁小版本发布（`1.0.1` 等）；中版本与大版本必须用户确认。
- **版本与兼容策略（1.0.0 起）**：不做历史兼容层。字段分隔符只认 `;`；类型名只认 Go 风格全称（`int` / `int64` / `float64` / `byte` / `string` / `bool`），`i32` / `i64` / `f64` 等短名一律报错；未来破坏性改动走主版本号跃迁，禁止偷偷加回兼容分支或双读逻辑。

- **`std.fs` / `std.os` 内置包**：`crates/wang-core/stdlib/Fs.wang` / `os.wang`，底层原语在 `builtins.rs` 的 `sys.*`，注册在 `builtin_packages.rs`。所有路径先规范化再做沙箱 containment（剥 `\\?\`、防 `..` 逃逸、`lstat` 二次校验），capability token 分读/写/删除/遍历四权；越界返回 `SandboxViolation`，未授权返回 `PermissionDenied`。原子写必须同目录 temp + rename。独占锁 Windows 共享模式 / POSIX `flock` 跨进程实现；宿主 VFS 通过 `Host::sys_fs_bridge` 注入；`os.locale` 采用宿主/环境注入契约。Web/引擎按 [平台能力矩阵](platform-capabilities.md) 显式桥接或屏蔽。能力矩阵见 `docs/fs.md`。

- **`wang.project.toml [modules]`**：`allow` / `deny`（deny 优先）/ `profiles.<name>`，`--profile` 透传到 check/build/test/run/build-bin。被禁用模块的 `import`、builtin 调用、反射入口在 `check` 阶段以 `E_MODULE_DENIED`（带 code + span）拒绝，`--error-format json` 可机器读取；VM 装载再回查一次（`Vm::set_allowed_modules`）。AOT 侧代码剔除：`Build::prune_modules(&HashSet<String>)` 已接入 `build-bin --backend native`（含 `--prune=a,b` CLI 列表与 manifest `[modules].deny`，二者 union）；被裁模块的可达函数/初始化/全局数据不进产物，引用被裁符号在编译期硬失败。`[partial]`：运行时导入按调用绑定与[保留证据](native-retention.md)已写待验，不等同于最终链接器已剔除未用运行时节；按 module 增量 AST 替换仍为 `[planned]`。

- **嵌入 ABI（Unity/宿主）**：`crates/wang-embed` 导出 `wang_embed_*`（当前 ABI **2**：init/shutdown/eval/load_bytecode/call/register_host_fn/hot_reload/set_error_cb/abi_version 以及值句柄、便携记录等增量导出）。`load_bytecode`/`hot_reload` 只接受 `WANGWBC1` 镜像并做整代替换回滚，旧 `WANGLIB` 魔数在安装前拒绝。无全局可变状态、可多实例、`shutdown+init` 即 domain reload；`single_thread=true` 下线程池与阻塞 API 降级为协作调度并返回明确错误码。`[implemented]`：`WANGWBC1` section 9 `required_capabilities`、section 10 构建 profile 策略快照（`Lib2Image.policy`）与 section 11 所选 profile 名（`Lib2Image.selected_profile`）及 `wang-embed::WangEngine::install_archive` 安装前 `allow_ffi` / `allow_native_pointer` / 非空 `allowed_modules` / 归档内 profile 策略准入（拒绝返回 `Compile` 并保留旧镜像）；WBC `extern fn` 声明以 `NATIVE` 方法进入镜像，`install_archive` 绑定 `EmbedHost` 回调、`register_host_fn` 刷新绑定，未绑定调用返回运行时错误；`wang_host_run_with_modules` / `wang_host_run_watch_with_modules` 与 C 会话 ABI `wang_host_session_create_with_modules`（默认 `wang_host_session_create` 保持不限制）在安装前按模块 allow-list 校验 `required_capabilities`（拒绝返回 3，无效名单返回 1），未传名单的 `wang_host_run[_watch]` 保持不限制。`[implemented]`：section 12 `static_paths` 与 `allowed_paths` 安装前预检；`[planned]`：真 Unity WebGL 构建、性能基准。ABI 表见 `docs/embedding.md`。

- **可观测性**：`wang pprof <file> --json` 输出 `wang-pprof/1`；profiler sink 需跨 worker 聚合（单 Vm 隔离会丢 worker 帧）。AOT 产物目前无插桩（`[blocked]`），接入点设计见 `docs/observability.md`。
- **Rust fmt / clippy 当前非门禁**：`cargo fmt --all --check` 当前失败，源码尚未 rustfmt 化；不得在文档或 CI 中声称 `cargo fmt` 通过。Wang 源码格式化命令统一为 `wang format`，已实现且 `wang format . --check` 通过；禁止新增 `fmt` 子命令或 `[tasks.fmt]`。后续计划：先补 Rust 格式化并单独提交一次纯格式改动，再将 `cargo fmt --all --check` 与 `cargo clippy --workspace -- -D warnings` 收紧为门禁。
- `build`、`build-bin` 与 `build-bin --backend native` 均须严格原生编译。构建失败不能生成 VM 包；只有显式选择 VM 才能打包解释器。

- **正式 AOT 门禁**：`wang build <file>` 与 `wang build-bin <file> --backend native` 使用同一严格原生路径。运行 `pwsh -NoProfile -File scripts/verify-aot.ps1 -Wang ./target/debug/wang.exe`，同时比对输出、日志和协程事件。宿主集成单独验证，不以普通可执行文件代替。Windows 诊断和展示路径须规范化，保留 UNC。

- **Wasm 门禁（自 2026-12-07 起降级为可选）**：wasm 目标不再作为提交门禁，本轮起默认不跑；只有显式改 `crates/wang-wasm` 或 wasm 资产时才需要重建 `wang-wasm` 并把 `target\wasm32-unknown-unknown\release\wang_wasm.wasm` 复制到 `crates\wang-core\assets\wang_wasm.wasm` 再重建 CLI。文档与站点必须把 wasm 标为 `[experimental]`，不得作为主推能力。

  ```powershell
  .\target\debug\wang.exe build examples\Tour.wang --target wasm -o dist\wasm-tour
  node tests\wasm_smoke.mjs dist\wasm-tour
  ```

- **站点门禁**：改 `site/` 后必须本地起 HTTP 服务检查首页、`/docs/`、`/playground/` 无 404，并跑 `node tests\site_smoke.mjs`。部署只允许 `cf` CLI 的 assets-only Worker（`.\scripts\deploy-site.ps1` / `cf deploy wang`），禁止 wrangler；cf 1.0 已移除 legacy Pages 的 `pages deploy`。发布后 `.\scripts\sync-releases.ps1` 刷新 `site/releases.json`，保证 GitHub API 限流时下载区仍可用。

- **交叉编译门禁**：发布前 Linux 必须是静态自包含产物（Rust 发布构建使用 `x86_64-unknown-linux-musl` 与 `aarch64-unknown-linux-musl` 只是实现方式，不是用户可选变体）；Windows 为 `x86_64-pc-windows-msvc` 与 `aarch64-pc-windows-msvc`；macOS 同时出 `aarch64-apple-darwin` 与 `x86_64-apple-darwin`。静态验证用 `file`，必须显示 `statically linked` 或 `static-pie linked`；禁止发布依赖 glibc 的 Linux 二进制。Windows ARM64 资产从 v0.1.1 起纳入矩阵，v0.1.0 仅有五个平台。用户侧 `--target linux` / `linux-arm64` 默认即静态自包含，不暴露 musl 变体；glibc 目标仅在实际引用 `dlopen` 解析符号或插件宿主时动态链接 libc（防止双 glibc 崩溃），纯 CLI 仍静态。
- **async 冒烟**：改动语言语义后，`run examples\Async.wang` 必须输出 `player = Neko, score = 427` 与 `async/await ok`：

  ```powershell
  .\target\debug\wang.exe run examples\Async.wang
  ```

- **`.wanglib` 冒烟**：`build-lib` / `build --mode lib` 产出 WBC 库归档（`WANGWBC1`，不导出 `main`）；可执行 WBC 包使用 `build-bin --backend vm`（测试夹具通过 `support::wbc_archive_to` 构造含 `main` 的可执行归档）。`examples/hotpatch` 库归档的格式与 sidecar 由 `crates/wang-cli/tests/cli_tools.rs::build_lib_mode_writes_archive_and_manifest` 验证，可执行 WBC 输出 `server room-42 generation=1`：

  ```powershell
  .\target\debug\wang.exe build-lib examples\hotpatch -o build\hotpatch.wanglib
  .\target\debug\wang.exe build-bin examples\Hello.wang --backend vm --no-plugins -o build\pack-vm
  .\build\pack-vm\Hello.exe
  ```

- **`.wanglib` target 门禁**：`--target android` / `--target ios` 必须把目标写入 `WANGWBC1` 头部 target 字段并通过严格完整 WBC 降低（`ExecutionContract::require_strict_wbc`）；未知 target 必须报错且无输出。移动端宿主桥接（JNI / Objective-C）的本地 Simulator/Emulator/APK/JNI 证据可作为验收；物理真机/Play 签名不作为门禁，文档不得把本地证据写成商店已上架。`--format` 已移除，作为未知参数拒绝。

- **docker 冒烟**：`wang docker init` 只写 `Dockerfile` / `.dockerignore`，不得覆盖已有 Dockerfile；`wang docker build` / `run` 仅调外部 `docker`。测试生成物不得提交。

- **日常跨平台冒烟（Kiri）**：只验 Linux x86_64（`linux/amd64`）和 macOS ARM64（`aarch64-apple-darwin`），不缩减发布矩阵。Windows 上先完成 [Kiri 的 WSL 2 初始化](https://docs.runkiri.com/windows/)，如需重启由用户操作。指定 `--context kiri`，不切换全局默认引擎。仅有 MSI、Docker 客户端或 `wang docker init` 成功不算容器通过。
  - **内网 Mac**：使用本机 SSH 别名 `wang-mac`。在 Mac 的 `~/Desktop/C测试代码/` 下为每次任务新建唯一子目录，macOS ARM64 直接在宿主验证，Linux x86_64 用 Kiri 的 `linux/amd64` 容器验证。结束时（含失败）核对绝对路径和归属，只清理本次创建的临时目录、容器和镜像，保留既有文件、共享缓存和卷；禁止全局 prune。
  - **Linux x86_64**：在仓库根目录用已配置 musl 交叉工具链的 pwsh 构建当前源码。以下命令须全部退出 0，Docker 要有 Server 信息，`uname` 应为 `Linux x86_64`，示例应输出 `hello wang, total = 10`。任何一步失败即停止，不得用旧产物或已发布版本代替。

  ```powershell
  docker --context kiri version
  docker --context kiri run --rm --platform linux/amd64 alpine:3.20 uname -sm
  cargo build --locked -p wang-cli --target x86_64-unknown-linux-musl --target-dir target/kiri-check
  $bin = (Resolve-Path ./target/kiri-check/x86_64-unknown-linux-musl/debug/wang).Path
  $src = (Resolve-Path ./examples/Hello.wang).Path
  docker --context kiri run --rm --platform linux/amd64 --mount "type=bind,src=$bin,dst=/wang,readonly" --mount "type=bind,src=$src,dst=/hello.wang,readonly" alpine:3.20 /wang run /hello.wang
  ```

  - **Linux 原生运行时**：上面的冒烟通过后执行 `pwsh -NoProfile -File scripts/verify-hosted-linux.ps1`。脚本在一次性 Kiri 容器里安装构建工具，检查静态 ELF、按域裁剪、参数、文件、子进程、线程唤醒、TCP/UDP、RPC 半帧关闭、指针、整数所有权、日志双流字节一致及错误诊断。加 `-Full` 再跑解释器与原生严格套件。必须分别报告通过用例数、失败和不支持文件数；存在 unsupported 不算全绿。
  - **研究原型说明**：以下六项历史“自举”特指 `selfhost/` 编译器实验，不改变上文日常术语定义，也不是业务自托管的验收条件。现有 Linux `-Full` 脚本也会调用原型门禁，执行时分项报告，不隐瞒失败，不据此要求改写正式编译器。
  - **自举回归**：仅在专门开展 `selfhost/` 研究的集中验收阶段，在 Windows x64 的 VS 开发者 pwsh 中用 `pwsh -NoProfile -File selfhost/gates/stage_fixedpoint.ps1 -WangBin ./target/debug/wang.exe` 检查子集求值、自解析和文件图；再用 `pwsh -NoProfile -File selfhost/gates/compile.ps1 -WangBin ./target/debug/wang.exe` 比对 IR、生成 C、最终 stdout 及负例。后者还须在独立输入目录完成三代重建、同平台 C 和二进制逐字节比对、第三代编译运行样例及源码变更传播。Linux 由 `pwsh -NoProfile -File scripts/verify-hosted-linux.ps1 -Full` 调用。见 [自举子集编译器](selfhost-compiler.md)。子集重建不代表完整 CLI 自举。
  - **自举包与计数**：第三代须实际构建子集解释器与自解析工具，运行 `binary`、`stopwatch`、`cli`、`cron`、`datetime` 的入口及向量测试，并验证修改隔离包副本会触发对应断言失败。按文件核对种子与第三代的生成 C、宿主和独立程序的通过数；同时验证数组越界与类型错误。Linux 仓库套件须先于自举副本创建运行。需要与当前本机四库范围比较时用 `pwsh -NoProfile -File scripts/verify-hosted-linux.ps1 -Full -Libraries 'wang-redis,wang-mysql,wang-cache,wang-guava'`。不重复累加内置包或第三代测试，不将四库结果视作全清单通过。
  - **离线工程自举**：用 `selfhost/project/wang.toml` 驱动三代重建，并对照单文件入口。工程门禁须验证传递依赖别名隔离、模块 profile、未引用依赖不加载和运行时裁剪。独立检出 `wang-cache` 与 `wang-guava` 后，Windows 给 `compile.ps1` 加 `-WithLibraries`；Linux 完整门禁的 `-Libraries` 同时列出两库即启用。不得用复制进主仓的替身代替实际库。
  - **自举一致性全目录**：专项核对子集编译器与一致性用例时，Windows 给 `compile.ps1` 加 `-Conformance`；Kiri 使用 `pwsh -NoProfile -File scripts/verify-hosted-linux.ps1 -Full -Conformance`。逐文件比对种子和第三代的 C、实际链接运行第三代结果，并核对 VM 数量。摘要算法改动须同步核对 `crates/wang-aot/src/runtime_types.c` 与 `selfhost/back/Codec.wang`，禁止为通过门禁过滤失败组。测试向量不重复计入仓库总数。
  - **自举网络**：整组门禁包括 Net 和 server 回环、超时、半帧、关闭以及纯帧程序裁剪。已独立检出 MySQL 与 Redis 时，Windows 增加 `-WithProtocolLibraries`，Linux 的 `-Libraries` 同时列出 `wang-mysql,wang-redis`。离线测试不能替代真实服务验证；后者只允许在无端口映射、网络隔离的一次性实例上进行。
  - **自举宿主与泛型**：原型专项验收时执行上述门禁。三代编译用 `--stdlib crates/wang-core/stdlib` 读取实际 fs、os 包；检查编译器自身未保留文件写入和创建子进程的代码。fs、io、os 用原始测试复核；子进程用例只在可信临时目录运行。保持 `tests/StringAlias.test.wang` VM 与原生对照，并将泛型函数和类的实例化样例与 VM 逐字节比较。不得把平台跳过算作执行通过。
  - **macOS ARM64**：Windows 上安装 Rust 目标并配置目标 C 编译器和归档器后，运行 `cargo check --locked -p wang-cli --target aarch64-apple-darwin`，只能记作交叉检查。macOS 原生验证需在 Darwin 环境执行；Kiri 容器验证（Linux/Windows x86_64，含 Wine）可直接记为对应平台真机通过，不再要求物理 Windows 主机。实机或 macOS 在 pwsh 下确认 `uname -sm` 为 `Darwin arm64`，再运行 `cargo build --locked -p wang-cli --target aarch64-apple-darwin` 和 `./target/aarch64-apple-darwin/debug/wang run examples/Hello.wang`，退出 0 且输出同上即原生通过。

- **打包必须原生跨平台且自包含**：Wang 不把 musl 当作语言能力或开发关注点。发布产物按平台原生构建，Linux 二进制必须静态链接、不依赖目标机 glibc 或其他系统库；当前 Rust musl target、`.cargo/config.toml` 的 `+crt-static` 与 `release.yml` 的 target 都只是实现这一打包约束的手段。验证看实际产物是否自包含（`file`/`readelf` 无动态解释器、无 glibc 依赖），不要求用户代码或 AOT 目标模型出现 musl。

- **Wasm 冒烟**：`build --target wasm` 后必须用 Node 实际执行 bundle，不能只看文件是否生成：

  ```powershell
  .\target\debug\wang.exe build examples\Hello.wang --target wasm -o dist-wasm
  node tests\wasm_smoke.mjs dist-wasm
  ```

  修改 `crates/wang-wasm` 后必须重建并更新内嵌运行时资产：`cargo build -p wang-wasm --target wasm32-unknown-unknown --release`，再把 `target\wasm32-unknown-unknown\release\wang_wasm.wasm` 复制到 `crates\wang-core\assets\wang_wasm.wasm`。
- **内存冒烟**：改动 `value.rs` / `builtins.rs` / `interp.rs` 后，`run examples/MemoryModel.wang` 必须输出：

  ```text
  reachable children=1
  plain len=2
  ```

  S0 后无 trial-deletion 收集器、无 4096 分配阈值、无 `gc.collect` 内置；旧三条环回收/可达保留/自动阈值测试已删除，不再要求对应门禁。引用计数即时回收无环值；环引用为设计内泄漏。口径见 `openspec/specs/gc-memory/spec.md`。

- **WebSocket 冒烟**：改动 `net.rs` / `ws.*` 后，必须验证解释器与 AOT 的客户端 + 服务端两侧：

  ```powershell
  cargo test -p wang-core net::tests::websocket
  # 终端 A
  .\target\debug\wang.exe run examples\WsEcho.wang
  # 终端 B
  .\target\debug\wang.exe run examples\WsClient.wang
  ```

  客户端须输出 `reply=echo:hello`，服务端须输出 `recv=hello`。`wss://` 若改 rustls 依赖，必须用公网 TLS 端点复测，不能只验证 `ws://`。

- **`.wanglib` 卸载冒烟**：`cargo test -p wang-core --test language reload_unloads_old_module_code` 与 `cargo test -p wang-core --lib interp::hybrid::tests` 必须通过；前者断言旧模块函数消失、新模块函数可用、`hot var` 值保留，后者断言 WBC 模块加载、导出调用、热更 rebind 与旧代拒绝。

- **构建入口**：`build-bin --backend native` 使用 Cranelift；`--backend vm` 打包内嵌完整 WBC 的解释器包；`build-lib` 生成 `WANGWBC1` `.wanglib`。`build --target native` 也直接使用 Cranelift。`build --mode lib` 等价 `build-lib`（server 容器 + sidecar native_target 可选）。`build-bin --mode lib` 必须显式拒绝并提示改用 `build-lib`。
- **打包模式冒烟**：主线验证 build-bin、build-lib 与以下 Cranelift server / app 样例：

  ```powershell
  .\target\debug\wang.exe build examples\Hello.wang --mode server -o build\pack-server
  .\target\debug\wang.exe build examples\Hello.wang --mode app -o build\pack-app
  .\build\pack-server\Hello.exe
  .\build\pack-app\Hello.exe | Out-Host # 管道明确重定向 GUI 产物的 stdout
  .\target\debug\wang.exe build-lib examples\hotpatch -o build\pack-lib.wanglib
  ```

  捕获 stdout 时 server 与 app 的输出必须一致（`hello wang, total = 10`）；`build-lib` 产出 WBC 库归档（不含 `main`）并生成 sidecar；可执行 VM 包使用 `build-bin --backend vm`。Windows 子系统专项使用 `cargo test -p wang-cli --test native_windows_subsystem -- --include-ignored` 验证实际 PE 与无控制台启动。

- **`build-bin` 冒烟**：改动 `bundle.rs` / `hybrid::build` 后显式测试 VM 包；默认原生产物使用独立目录。以下目录应为本次新建，任一步失败就停止，不读取上次产物。

  ```powershell
  .\target\debug\wang.exe build-bin examples\Hello.wang --backend vm -o build\bin-smoke
  .\build\bin-smoke\Hello.exe
  .\target\debug\wang.exe build-bin examples\Hello.wang -o build\bin-native
  .\build\bin-native\Hello.exe
  ```

  两路退出码均须为 0，输出均为 `hello wang, total = 10`。分别核对 `wang.pack.json`：显式 VM 的 `target` 为 `bin`，不带原生保留报告；默认原生为 `bin-aot`，带 [retention](native-retention.md)。VM 包不得依赖源码目录，复制到仓库外仍须可运行。不能用相同输出代替后端检查；原生错误必须明确失败。

- **`wang pprof` 冒烟**：改动解释器调用链后必须验证：

  ```powershell
  .\target\debug\wang.exe pprof examples\Tour.wang --top 8
  .\target\debug\wang.exe pprof examples\Tour.wang --json
  cargo test -p wang-core --test language profiler_records_function_calls
  ```

  JSON 必须含 `"format": "wang-pprof/1"` 与 `m0::main`；普通 `wang run` 不得出现 `profile:` 行。

- **`wang analysis` 冒烟**：改动解释器调用链或内存回收逻辑后必须验证：

  ```powershell
  .\target\debug\wang.exe analysis examples\Tour.wang --json --top 5
  .\target\debug\wang.exe analysis examples\Hello.wang --serve --addr 127.0.0.1:19998 --idle-timeout 5
  ```

  JSON 必须可解析且含 `"format": "wang-analysis/1"`、`stdout`、`profile`；`--serve` 端点对 `{"cmd":"heap"}` 返回 `{"event":"heap"}`，对 `{"cmd":"quit"}` 返回 `{"event":"bye"}`。

- **平台标准库冒烟**：改动 `builtins.rs` / `checker.rs` / `wang-aot/src/lib.rs` 后必须验证：

  ```powershell
  .\target\debug\wang.exe run examples\StdlibExt.wang
  ```

  必须输出 `stdlib ext ok`；`uuid` 不得引入 wasm-bindgen 导入。AOT 对 `uuid` / `crypto` / `compress` 必须可用：uuid/crypto 与解释器向量一致，compress 完成 gzip/zlib Base64 往返；`http.get` / `http.post`、`http.serve`、TCP/UDP、`ws://` 必须完成本机回环冒烟；`https://` / `wss://` 必须编译期显式拒绝；如果未来接入 TLS，先改 `openspec/specs/stdlib-platform/spec.md` 与 `docs/stdlib.md`。

- **README 语言约定**：`README.md` 必须全英文；中文版本只写 `README-cn.md`。两版都要写清目标领域、AOT + 热更插件边界、开放 Git 依赖、标准库可用面与已知限制。

- **UI/GPU 边界**：Wang 核心不得直接引入窗口/GPU 依赖。BlackEngine-Editor 走独立 `../wang-gui` Wang 库（不是 Rust 的 wangui）。布局、控件、事件、窗口和 GPU 后端都用 .wang，Ptr 直接调用系统 API。已验证 Windows x64，其他平台 [planned]。Editor 经 wang.toml 依赖，不跨仓相对 import。引擎、Hub、Editor、wang-gui 各管各的 OpenSpec；仅 BlackEngine 通过一级 gitlink 引用 Demo2D / Demo3D，不递归。详见同级 BlackEngine/docs/projects.md。
- 性能门禁：解释器跑 `examples/Tour.wang` 的耗时相对当前基线不得回退超过 20%。测量命令（PowerShell）：

  ```powershell
  Measure-Command { .\target\debug\wang.exe run examples\Tour.wang }
  ```

  基线以当前 debug 构建为准；CI 上用 release 测量并另立基线，不与 debug 数值混用。

## 提交规范

遵循 Conventional Commits，类型限定为：`feat` / `fix` / `docs` / `spec` / `test` / `chore`。

示例：

```
feat(builtins): add str.parse_f64
fix(checker): align method param arithmetic typing with interpreter
feat(aot): align native codegen output with interpreter
```

## 发布流程

- 打 tag `vX.Y.Z` 触发 `.github/workflows/release.yml`，产物覆盖 Windows / macOS / Linux 三平台。工作流只创建 **draft release**，不会立刻对外可见。
- 版本号来源：workspace version（`Cargo.toml` 的 `[workspace.package] version`）；tag 必须与该版本一致。
- 发布节奏必须慢：所有门禁、文档、站点、安装脚本三平台实跑全部完成前，禁止发布 draft。禁止“先发再补”。
- 发布前 checklist：
  1. `cargo check --workspace` 与 `cargo test --workspace` 通过
  2. `examples/Hello.wang`、`examples/Tour.wang`、`examples/Async.wang` 实机跑通
  3. AOT 与解释器 stdout 逐字节一致；Wasm Node 冒烟通过；`wang pprof` 与 server/app/lib 打包冒烟通过
  4. 文档中的特性状态与矩阵一致，无把 `partial` / `planned` 写成已可用
  5. 版本号、`CHANGELOG.md`、`docs/change-records.md` 与 tag 对齐；`wang changelog --json` 的 `current_version` 与 workspace 版本一致
  6. draft release 中六目标产物齐全（Windows 为 x64 / ARM64 两个 MSI；v0.1.0 为五平台 zip 历史产物），`SHA256SUMS` 可校验
  7. 三平台安装脚本各实跑一次，`-List` / `--use` 回滚切换成功；发布后用 `gh workflow run verify-release.yml -f tag=vX.Y.Z` 复验（Windows x64 / macOS arm64 / Linux x64，发布事件也会自动触发）
  8. `site/` 首页、docs、playground 与下载版本选择器在 `wang.neko233.com` 验证通过
  9. Linux 产物为静态 musl；三平台产物在 workflow 产物中可见
  10. 官方库清单与状态和 `libraries.json` / `docs/libraries.md` / 官网一致；宣布为 implemented 的库测试与 AOT smoke 全过
- 发布后如需回滚：切换旧版本目录或撤回 release 并重新打 tag；禁止覆盖已发布版本的产物文件。

## 官网与分发

- 官网源码在 `site/`，静态托管到 Cloudflare Workers 静态资产，域名 `wang.neko233.com`；配置在 `deploy/cloudflare.config.ts`。
- 部署工具只允许 `cf` CLI（Cloudflare 官方 CLI）；禁止 wrangler。cf 1.0 的 `cf pages deploy` 已废弃，使用 `.\scripts\deploy-site.ps1` 或 `cf deploy wang`。
- 下载源由站点前端自动测速选择 GitHub 直连 / `ghfast.top` / `gh-proxy.com`，并允许手动切换；版本列表来自 GitHub Releases，旧版本必须可选。
- 安装脚本 `scripts/install.ps1` 与 `scripts/install.sh` 必须保留已安装版本目录，支持 `-List` / `--list` 与 `-Use` / `--use` 回滚。
- Windows 资产固定为 `wang-<version>-<target>.msi`（x64 / ARM64），Unix 为 `.tar.gz`；安装脚本依赖该命名，不得随意改动。MSI 由 WiX v5 按 `deploy/wang.msi.wxs` 生成，安装到 `Program Files\Wang` 并追加系统 PATH；`install.ps1` 用 `msiexec /a` 管理性解包以保留版本目录与 `-Use` 回滚。

## 禁止清单

- 不得引入未在 spec 中声明的语法糖。
- 不得把仍为 `[planned]` 的 async 状态机/调度器、所有权/借用/arena、GPU/window 宿主写成已支持；物理设备与商店签名不是强制门禁，本机/Kiri/Simulator/Emulator 可复现证据即可；`async fn`/`await` 同步求值、`WANGWBC1` `.wanglib` 整代替换/`build-lib`、`build-bin --backend vm`（运行时内嵌 WBC 包，非 AOT）、引用计数（无收集器）、`wang pprof`、server/app/lib 打包模式已落地，但其边界（仅实验性八个以内的顺序 Task Join 挂起点、无通用 async 调度器、无按单 module 增量 AST 替换、无完整所有权模型、WBC lowering 覆盖缺口、WBC 归档携带 required capability 集合、section 10 构建 profile 策略快照、section 11 所选 profile 名（归档策略拒绝时给出 profile 名诊断）与 section 12 静态路径清单（宿主安装前可预检）、WBC extern 回调在安装时捕获宿主回调并由 `register_host_fn` 刷新且未绑定报错、`wang-host` 路径式 C ABI 的 `with_modules` / `wang_host_run_with_policy` 入口带模块 allow-list 且默认入口不限制、C 会话 ABI 的 `with_modules` / `wang_host_session_create_with_policy` 入口带模块与路径准入而默认 `create` 保持不限制、WBC 路径不执行字段级 schema 迁移、app 模式无窗口/GPU 宿主、pprof 仅解释器、旧 `WANGLIB\x01/\x02` 与 `--format` 已移除）须如实标注。
- 修改实验性 [Task Join 续体](resumable-task-join.md) 时，运行 `pwsh -NoProfile -File scripts/verify-windows-resumable-tasks.ps1 -Wang target/debug/wang.exe`；仅通过 Rust 测试不证明原生线程数未增加。
- 不得让 `extern` 声明或未知注解静默失败：未实现 / 未识别项必须显式报错。
- 不得在 stdlib 新增命名空间而不更新 `docs/stdlib.md`。
- 不得把 `libraries/` 改成 submodule，或把子库内容提交进主仓库。
- `wang-mysql` 保持 `partial`。SQL 构建与实服门禁分开：在隔离、仅回环的临时 MySQL 上运行独立库的 `tests/live.wang`，另用一次性账号运行 `tests/rotate.wang`；不得使用业务库、保留凭据或将本地验证写成历史 tag 已发布。完整 SHA-2 认证、TLS 与连接池仍未实现。
- 不得把 `wang-redis` 的 RESP2 子集写成完整 Redis 客户端；RESP3 / cluster / Sentinel / 连接池未实现前必须如实标注。
- 不得改动 `.rs` / `Cargo.toml` / `Cargo.lock` / 构建脚本（文档类任务期间）。
- 门禁通过后按长期授权自动执行 `git init` / `commit` / `push`、打标签与发布；凭据与认证材料不得写入仓库。
