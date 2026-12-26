# stdlib-fs — 沙箱化跨平台文件系统与 OS 桥接

## Purpose

> 范围：内置包 `fs` / `os` 的签名、沙箱语义、能力令牌、错误分类与平台边界。
> 实现：`crates/wang-core/src/builtins.rs`（`sys.*` 原语）、`crates/wang-core/src/builtin_packages.rs`（注册）、`crates/wang-core/stdlib/Fs.wang`、`crates/wang-core/stdlib/Os.wang`；测试 `stdlib/tests/Fs.test.wang`、`os.test.wang`。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-sandbox | 沙箱根与路径 containment | [implemented]（native 解释器） |
| R2-cap | 读 / 写 / 删 / 遍历能力令牌 | [implemented] |
| R3-fs | 文件、目录、流式、元数据、原子写、遍历 | [implemented] |
| R4-os | 环境、参数、cwd、时钟、locale、stdio、平台 | [implemented] |
| R5-error | 错误分类信封与可判定性 | [implemented] |
| R6-boundary | AOT / wasm / 宿主 VFS 边界 | [implemented] |

## Requirements

### Requirement: R1-sandbox — 沙箱根与路径校验 [implemented]

每个 VM 必须有沙箱根：默认进程 cwd；`WANG_SANDBOX` 环境变量非空时覆盖。所有路径在 syscall 前 MUST 经过规范化与 containment 校验。

