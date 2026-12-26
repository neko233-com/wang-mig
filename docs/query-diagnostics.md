# 工具查询诊断

`wang check <path> --json`、`wang layout <path> --json`、`wang symbols <path> --json`、`wang ir <path> --json` 不运行项目代码。成功和项目失败都在 stdout 返回一份带版本号的 JSON。项目失败仍退出 1；成功的 `diagnostics` 数组为空。

诊断保留 `file`、`line`、`column`、`end_line`、`end_column`、`severity`、`code`、`message` 和 `notes`，并增加 `span`。`span.start` 与 `span.end` 是相对于文件原始内容的 UTF-8 字节偏移，零起点、左闭右开。没有源文件或没有区间时，`span` 为 `null`。已有行和列从 1 开始，列按 Unicode 标量计数，并不是 LSP 的 UTF-16 列；用字节区间提取源码，再按客户端协议转换。

诊断按显示文件路径及区间排序（缺失值排前）。同一位置按严重等级（错误先于警告）、诊断码、消息、注释及已有诊断编码稳定排序。显示路径仍取决于调用的工作区，不保证改变工作区后输出逐字节相同。

当前查询版本标识不变。调用端应容许诊断对象新增字段。旧的 `--error-format json` 仍向 stderr 输出旧版 JSON Lines 诊断，不新增 `span`，也不使用这里的查询排序。

## 工作区检查

`wang check --all --error-format json` 保留通常的 stdout 进度和汇总，stderr 仅包含既有九字段 JSONL 诊断；任一成员失败仍退出 1，并继续检查后续成员。检查期错误保留原行列和注释；没有源码位置时对应字段为 `null`。成员错误在 `notes` 末尾追加成员名和工作区相对路径；发现工作区失败时无成员注释，也没有额外失败尾行。普通文本及单工程 `--json` 不变。此命令不执行项目代码。

## 本地包依赖图

`wang package-graph [PATH] [--profile NAME] [--json]` 返回单份 `wang-package-graph/1`。它使用实际检查得到的入口、模块和直接导入边，不启动程序、钩子、Git 或构建，也不写锁和缓存。只检查受信的本地输入、已声明的本地路径依赖和内置包，不是文件系统沙箱。

`pN` 与 `mN` 是本次检查内的确定性编号，不是跨版本的稳定 ID。它们区分同名包。模块的文件名相对所属包，包目录相对应用根；应用根为 `.`，根外声明的本地包不公开其物理目录。内置模块不伪装成本地包。`lock_sha256` 是前端实际读并解析的锁字节摘要；缺锁为 `null`，不表示签名或 Git 内容得到验证。拒绝时退出 1，`graph` 为 `null`，只给安全诊断码、可用的相对源码区间和固定错误说明，不泄露绝对路径、远端或原始锁文本。

加 --declarations 时使用独立格式 wang-package-graph/declarations-1，每个原有包行额外含 declarations 数组。数组按清单键排序，字段为安全的 name（不可显示时为 null）、source（path、git、unspecified）和 selected。只有该包自己的受检导入边指向实际本地模块时才为 true；使用同名内置模块不等于使用清单声明。未选中的声明不被额外解析，缺目录或未锁定 Git 仍可作为声明项显示。不会公开依赖路径、Git 地址或引用。默认输出保持原样；--declarations 与 --portable 互斥。

## 本地工作区构建计划

在受信工作区根运行 `wang build . --all --out dist --plan --profile local`，可在构建前查询实际成员输出路由与已检查的模块权限。需要根目录的 `wang.project.toml`、至少两个发现的成员、一个普通相对输出目录名（1～64 个 ASCII 字母、数字、连字符或下划线，以字母或数字开头且不使用 Windows 设备保留名），以及 `native` 目标（`server`、`app` 或 `lib`）。也可不选命名 profile。此模式不执行构建或钩子，不调用 Git，不写输出、缓存或锁。允许正式前端可解析的受信本地路径依赖和内置模块。调用者应使用本地工作区和本地依赖，不使用远程挂载或目录重定向；这不是文件系统沙箱。