- 规范化必须剥离 Windows `\\?\` 扩展前缀，词法折叠 `.` 与 `..`。
- 词法规范化后的路径 MUST 位于沙箱根之下；逃出根 MUST 返回 `SandboxViolation`，且不得执行任何磁盘写。
- 已存在路径 MUST 再做 realpath（canonicalize）二次校验；symlink 指向根外 MUST 返回 `SandboxViolation`。
- 不存在的写入目标校验已存在的祖先链；祖先被 symlink 引向根外 MUST 返回 `SandboxViolation`。
- 绝对路径（盘符、UNC、`/`）与相对路径一视同仁：落在根外即拒绝。
- 大小写：默认 Windows 测试目录不区分大小写，Linux 区分。macOS 卷允许两种模式；`exists` 判断的别名关系 MUST 与实际写入、读取一致。

#### Scenario: R1-sandbox 场景

- **WHEN** Windows 进程从 8.3 短路径启动且未另设沙箱
- **THEN** 解释器的 os.cwd() 和 fs.root() 使用相同的规范形式，拼接子目录后可供 os.set_cwd 使用。

- **Given** Windows 沙箱根经盘符短名或扩展路径指定，**When** 读取相对路径，**Then** 以规范根为基准解析，父级和链接检查仍然适用。

- **Given** 沙箱根为仓库目录，**When** `fs.read_text("../secret")`，**Then** 信封 `kind == "SandboxViolation"`，文件未被读取。
- **Given** 绝对路径指向根外（Windows `C:/Windows`，POSIX `/etc`），**When** 读取，**Then** `kind == "SandboxViolation"`。
- **Given** 根内 symlink 指向 `..`，**When** 跟随读取，**Then** `kind == "SandboxViolation"`；`lstat` 报告 `is_symlink == true`。

### Requirement: R2-cap — 能力令牌 [implemented]

默认授予 `read` + `write` + `traverse`；`delete` 默认撤销。令牌分四类：`read`、`write`、`delete`、`traverse`；`all` 一次授予全部。

- `read` 守卫读文本 / 读字节 / reader 打开 / `stat` / `exists` / 复制来源。
- `write` 守卫写文本 / 写字节 / 追加 / 原子写 / writer 打开 / 建目录 / 复制目标 / 重命名 / 建 symlink。
- `delete` 守卫 `remove` / `remove_all`。
- 授权删除也 MUST 在遍历前拒绝删除沙箱根。
- `traverse` 守卫 `walk`。
- 未授权操作 MUST 返回 `PermissionDenied`，且不改动文件。
- `fs.grant(cap)` / `fs.revoke(cap)` 接受上述令牌名；未知令牌名返回 `InvalidPath`。

#### Scenario: R2-cap 场景

- **WHEN** 已授权删除，调用 remove 或 remove_all 删除 . 或 child/..
- **THEN** 返回 SandboxViolation，根内文件不变。

- **Given** 默认能力，**When** 删除文件，**Then** `kind == "PermissionDenied"`，文件仍存在。
- **Given** `fs.grant("delete")`，**When** 删除，**Then** 成功。

#### Scenario: 复制按来源和目标分别授权

- **WHEN** VM 或 Windows x64 自链接程序请求 `Sys.FsCopy(from, to)`
- **THEN** 在解析两条路径前 MUST 先检查来源的 `read`，再检查目标的 `write`。任一缺失即拒绝，不访问文件；对不含 NUL 的普通路径，`PermissionDenied` 信封的 `path` 是首个未授权参数的原路径。两项都缺失时来源优先。
- **AND** 只有两项都授予时才继续现有路径检查。两个独立的普通文件间复制成功后目标字节与来源一致，来源不变；重命名不适用这条双授权规则。

### Requirement: R3-fs — 文件与目录操作 [implemented]

`fs` MUST 提供：

#### Scenario: R3-fs 场景

- **Given** 8 MB 模式数据，**When** 经 writer 分块写入再经 reader 分块读回，**Then** 总字节数 `8388608`，块数 `128`（64 KB / 块）。
- **Given** 两个已存在文件，**When** `rename(a, b)`，**Then** `b` 内容为原 `a`，`a` 不存在。
- **Given** 目录 `sub/b.txt` 与 `a.txt`，**When** `walk`，**Then** 顺序为 `a.txt`、`sub`、`sub/b.txt`。

**R3-fs 约束与验证依据**

- 路径：`normalize`、`join`、`is_absolute`。
- 读写：`read_text`、`read_bytes`（hex）、`write_text`、`write_bytes`（hex）、`append_text`、`write_text_atomic`。
- 流式：`open_reader`、`open_writer`、`open_append`；`Reader.read_chunk` / `is_eof` / `close`；`Writer.write_chunk` / `close`。
- 元数据：`stat(path, follow)`、`lstat(path)`、`exists`；值含 `size`、`is_file`、`is_dir`、`is_symlink`、`modified`、`permissions`。
- 目录：`mkdir`、`mkdir_all`、`remove`、`remove_all`、`rename`、`copy`、`walk`（递归、按名排序、相对路径）、`temp_dir`、`create_temp`、`symlink`。
- 锁：`lock_exclusive`、`unlock`。

原子写 MUST 写同目录临时文件，`sync_all` 后 rename 覆盖目标；Windows rename 必须能替换已存在文件。临时文件命名不得与目标冲突。

### Requirement: R4-os — 进程环境与时钟 [implemented]

`os` MUST 提供：`env`、`env_all`、`args`、`cwd`、`set_cwd`、`exit`、`now_ms`、`monotonic_ms`、`locale`、`stdio_write`、`platform`。
- `env_all` MUST 只返回合法的非空变量名与其原值，排除 Windows 子进程继承的 `=C:` 等盘符伪变量。

- `set_cwd` 目标 MUST 过沙箱 containment 校验。
- `monotonic_ms` MUST 单调不回退，与墙钟无关。
- `exit` 直接终止宿主进程；测试与库代码禁止调用。
- `locale` 读取 `LC_ALL` / `LC_MESSAGES` / `LANG`，缺省 `C`。

#### Scenario: 读取当前目录

- **WHEN** 读取当前目录
- **THEN** 通过 os.cwd 返回工作目录。

### Requirement: R5-error — 错误分类 [implemented]

所有 `sys.*` 原语返回 JSON 信封：`ok`（bool）、`kind`（string）、`message`（string）、`path`（string）、`value`（json）。

| `kind` | 语义 |
|---|---|
| `NotFound` | 目标不存在 |
| `PermissionDenied` | 令牌未授予或宿主拒绝 |
| `AlreadyExists` | 目标已存在 |
| `InvalidPath` | 空路径 / 非法编码 / 句柄类型不符 |
| `SandboxViolation` | 路径逃出沙箱根 |
| `IoError` | 其它 IO 错误 |
| `Unsupported` | 当前运行时不提供 |

Wang 层 panic 风格函数失败时抛出 `[kind] message: path`；需要代码判定时使用 `*_result` 信封读取 `kind`。错误信息 MUST 携带路径与类别。

#### Scenario: 文件操作失败

- **WHEN** 文件操作失败
- **THEN** 返回带 kind 和 path 的错误信封。

### Requirement: R6-boundary — 平台与宿主边界 [implemented]

- **native 解释器**：R1–R5 全量可用。
- **Wasm / 游戏引擎目标**：按 [平台能力矩阵](../../docs/platform-capabilities.md) 经宿主桥接（`Host::sys_fs_bridge` / 宿主 VFS）或按 profile 屏蔽；未桥接不支持操作返回明确 `Unsupported`，不直连本机文件系统。
- **Cranelift 原生 [implemented]**：Windows x64 / Linux x86_64 / macOS arm64 通过原生文件、流、锁与进程套件；未接入的 `Sys` 原语显式拒绝，不返回伪成功或暗中改用 VM。
- **跨进程文件锁 [implemented]**：Windows 使用共享模式伴随锁文件，POSIX 使用 `flock(LOCK_EX | LOCK_NB)`；跨进程争用返回 `AlreadyExists`，释放保留锁文件。
- **宿主 VFS [implemented（钩子）]**：Rust 宿主重写 `Host::sys_fs_bridge` 拦截全部 `Sys.Fs*`；Web/Unity 引擎场景走宿主虚拟文件系统或 profile mask，不得静默直连真实磁盘。
- **locale**：采用宿主/环境注入契约（`LC_ALL`/`LC_MESSAGES`/`LANG`，缺省 `C`）；不承诺 OS UI 语言 API。

#### Scenario: 按后端报告可用性

- **WHEN** 按后端报告可用性
- **THEN** 不得把 native 解释器的实现当作所有宿主均已实现。

**R6-boundary 约束与验证依据**

**非目标**

- 不提供文件监视（watch）、文件锁的跨进程强一致语义、配额 / 磁盘额度。
- 不解析或校验符号链接目标的业务权限；只做沙箱 containment。
- 不引入新的语言语法（无 `try` / `Result` 内建类型）；错误判定走信封 JSON。

### Requirement: R12-native-files — 原生沙箱文件、目录与流 [implemented]
在声明支持该能力的 Cranelift 独立产物中，已有 `Sys.Fs*` 的读写、复制、重命名、目录、元信息、临时项、遍历、流和进程内咨询锁 MUST 通过 R1–R5 的能力及错误契约；Wang 仍负责易用封装。路径合成不授予访问权。每次操作检查祖先，不跟随链接；仅 lstat、删除和重命名源可直接处理链接叶子。目录遍历按名排序且不递归进入链接，删除不能以沙箱根为目标。临时项必须在根下独占创建。宿主测试挂钩 `FsSetRoot` 不是独立产物的公共能力。

Windows x64 自链接程序顺序使用的流和锁 MUST 以正 int64 标识一次打开，关闭后不可复用该标识；不得把槽号或系统句柄作为标识。读、写（含空串）和定位须先核对完整标识及类别。关闭只释放流，解锁只释放锁；重复释放或类别不符仍成功且不影响任何其它资源。读写参数、原有能力和路径检查不变。64 个共享槽或标识空间用尽时，打开操作 MUST 在创建或截断文件之前返回 IoError；系统打开失败保留原错误并归还预留槽。这不承诺跨线程同步、同路径重复加锁检测或跨进程独占。

#### Scenario: 含零字节及元信息
- **WHEN** 写入带零字节及非 UTF-8 的 hex 或字节缓冲区，再经字节和文本接口读取
- **THEN** 字节完全保留，文本读取返回 IoError，元信息报告字节长度，非法 hex 不影响旧文件。

#### Scenario: 目录与多路径操作
- **WHEN** 复制时撤销目标写权限，或尝试越界重命名、穿越链接、删除链接目录树
- **THEN** 拒绝未授权及越界操作并保留原内容；有删除授权时仅删除链接本身，外部目标和内容保持不变。

#### Scenario: 流与句柄
- **WHEN** 分块读写、追加、定位、关闭或将读句柄用于写
- **THEN** 每次读取限制为 1 至 1048576 字节，读到零字节才标记 EOF；类型不匹配或已关闭句柄读写返回 InvalidPath，重复关闭安全。

#### Scenario: 流和锁的标识不串用
- **WHEN** 关闭的流仍有别名，另一流已打开；或把锁用于读写、定位或流关闭，把流用于解锁
- **THEN** 旧标识和锁的读写、定位均返回 InvalidPath。对读流写空串、对写流或追加流读也返回 InvalidPath。重复关闭和错误类别的释放不改变当前流的内容、游标或锁的占用。

#### Scenario: 满槽拒绝与失败恢复
- **WHEN** Windows x64 顺序打开 63 个读流和 1 个锁，继续打开有效路径；随后释放锁，尝试读取缺失文件，再创建写流
- **THEN** 满槽调用返回 IoError，已有文件不被截断且新文件不被创建。缺失文件返回 NotFound，下一次写流打开成功，其他读流仍可用。

### Requirement: R7-path-chunk-parity — 原生路径与读取一致性
原生 Sys.FsNormalize MUST 使用与文件访问相同的沙箱根和路径检查；相对路径的 Sys.FsJoin 必须从沙箱根开始并规范化点段。Sys.FsReadChunk 的 max 参数 MUST 按解释器限制在 1 至 1048576 字节。

#### Scenario: 读零请求与路径组合
- **WHEN** 连接两个相对路径，或传入 0 字节的读取上限
- **THEN** 连接结果为规范化绝对路径，读取上限按 1 字节处理，文件尾仍返回空串。

### Requirement: R8-posix — hosted 文件和进程边界
Linux hosted native MUST 按沙箱根解析路径及文件祖先，拒绝越界读写、空路径和符号链接重定向。流、文件操作与环境接口遵循既有信封。命令行参数由宿主 main 传入，不包含 argv[0]。

#### Scenario: 参数与数据
- **WHEN** 在 Kiri 的 Linux 进程中传入含空格、空串和 Unicode 的参数，读写含零字节文件
- **THEN** 参数列表按原始顺序保留，二进制文件按长度往返，非法路径有明确失败结果。

### Requirement: R9-spawn — POSIX 原生子进程
Linux musl 与 macOS native 的 os.exec MUST 沿用解释器的直接 argv 语义，不拼接 shell；继承或指定子进程工作目录，标准输入接空设备，并发排空标准输出与错误。该接口运行受信任的程序，不承诺子进程处于文件 API 的沙箱中。

#### Scenario: Direct argument on Darwin
- **WHEN** os.exec runs /bin/echo with a single argument containing spaces and a dollar sign
- **THEN** the argument is returned literally and the exit code is zero.

#### Scenario: 非零退出与启动失败
- **WHEN** 启动子进程传入空参数、空格与非 ASCII 字符，或指定一个不存在的命令
- **THEN** 参数与两路输出保持独立，非零退出码原样返回；启动失败返回 code=-1 及非空 stderr。

### Requirement: R10-ancestors — 命名路径一致性
解释器与 Linux native MUST 拒绝沙箱内路径经任何符号链接祖先重定向，包括指向根内目录的链接及写入尚不存在的叶子。直接读写拒绝符号链接叶子；lstat 与删除允许处理链接本身。临时文件前缀不能包含路径分隔符。

#### Scenario: 目录别名和临时文件
- **WHEN** 通过指向当前目录的符号链接访问文件或传入多段临时前缀
- **THEN** 分别返回 SandboxViolation 和 InvalidPath，不新增目标。

#### Scenario: VM 与原生程序删除链接叶子
- **WHEN** 已授予 delete，调用 `remove` 或 `remove_all` 删除指向非空目录的符号链接叶子
- **THEN** 两端 MUST 只解除链接，Windows 依据链接本身的目录属性选择非递归目录删除；通过链接访问子路径或直接删除沙箱根仍返回 SandboxViolation。

### Requirement: Native process argument envelope
Cranelift 原生程序 的 `Sys.OsArgs()` 成功信封 MUST 返回与 `Os.Args()` 相同的真实实参数组，不含可执行文件名，不将空参删除或把含空格的参数拆分。

#### Scenario: 从命令行传入测试端口
- **WHEN** 使用 `os.args()` 读取调用者传入的端口、带空格文本和空字符串
- **THEN** 依次取得三个原始参数，不能以固定空数组代替。

### Requirement: R11-native-app — 原生命令行程序的文件和进程原语 [implemented]
在提供文件和进程原语的目标上，Cranelift 独立程序 MUST 通过已有 Sys 原语提供参数、平台、环境变量与 locale、工作目录读取、墙钟与单调时钟、标准输出与错误、进程退出、UTF-8 文件读取、存在性查询、同目录原子替换和能力查询及授撤。读取、存在性查询 MUST 要求 read，原子写 MUST 要求 write；只有具备读权限时才可将无法解析或缺失的路径报告为不存在。读写拒绝越界、符号链接祖先与链接叶子。原子写创建缺失父目录，独占创建暂存文件，写入并同步后才替换，失败清理自己的暂存文件。未引用 Sys.Fs 的程序 MUST 不注入此文件桥接实现。没有 Sys.Os 调用时不得注入专属进程桥接实现。不得将宿主文件原语扩充为报表或参数解析库。

#### Scenario: 不同后端消费同一订单
- **WHEN** 用包含空格的文件名读写订单，重复指定一次性参数，或再次指定已经存在的输出
- **THEN** 成功报表内容与 VM 一致，参数和文件错误分别退出 2 和 1，诊断只进 stderr，旧文件内容不变。

#### Scenario: 沙箱和能力
- **WHEN** 设置 WANG_SANDBOX，向嵌套目录原子写入并替换文件，撤销 read 或 write，或尝试经符号链接访问
- **THEN** 正常读回完整 UTF-8，权限不足返回 PermissionDenied，链接读写返回 SandboxViolation，失败不改变目标，错误信封保留输入路径。

#### Scenario: 环境、时钟与平台
- **WHEN** 子进程读取宿主注入的 Unicode 环境值、不存在的变量、LC_ALL、工作目录与两次单调时钟
- **THEN** 依次得到真实值、空串、优先级最高的 locale、实际进程目录和非递减计时；环境枚举为键值对数组。

### Requirement: R13-native-os-cwd — 原生工作目录与沙箱根分离 [implemented]
支持工作目录切换的原生程序的 `Sys.OsSetCwd` MUST 使用和文件访问同一固定沙箱根，校验目标及每个目录祖先，拒绝经过链接或重解析点的路径。成功更改的是进程工作目录，不是沙箱根；不授撤文件能力，不创建目录，不以当前目录作为下一次相对访问的起点。失败 MUST 返回既有错误信封且不改变工作目录。没有文件调用的程序不得注入文件操作桥接；纯工作目录读取不需要路径校验组件。

#### Scenario: 目录切换不重定位沙箱
- **WHEN** 设置独立的绝对沙箱根并先后切换到其中两个同级目录，再切换到 `.`
- **THEN** 每次 `os.cwd()` 反映实际工作目录，`.` 指向最初的沙箱根，根内已有的文件依然可按根相对路径读取。

#### Scenario: 拒绝无效目录
- **WHEN** 请求空路径、缺失路径、普通文件、根外路径、链接叶子或链接祖先
- **THEN** 失败信封包含分类、消息和路径；缺失目录不被创建，失败前后 `os.cwd()` 不变。

### Requirement: R14-virtual-path — 与宿主无关的相对资源键

纯 Wang 的 `fs.virtual_path(path)` 和 `fs.resolve_virtual(base, child)` MUST 返回 `VirtualPath { ok, code, value }`。成功时 code 为空，失败时 value 为空，不访问宿主、查询环境、授予权限或改变现有 Sys 文件接口。

从左向右按斜杠或反斜杠拆段；跳过内部空段和点段，双点只退一层，越过参数自身的根当场报 `parent_escape`。先检查每一段，再允许后面的双点消去它。根键为 `.`，其它段以单个斜杠连接，保留大小写和 Unicode 原文，不解码百分号。
先校验基目录再独立校验子键。子键 MUST 不能回退到基目录之上；根键作为拼接单位元；拼接后再检查总字节上限。上述约束只适用于逻辑资源键，不代表真实路径的隔离、权限、长度或文件名合法性。

#### Scenario: 归一与基目录边界
- **WHEN** 基目录为 `pack//.`，子键为 `old/../茶.png`、`.` 或 `../茶.png`
- **THEN** 分别返回 `pack/茶.png`、`pack` 或不含部分结果的 `parent_escape`，前两个键再次归一不变。

### Requirement: R15-virtual-name — 资源段的保留名与非法字符

`fs.virtual_path` 和 `fs.resolve_virtual` 遇到普通段中的 ASCII C0、DEL、冒号、双引号、星号、小于号、大于号、问号、竖线，或结尾的 ASCII 空格和点，MUST 报 `invalid_name`。首个点之前的部分移除尾随 ASCII 空格后，按 ASCII 忽略大小写拒绝 CON、PRN、AUX、NUL、CONIN$、CONOUT$ 和 COM/LPT 后接单个 1–9 或 ¹²³ 之一（`reserved_name`）。

#### Scenario: 拒绝宿主特有拼写
- **WHEN** 输入有盘符、UNC、NUL 字节、`aux.txt/../a` 或 `LPT²`
- **THEN** 得到对应的根或名称错误，后续回退不能抹去先前的错误。

### Requirement: R16-virtual-budget — 输入与输出限额

`fs.virtual_path` 和 `fs.resolve_virtual` 的每个原始参数及最终规范键MUST 各限 4096 个 UTF-8 字节。单个参数按顺序拒绝空串（`empty_path`）、超限（`path_too_long`）以及以任一种分隔符开头的路径（`rooted_path`）。

#### Scenario: 字节预算独立计算
- **WHEN** 单项或规范化合并后的键正好为 4096 个 UTF-8 字节，再多一个字节
- **THEN** 边界值成功，超出后报告 `path_too_long`，不截断多字节字符。