stdout 只有一份紧凑的 `wang-build-plan/1`。成功的 `plan` 包含按相对路径排序的成员行。同名成员不合并；`output_dir` 使用正式工作区构建的输出路由。`allowed_modules: null` 表示未设限制，`[]` 表示没有允许项；`denied_modules` 是本次检查的显式拒绝集合，不是实际裁剪结果。`plugin_host_requested` 仅说明选项是否请求原生插件宿主，库模式为 `null`，不等同于权限或已链接。`hooks` 只列阶段是否配置，不发布文件路径，也不验证钩子能否执行。

不支持的参数、路由失败或本地前端拒绝时退出 1，`plan` 为 `null`；只给安全阶段码、可用的相对成员路径及受限源码诊断码，不附原始诊断内容。通过不保证实际 AOT、链接、钩子或后续构建成功，不锁定后续输入。普通 `wang build` 的执行与输出保持不变。

## 单次源码运行

`wang run <源码或包目录> --error-format json` 将项目发现、配置、类型检查、全局初始化和运行错误写为 stderr 上的既有 JSONL 诊断记录，不再附加纯文本的 `build failed` 或 `runtime error`。程序 stdout 与显式退出码不变；没有新增诊断格式。此约定不重新编码程序自己的 stderr，不适用于 `--watch`。

## 单次归档运行

`wang run app.wanglib --error-format json` 保留常规 `WANGWBC1` 容器验证（魔数/ABI/target/摘要/镜像/程序/栈图/slab）、用户参数、stdout 与显式退出码。仅此非监视模式省略文本错误尾行；旧 `WANGLIB` 源码归档按打开错误拒绝。容器缺失、非 `WANGWBC1` 或校验失败时，CLI 把已有错误字符串写成一行 JSON 诊断，位置字段为 `null`，不猜测源码位置。WBC 全局初始化/入口执行失败同样以无源码位置的 JSON 诊断报告当前消息（不合成归档内文件名/行列/调用栈）。正常输出和显式退出状态（包括非零）不因此产生错误诊断。程序自己的 stderr 不经改写；若要混用，调用者须区分这两种来源。默认文本、`--watch` 和独立可执行文件的行为不变。

## 发布日志查询

`wang changelog [--version VERSION] [--all] [--json]` 读取编译时内嵌的仓库 `CHANGELOG.md`，不执行程序、不检查项目也不访问网络。

- 默认输出当前 workspace 版本的发布说明（纯文本，按 `###` 分类与 `-` 条目排版）；`--version 1.0.1` 或 `--version v1.0.1` 选择历史版本；`--all` 输出全部版本。
- `--json` 返回单份 `wang-changelog/1`：`current_version`、`source: "CHANGELOG.md"` 与 `releases` 数组（`version`、`date`、`current`、`sections[{title, items}]`）。默认包含全部版本；与 `--version` 同用时只含所选版本。
- 未知版本、当前版本缺少日志节或日志格式错误时退出 1 并输出错误说明，不返回部分 JSON。发布登记与完整审计记录见 `docs/change-records.md`；人类可读记录同时保存在 `CHANGELOG.md`。全部 Agent 查询入口与 JSON 格式索引见 [Agent CLI](agent-cli.md)。

## 单工程增量检查

编辑器需要连续检查而不启动程序时，保持一个进程并通过标准输入逐行发送 JSON：

~~~text
wang check path/to/project --json --session
~~~

~~~jsonl
{"format":"wang-check-session/1","op":"check"}
{"format":"wang-check-session/1","op":"check"}
{"format":"wang-check-session/1","op":"quit"}
~~~

每个 `check` 都在 stdout 写入并刷新一条普通 `wang-check/1` 紧凑 JSON。
按 `ok` 和 `diagnostics` 处理本次结果。失败后可以修复文件再检查；不会拿旧成功结果顶替。
`quit` 或完整帧之后的 EOF 不产生额外行。只要出现过项目检查失败，正常结束时退出 1，否则退出 0。

- 启动时选择一个本地包目录或 `.wang` 文件，可固定 `--profile` 和 `--ownership`，不能指定 `--all`。
  首次发现后不得更换规范包根或文件／目录方式。每次检查重新读取声明、源码和锁，
  解析依赖并按有效权限检查。目录遵守当前合法入口；显式文件不随清单切换。