### Requirement: Whole text, independent chunks and raw bytes

`Sys.FsReadText` MUST validate the entire file as UTF-8 without stripping BOM or NUL. Invalid text returns an error envelope with false ok, IoError, nonempty message, the input path and null value. Successful `Sys.FsReadByteBuf` and `Sys.FsReadBytes` MUST preserve every byte, as a byte buffer and lowercase hex respectively, independent of text decoding. Existing permissions and path resolution apply.

#### Scenario: One binary file, three successful or failed representations
- **WHEN** reading 00 FF E8 8C B6 F0 9F 8D by the three APIs
- **THEN** only the text read fails; both binary representations retain all eight bytes, even after a failed text read

#### Scenario: Empty and valid files
- **WHEN** an empty file or a file containing EF BB BF 00 is read as text
- **THEN** the successful value is the empty string or U+FEFF followed by U+0000 respectively

### Requirement: Per-read UTF-8 replacement, not streaming reassembly

`Sys.FsReadChunk` MUST decode only the bytes of the current read like Rust `String::from_utf8_lossy`. The 1 to 1048576 clamp counts input bytes, not output bytes or scalars. Only a zero-byte read reports EOF. No partial scalar survives to a later call. The reader and handle APIs retain their existing return shapes and close behavior.

#### Scenario: Read across an otherwise valid scalar
- **WHEN** a reader consumes E8 8C in one read and B6 in the next
- **THEN** each nonempty chunk returns one U+FFFD and EOF false; the next empty read at file end returns empty text and EOF true, and a closed handle reports InvalidPath

### Requirement: Win64 read-only process text is not a code-page projection

The standalone Windows product MUST decode process arguments and the displayed working directory using strict UTF-16 to UTF-8 conversion. Reads MUST NOT truncate valid text at a fixed byte offset, initialize or replace the sandbox root, change cwd, or grant a filesystem capability.

#### Scenario: Unicode, quotes and long arguments

- **WHEN** the product is launched with empty, quoted, space-containing, supplementary-plane, combining and long arguments
- **THEN** only the image name is omitted, each argument retains its exact Unicode scalar sequence, each bare call returns a fresh array and the equivalent Sys success envelope contains the ordered values

#### Scenario: Malformed process text

- **WHEN** the native argument reader receives unpaired UTF-16 surrogates
- **THEN** Sys.OsArgs returns an IoError with an empty path and null value, and the bare Os.Args reports a runtime error instead of publishing a replacement or prefix

#### Scenario: Cwd fits or changes size

- **WHEN** the initial wide directory size is sufficient or a complete retry succeeds
- **THEN** the native success envelope contains the complete directory in both path and value, and os.cwd reads the same string

#### Scenario: No usable cwd result

- **WHEN** the operating system returns no directory, the bounded retry cannot obtain a complete value, or the result is malformed
- **THEN** the native error envelope retains IoError, the message "cannot read current directory", an empty path and a null value