- 只支持受信本地树、内置模块和声明的本地路径依赖。源码必须位于所属包根内。
  对实际导入的 Git、混合 Git/路径或缺少路径的依赖（含传递依赖），解析前报告
  `E_CHECK_SESSION_NONLOCAL`。不执行应用、初始化、钩子或插件；不启动 Git、不发布产物或写包缓存。
  这不是文件系统沙箱：本地路径、链接及挂载由调用者管理。
- 每帧为 UTF-8 JSON 对象，必须且仅有上例两个字段，以 LF 或 CRLF 结束，总长不超过 256 字节。
  每个会话最多接受 128 次检查。非法帧、版本不符或超限会写一条
  `{"format":"wang-check-session/1","ok":false,"code":"…"}` 后立即退出 2，
  分别使用 `E_CHECK_SESSION_FRAME`、`E_CHECK_SESSION_VERSION` 和 `E_CHECK_SESSION_LIMIT`。
  流本身出错也退出 2，此时不能保证再写一帧。不要等待空闲会话主动退出；关闭 stdin 或发送 quit。
- 会话只强持有一份成功检查的工程，复用规则见[源码监听](incremental-syntax.md)。
  显式设置 `WANG_WATCH_STATS=1` 才在 stderr 输出逐次语法和语义命中／检查次数，不含路径或源码。
  通常的 `wang check --json` 不开启此协议。

## 工作区增量检查

在明确指定的受信本地工作区根目录运行 `wang check . --all --json --session`。请求仍用 `wang-check-session/1`，每帧最多 256 字节、每会话最多 128 次检查。每个 `check` 返回一条 `wang-workspace-check/1`。成员按规范工作区相对路径排序，和工具清单及构建计划一样用 `.`、`nested/tool` 一类路径区分同名成员。成员行给出当次 `ok` 和 `result`；失败成员的 `result` 为 `null`，不会拿上一次成功顶替。顶层 `ok` 表示本次全部成员是否通过；会话退出码保留此前任何一次检查失败。

首次固定根及成员集合后，每次检查重新发现并验证同一组成员；集合变化要重启会话，不自动换绑。支持最多 16 个成员、4,096 个扫描目录和相对根 64 层目录；不会向父目录寻找工作区。仅接纳工作区内普通本地路径及内置包；不跟进重定向的输入或解析 Git 依赖。调用者须管理本地可信树，不应在读取时切换链接或挂载点；不是文件系统沙箱或跨成员原子快照。不会执行应用或钩子、生成代码、发布产物或写锁和缓存。

成员诊断给出安全诊断码、严重性、固定简述，以及可用的工作区相对文件名、零起点 UTF-8 字节区间和一基 Unicode 标量行列；不输出可能含本机路径的原始说明或注释。原有单工程会话和非会话模式不变。仍只有显式设置 `WANG_WATCH_STATS=1` 才输出不含路径的每帧汇总，例如语法命中和语义重查次数。

## 本地 Win64 重建会话

`wang build-bin <受信本地包目录> --no-plugins --out <新目录名> --session` 为同一个明确指定的包做有限次真实 Windows x64 MSVC 自链接。仅支持默认原生控制台剖面（可固定 `--profile`）；拒绝已有输出目录、构建钩子、插件、VM、外部编译器、目标/裁切/快速编译和持久对象缓存选项。输出名是包根内一个普通直接子目录，首次成功检查后由本会话独占创建。它不是工作区扫描，不会把输出目录或子工程当成构建成员；只访问已证明在本地包根内的源码、锁和声明依赖。

请求沿用检查会话的有限逐行 JSON 形状，每帧最多 256 字节；版本为 `wang-build-session/1`，操作为 `build` 或 `quit`，最多八次构建请求。每次先校验当前源码、导入、锁和权限。回复 `wang-native-build/1` 包含实际检查图是否复用、PE 与 `wang.pack.json` 的相对路径及 SHA-256。输入未变时可复用检查图，但仍走正式代码生成和自链接；不会启动产物。出现过构建拒绝时，正常结束退出 1；选项、协议和流 I/O 拒绝退出 2。

普通类型错误发生在创建临时目录或链接之前，保留上一份产物原字节。通过检查后在独占临时目录生成产物，仅发布 PE 和清单；两次重命名不是事务，系统发布或清理故障可能留下已更新的文件，随后会话停止发布，不能被当成可自动重试。不要在会话中外部改写、重定向或挂载选定路径；这不是文件系统沙箱。普通 `build-bin` 和检查会话不变。