### Requirement: R17-win64-atomic-text — Windows x64 同目录原子写文本

Windows x64 自链接程序的 `Sys.FsWriteTextAtomic` MUST 在既有写能力及目标路径检查之后，仅在根下补建缺失父目录。同目录暂存 MUST 使用独占新建，不得覆盖或删除碰撞项。最多尝试 16 个名字；普通文件全部占用时返回 `AlreadyExists`，保留旧目标。用当前文件 API 的代码页无损转换已检查的路径，不得截断目标或暂存名。

程序 MUST 按文本字节长度写全并成功刷新后，才可通过同一打开句柄将暂存文件改名为目标，允许替换旧文件。成功改名是提交点。提交前若写、刷新或改名失败，保留原目标、首个错误类别和调用路径；仅通过该句柄标记删除自己的暂存项，关闭一次。清理失败须提示可能残留，不得按路径补删。已提交后关闭失败 MUST 报 `IoError`，消息明确已提交；不得回删目标或自动重试。此要求不担保父目录回滚、断电恢复或并发路径变动安全。

#### Scenario: 嵌套新建和反复存档

- **WHEN** 在缺失父目录中存档，再写空文本，再写跨 64 KiB 且含 NUL 及多字节字符的正文
- **THEN** 每次提交完整替换；旧尾部不保留，正文逐字节可读，不遗留本次暂存。

#### Scenario: 碰撞与耗尽

- **WHEN** 同目录的首个候选已是普通文件，或所有 16 个均已占用
- **THEN** 前者跳过碰撞再提交，后者不提交；两者均保持所有占用项原字节。

#### Scenario: 提交失败和提交后的错误

- **WHEN** 目标是已有非空目录，或改名成功后关闭句柄失败
- **THEN** 前者保留目录、内容和错误路径，正常清理后无本次暂存；后者报告已提交且不删除已提交的文件。

### Requirement: R18-win64-walk — Windows x64 只读目录清单

在既有权限、沙箱和根路径检查之后，Windows x64 自链接程序的 `Sys.FsWalk` MUST 返回相对输入目录的完整清单，不含输入根及 `.`、`..`，分隔符为 `/`。对可枚举的普通静止目录，每层按名称的 UTF-8 无符号字节顺序、区分大小写，先列目录本身，再列其全部子项，最后列该目录的下一个兄弟。保留合法 Unicode 子名原文，不做大小写折叠或规范化。目录重解析点可列名，不得进入。

不能沿用按拼接路径排序、静默忽略下级失败或深度超过 24 就返回部分清单的行为。每次成功打开的查找句柄 MUST 在下一次目录查询前关闭一次，出错亦然。未成功开始、异常停止或关闭失败的查询不得报成功；失败信封不交付部分数组。根参数从已检查的 UTF-8 路径直接严格转换为 UTF-16，不得按窄文件 API 代码页解读；不从返回的名字推断其他文件操作也能打开该路径。

#### Scenario: 整次枚举的条目、字节和路径预算

- **WHEN** 条目超过 1,048,576 个，或返回相对名合计超过 67,108,864 字节（含分隔符，不含终止符）
- **THEN** MUST 报告 `IoError`，不得返回已收集的部分清单。

#### Scenario: 单条路径或子名无法完整表示

- **WHEN** 完整路径超过 1,024 个 UTF-16 代码单元（含终止符，查询时含通配后缀），或子名无法严格解码
- **THEN** MUST 报告 `InvalidPath`，不得截断。宿主可在内部上限之前拒绝路径。

#### Scenario: 同前缀目录和普通文件

- **WHEN** 根内同时有 `a.txt`、`a/child`、`a/next`、`b`
- **THEN** 顺序是 `a`、`a/child`、`a/next`、`a.txt`、`b`；相邻兄弟的路径不会复用上一项的后缀。

#### Scenario: 非 ASCII 子名和较深目录

- **WHEN** 已检查的根下有合法 Unicode 子名、空目录以及第 26 层内的普通文件，均未超过上限
- **THEN** 精确保留子名和各级目录，深层文件不丢失，单独遍历空目录得到成功的空数组。

#### Scenario: 不存在、失败或预算不足

- **WHEN** 请求不存在的普通根目录，或任一子目录枚举失败、超出限额
- **THEN** 不存在的目录报告 `NotFound`；其余按首个错误返回既有错误信封，保留调用路径，不返回部分数组。

### Requirement: R19-win64-path-text — Windows x64 文件系统路径文本

Windows x64 自链接程序首次取根时 MUST 严格读取普通盘符绝对工作目录的完整宽字符路径，缓存 UTF-8 词法形式。读取或转换失败报 `IoError`，不支持的根或超限报 `InvalidPath`；不得替换为空串、盘根、截断前缀或代码页替换符。测试根只在目录验证成功后更新，切换进程工作目录不改根。

`Sys.FsRoot`、`Sys.FsJoin`、`Sys.FsNormalize`、`Sys.FsSetRoot`、`Sys.FsTempDir`、`Sys.FsCreateTemp` 成功值和文件系统错误信封中的路径 MUST 是有效 UTF-8，不得把主机窄字符路径当成 Wang 字符串。词法拼接不授予访问权。不得把 NUL 后的数据当作不存在而改用前缀访问。权限、根、遍历与重解析点检查仍适用。临时目录和文件只按完整名称以宽字符 API 新建，不覆盖同名项。

窄文件 API 仅可使用无损投影，多路径操作 MUST 在文件变动前检查全部相关输入。不保证递归删除的内部后代枚举、并发路径替换或任意 Windows 名称空间。

#### Scenario: Unicode 根、词法输出和目录切换

- **WHEN** 普通盘符工作目录含中文和补充平面字符，子目录中有不同的 Unicode 文件名
- **THEN** 根、拼接和规范化路径精确对应实际名字；元数据、枚举和切换目录使用该路径；进程 cwd 变化不改变已固定的根。临时名与实际唯一创建的目录或文件完全一致。

#### Scenario: 不能用当前文件 API 表示

- **WHEN** 已检查的 UTF-8 路径经 UTF-16 和当前文件代码页无法逐单元无损往返，或投影会在多字节单元内部切分路径
- **THEN** MUST 在文件变动前拒绝。普通结果信封返回 `InvalidPath`，不得读写同形替代名称。存在性谓词与无结果信封的既有报错入口保留其调用约定。

#### Scenario: 不完整的输入不是另一个名字

- **WHEN** 路径含 NUL，或临时前缀超过内部缓冲区，或测试根输入不合法
- **THEN** 拒绝该请求，临时名错误不创建父目录，根更新错误保留已固定的旧根。
