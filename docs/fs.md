# fs — 沙箱化跨平台文件系统

> Windows x64 原生 `fs.write_byte_buf` / `fs.read_byte_buf` 通过含 NUL 和无效 UTF-8 的二进制往返；Windows 使用共享模式独占锁，POSIX 使用 `flock` 跨进程独占锁；Web 通过宿主 VFS 桥接或按 profile 屏蔽。

`fs` 是内置官方包，`import fs;` 不需要 `wang.toml` 依赖。所有路径先规范化，再校验是否落在沙箱根内；越界操作在触碰磁盘前返回错误信封，不改动任何文件。

底层原语是 `sys.*`（`crates/wang-core/src/builtins.rs`），Wang 层 API 在 `crates/wang-core/stdlib/Fs.wang`。

## 沙箱模型

- **沙箱根**：默认进程 cwd；解释器与 POSIX 原生运行时在 `WANG_SANDBOX` 非空时使用它，Windows x64 自链接程序不读该变量。解释器在首次访问时固定规范根，避免将 Windows 短目录名当作另一个目录；UNC 共享路径保留双反斜杠前缀。
- **规范化**：剥离 Windows `\\?\` 扩展前缀；词法折叠 `.` / `..`；绝对路径（盘符、UNC、`/`）单独判定。
- **containment 校验**：
  - 词法规范化后的路径必须位于沙箱根之下，否则 `SandboxViolation`。
  - 已存在路径解析 realpath（canonicalize）后二次校验；symlink 指向根外同样判 `SandboxViolation`。
  - 解释器和 Linux hosted native 拒绝通过符号链接祖先读写，即使链接目标在根内、写入的文件尚不存在。读写也拒绝链接叶子；`lstat` 可查看链接本身，递归遍历不进入链接目录。临时文件名前缀不允许路径分隔符。
  - Linux hosted native 固定根目录描述符，通过 `openat` 与 `O_NOFOLLOW` 逐层访问；原子写使用同目录独占暂存、同步和重命名。解释器按路径检查，不能保证与其他进程并发替换目录时的隔离。文件 API 不隔离子进程。
- **大小写**：文件查找遵循实际卷的行为。默认 Windows 测试目录不区分、Linux 区分；macOS 两种卷都支持。用不同大小写路径的读写结果确认是否指向同一文件，不自行折叠路径。
- **宿主 VFS 注入**：Rust 宿主可重写 `Host::sys_fs_bridge(op, args)` 在进入本机沙箱前拦截全部 `Sys.Fs*` 操作并返回完整 JSON 信封（用于 Unity/团结引擎、Web 或其他引擎 VFS）；未实现该钩子时走本机文件系统（受沙箱约束）。Wasm 运行时使用内存虚拟 FS，可按 [平台能力矩阵](platform-capabilities.md) 通过宿主桥接或 profile 屏蔽。

### Windows x64 自链接程序的路径文本

`fs.root()` 首次从 `GetCurrentDirectoryW` 取得普通盘符绝对目录，按 UTF-8 固定。读取失败返回 `IoError`；根类型不支持或超限返回 `InvalidPath`，不会猜测成空串或盘根。`os.set_cwd` 只改进程目录，不移动已固定的根。`fs.join` 生成词法路径，不代表授权。`fs.normalize`、元数据、目录枚举、临时项和切换目录使用宽字符路径。错误信封不把主机窄字符字节当作 Wang 文本。

普通路径的内部缓冲区为 1,024 字节（含终止符；词法写入普通末段另保留一个字节），宿主可能更早拒绝。不能含 NUL。临时前缀不得含分隔符、控制字符或 Windows 文件名非法字符；拼出完整名字后再独占新建，同名不覆盖。当前不支持 UNC 或设备路径作为自链接程序的初始根。

**看到文件名不等于能按此名字读写内容。** 整文件读写、流、锁、原子存档及部分目录操作仍调用窄文件 API。路径无法在当前文件 API 代码页逐字无损往返，或多字节字符内部含分隔符字节时，结果信封报告 `InvalidPath`，不尝试替代名。递归删除的旧内部遍历不在此次保证内。详见[路径验收范围](../openspec/changes/require-utf8-win64-fs-paths/validation.md)。

## 能力令牌（capability）

默认授予 `read` + `write` + `traverse`；`delete` 默认撤销。

| 令牌 | 守卫的操作 |
|---|---|
| `read` | 读文本 / 读字节 / 打开 reader / `stat` / `exists` / 复制来源 |
| `write` | 写文本 / 写字节 / 追加 / 原子写 / 打开 writer / 建目录 / 复制目标 / 重命名 / 建 symlink |
| `delete` | `remove` / `remove_all` |
| `traverse` | `walk` 列目录 |

`fs.grant(cap)` / `fs.revoke(cap)` 接受 `read` / `write` / `delete` / `traverse` / `all`。未授权操作返回 `PermissionDenied`，且不改动文件。

在 VM 和 Windows x64 自链接程序中，`fs.copy(from, to)` 先检查来源的 `read`，再检查目标的 `write`。未授权时不解析路径、不改动文件。对不含 NUL 的普通路径，`Sys.FsCopy` 的错误信封在 `path` 中保留首个未授权参数的原路径；两项都缺失时先报来源。两项都授予后仍须通过各自的路径检查。`fs.rename` 保留原来的写权限规则。

## 错误分类

`fs` 包调用的 `Sys.Fs*` 原语返回 JSON 信封：

```json
{ "ok": false, "kind": "SandboxViolation", "message": "...", "path": "...", "value": null }
```

| `kind` | 触发条件 |
|---|---|
| `NotFound` | 目标不存在 |
| `PermissionDenied` | 能力令牌未授予，或宿主拒绝 |
| `AlreadyExists` | 目标已存在（如重复 `mkdir`） |
| `InvalidPath` | 空路径、非法 hex 负载、句柄类型不符等 |
| `SandboxViolation` | 路径词法或 realpath 逃出沙箱根 |
| `IoError` | 其它底层 IO 错误 |
| `Unsupported` | 当前运行时（如 Wasm）不提供该能力 |

包内 panic 风格函数在失败时抛出 `[kind] message: path` 形式的运行时错误；需要代码判定时调用 `*_result` 变体读取信封。

## API

### 路径

| 函数 | 签名 | 说明 |
|---|---|---|
| `normalize` | `(path: string) -> string` | 规范化为沙箱内绝对路径 |
| `join` | `(a: string, b: string) -> string` | 相对路径从沙箱根开始按顺序拼接，绝对路径替换前缀；折叠点段。只做词法组合，不替代访问时的沙箱校验 |
| `is_absolute` | `(path: string) -> bool` | 是否绝对路径（平台语义） |
| `root` | `() -> string` | 当前沙箱根 |

### 相对资源键（纯词法）

用 `fs.virtual_path(path)` 整理资源清单，或用 `fs.resolve_virtual(base, child)` 把子键放到逻辑目录下。两者都返回 `VirtualPath { ok: bool, code: string, value: string }`；成功时 `code` 为空，失败时 `value` 为空，不抛出路径错误，也不访问磁盘、进程目录或环境。

```wang
import fs;

fn main() {
    let icon = fs.resolve_virtual("pack//.", "old/../茶.png");
    Assert(icon.ok);
    AssertEq(icon.value, "pack/茶.png");
    AssertEq(fs.resolve_virtual("pack", "../other").code, "parent_escape");
}
```

- 正反斜杠均分段。去除重复分隔符、末尾分隔符及单点段，双点只消去当前参数中的上一段。根键为 `.`。基目录与子键分别检查，子键不能退到基目录之上。
- 保留大小写和 Unicode 原文，不做百分号解码。传入已经完成业务解码的键，不能对结果再解码后直接用作路径。显示键不同不保证宿主实际区分它们。
- 每个原始参数和拼接后的规范键分别限 **4096 个 UTF-8 字节**，不是宿主文件名上限。先检查基目录再检查子键；每个参数依次判断空串、长度、根前缀、从左到右的分段错误，最后核对拼接长度。非法段不能被后续双点抵消。

| 错误码 | 含义 |
|---|---|
| `empty_path`、`path_too_long` | 空输入或超出字节限额 |
| `rooted_path`、`parent_escape` | 首字符为任一分隔符（含 UNC、设备路径），或双点越过当前参数的根 |
| `invalid_name` | 段包含 ASCII C0、DEL、冒号（含盘符和数据流）、双引号、星号、尖括号、问号、竖线，或以 ASCII 点、空格结尾 |
| `reserved_name` | 首个点前去除尾随 ASCII 空格后，不分 ASCII 大小写命中 CON、PRN、AUX、NUL、CONIN$、CONOUT$，或 COM / LPT 加单个 1–9、¹、²、³ |

**不是沙箱检查。** 这两个函数只生成逻辑键，不查询文件是否存在、不解析符号链接，不授权访问，也不替代 `fs.normalize` 或实际文件操作的校验。

### 读写

| 函数 | 签名 | 说明 |
|---|---|---|
| `read_text` | `(path: string) -> string` | 整文件读为 UTF-8 字符串 |
| `read_text_result` | `(path: string) -> json` | 读文本，返回错误信封 |
| `read_bytes` | `(path: string) -> string` | 整文件读为小写 hex 字符串（旧 hex 通路，保留兼容） |
| `read_byte_buf` | `(path: string) -> byte[]` | 整文件读为原始字节序列，不经 hex / UTF-8 有损转换 |
| `read_byte_buf_limited` | `(path: string, max_bytes: int64) -> BoundedByteRead` | Windows 限额读取完整的独立字节缓冲区；失败返回空缓冲区 |
| `write_text` | `(path: string, text: string) -> void` | 覆盖写文本 |
| `write_bytes` | `(path: string, hex: string) -> void` | 覆盖写 hex 解码后的字节（旧 hex 通路，保留兼容） |
| `write_byte_buf` | `(path: string, data: byte[]) -> void` | 覆盖写原始字节序列 |
| `write_byte_buf_atomic` | `(path: string, data: byte[]) -> void` | 在同目录暂存并刷新，提交时完整替换二进制文件 |
| `append_text` | `(path: string, text: string) -> void` | 追加文本 |
| `write_text_atomic` | `(path: string, text: string) -> void` | 在同目录独占暂存，写全并刷新后再替换目标 |

**Windows x64 自链接程序。** 在现有权限和路径检查通过后，此操作会在根内补建缺失的父目录。目标文件名后追加 `.tmp-00` 至 `.tmp-0f`，逐个尝试独占新建；16 个普通文件均已占用时返回 `AlreadyExists`，不会截断旧目标或旁文件。沿用当前 Windows 文件 API 的代码页与路径上限；路径必须能够无损转换且有空间容纳后缀。文本按 UTF-8 字节写入，空串会清空旧内容，正文中的 NUL 不结束写入。

`Sys.FsWriteTextAtomic` 返回错误信封；`fs.write_text_atomic` 遇错抛出运行时错误。按同一暂存句柄改名成功才算提交。提交前写入、刷新或改名失败时，旧目标不变，只尝试通过该句柄清理暂存，不回滚已建父目录。清理本身失败时首个错误类别不变，`staging cleanup uncertain` 表示可能残留暂存文件。若收到 `[IoError] atomic replacement committed; close failed`，替换已发生，请先核对实际存档，勿直接重试。以上不保证掉电恢复或并发改动路径时的安全。见[定向验收范围](../openspec/changes/commit-win64-atomic-text/validation.md)。

有界读取返回 `BoundedByteRead`（`ok: bool`、`kind: string`、`path: string`、`data: bytes`）。当前仅支持 Windows VM 和默认 Win64 MSVC 原生后端。它先查读权限，再检查预算；对有效路径还须有遍历权限。同一打开的普通文件最多读取预算内字节，并用最多一个额外字节区分恰好 EOF 和超限。超限返回 `LimitExceeded`，超出 0–1,048,576 的参数返回 `InvalidLimit`；失败没有部分数据。Win64 使用宽字符路径；不提供文件快照或网络文件系统保证。原来的 `read_byte_buf` 不受影响。

`Sys.FsWriteByteBufAtomic` 与 `fs.write_byte_buf_atomic` 复用同一个文件提交点、写权限和路径检查，但只接受自有 `bytes`，不接收视图或原始指针。按显式长度原样写入，含 NUL 或高位字节也不会转换，空缓冲会提交为零长度文件。拒绝写入不会截断旧内容；沿用上文暂存、提交后错误及并发/掉电范围限制。以上先验收普通 VM 与 Windows x64 默认自链接。

### 流式

| 类型 / 函数 | 说明 |
|---|---|
| `open_reader(path) -> Reader` | 打开只读流 |
| `open_writer(path) -> Writer` | 打开截断写流 |
| `open_append(path) -> Writer` | 打开追加写流 |
| `Reader.read_chunk(max: int64) -> string` | 请求大小限制为 1 至 1,048,576 字节，非正数按 1 字节请求；`is_eof()` 标记流结束 |
| `Reader.close() -> void` | 关闭 reader |
| `Writer.write_chunk(data: string) -> int64` | 写一块，返回字节数 |
| `Writer.close() -> void` | 关闭 writer |

**句柄的有效期。** `fs` 和 `io` 指向同一批流。别名共享游标，任一别名关闭后，其余别名不能继续使用；再打开相同路径也不会恢复旧句柄。不要保存、计算句柄值，或把它当成操作系统句柄。错误类别的释放（例如对流解锁）和重复关闭不起作用。对关闭的流或锁读写、定位，对读流写空串，对写流或追加流读取，均由 `Sys.Fs*` 返回 `InvalidPath`。

Windows x64 自链接程序中，读流、写流、追加流和锁共用 64 个槽。按顺序使用时，槽满或正整数标识耗尽会在打开前返回 `IoError`，不会因此创建或截断文件。关闭可腾出槽位，失败的系统打开也不占槽；这不是 VM 的并存上限。见[定向用例](../crates/wang-cli/tests/win64_fs_handles.rs)。不保证多线程并发访问此表。

### 元数据

| 函数 | 签名 | 说明 |
|---|---|---|
| `stat` | `(path: string, follow: bool) -> json` | 元数据；`follow=true` 解析 symlink |
| `lstat` | `(path: string) -> json` | 不跟随 symlink，报告链接本身 |
| `exists` | `(path: string) -> bool` | 路径是否存在 |

`stat` / `lstat` 值字段：`size`（`int64`）、`is_file`、`is_dir`、`is_symlink`、`modified`（epoch 毫秒 `int64`）、`permissions`（Unix mode 位；Windows 映射为 `0o444` / `0o644`）。

### 目录与条目

| 函数 | 签名 | 说明 |
|---|---|---|
| `mkdir` | `(path: string) -> void` | 建单级目录 |
| `mkdir_all` | `(path: string) -> void` | 递归建目录 |
| `remove` | `(path: string) -> void` | 删除文件、空目录或链接本身 |
| `remove_all` | `(path: string) -> void` | 即使授权删除，也拒绝沙箱根及其别名；只对根内真实子目录递归；链接叶子仅删除链接本身，不遍历目标 |
| `rename` | `(from: string, to: string) -> void` | 重命名 / 覆盖目标 |
| `copy` | `(from: string, to: string) -> void` | 复制文件 |
| `walk` | `(path: string) -> List<string>` | 递归列出相对路径，目录内按名排序 |
| `temp_dir` | `(prefix: string) -> string` | 在沙箱 `.wang-tmp` 下建唯一目录 |
| `create_temp` | `(prefix: string) -> string` | 在沙箱 `.wang-tmp` 下建唯一空文件 |
| `symlink` | `(target: string, link: string) -> void` | 建 symlink；目标校验仍受沙箱约束 |

**清单顺序。** `fs.walk("assets")` 不列出根本身。每层兄弟名按 UTF-8 字节区分大小写排序，先列目录和它的全部子项，再列下一个兄弟。例如 `a`、`a/child`、`a/next`、`a.txt`、`b`，不是把所有拼接路径一起按字节排。空目录成功返回空表；不存在的目录由 `Sys.FsWalk` 返回 `NotFound`。要自行处理错误请直接检查该信封，`fs.walk` 遇错会抛出运行时错误。

Windows x64 自链接程序从已检查的 UTF-8 根转换为宽字符路径。对该根下普通、静止的目录，枚举的合法 Unicode 子名按原文输出，不合并组合字符，不进入目录重解析点。能列出某个子名，不表示其它文件操作一定能按该名字打开它。Win64 清单上限为 1,048,576 项、相对名合计 64 MiB（UTF-8，含分隔符，不含终止符）；超出返回 `IoError`。内部路径最多 1,024 个 UTF-16 代码单元（含终止符和查询所需的通配后缀），超出或子名转换失败返回 `InvalidPath`；系统可能更早拒绝。出错不交付部分清单。不是并发快照，不改变删除逻辑。[定向验收范围](../openspec/changes/enumerate-win64-walk-components/validation.md)。

### 锁

| 函数 | 签名 | 说明 |
|---|---|---|
| `lock_exclusive` | `(path: string) -> int64` | 独占锁句柄 |
| `unlock` | `(handle: int64) -> void` | 释放锁 |

**Windows local lock files.** Use a dedicated companion file for a settings or asset update. `lock_exclusive` opens or creates a plain local file without changing any existing bytes, and returns without waiting. An incompatible open returns `AlreadyExists` (the original input path remains in the `Sys.FsLockExclusive` error envelope). A lease excludes other writers, rename and deletion of that lock file while the token is held; share-compatible readers are allowed. `unlock` closes the token only and leaves the file on disk so another writer can acquire the same name. Do not try to remove a lock file as part of release. The lock does not protect an unrelated asset unless all writers use the same companion.

The existing write grant, sandbox checks and native path projection still apply. This contract covers an ordinary local file in a stable sandbox directory, not device, stream, UNC or redirected paths, directory-rename races, or byte-range locking.

**POSIX 跨进程锁。** Linux/macOS 的 `lock_exclusive` 打开/创建伴随锁文件（不截断已有内容）并用 `flock(LOCK_EX | LOCK_NB)` 建立 open-file-description 独占租约；第二个进程或第二句柄冲突返回 `AlreadyExists`，`unlock`/关闭释放租约且保留锁文件。它同样只保护共用同一伴随文件的写入者，不是字节范围锁或跨宿主 VFS 的锁协议（Web/引擎由宿主桥接或 profile 屏蔽）。VM 与 native AOT 的同进程/跨进程场景由 `crates/wang-cli/tests/fs_cross_process_lock.rs` 与 `Fs.test.wang` 覆盖。

## 能力矩阵（解释器，其他后端另列）

| 能力 | Windows | Linux | macOS | 沙箱语义 |
|---|---|---|---|---|
| 路径规范化 / 拼接 / 绝对判定 | ✅ | ✅ | ✅ | 词法 containment；剥离 `\\?\` |
| 读文本 / 读字节 | ✅ | ✅ | ✅ | 读令牌；realpath 二次校验 |
| 写文本 / 写字节 / 追加 | ✅ | ✅ | ✅ | 写令牌；目标祖先链校验 |
| 原子写（临时文件 + rename） | ✅ | ✅ | ✅ | rename 覆盖已存在目标；临时文件同目录 |
| 流式 reader / writer | ✅ | ✅ | ✅ | 句柄进程内登记；关闭即释放 |
| `stat` / `lstat` / `exists` | ✅ | ✅ | ✅ | 默认 lstat 语义；跟随需显式 `follow: true` |
| 建目录 / 递归建目录 | ✅ | ✅ | ✅ | 写令牌 |
| 删除 / 递归删除 | ✅ | ✅ | ✅ | 删令牌（默认撤销） |
| 重命名 / 复制 | ✅ | ✅ | ✅ | 写令牌；两端均过 containment |
| `walk` 递归遍历 | ✅ | ✅ | ✅ | 遍历令牌；只列沙箱内条目 |
| 临时目录 / 临时文件 | ✅ | ✅ | ✅ | 落在沙箱 `.wang-tmp` 下 |
| symlink 创建 / 识别 | ✅ | ✅ | ✅ | 不跟随；跟随解析逃逸判 `SandboxViolation` |
| 独占锁 | ✅ | ✅ | ✅ | Windows 共享模式锁；Linux/macOS `flock` 跨进程独占；Web 通过宿主桥接/屏蔽 |
| 宿主 VFS 注入 | ✅ | ✅ | ✅ | Rust 宿主 `Host::sys_fs_bridge`；Wasm 内存 VFS/宿主桥接；未注入默认本机沙箱 |
| Wasm 运行时 | bridged/masked | bridged/masked | bridged/masked | 内存 VFS / 宿主桥接；不支持操作返回 `Unsupported` 或按 profile 屏蔽 |

## 示例

```wang
import fs;

fn main() {
    fs.write_text("notes.txt", "hello wang");
    let text = fs.read_text("notes.txt");
    Io.Println(text);

    let entries = fs.walk(".");
    var i: int64 = 0;
    while (i < entries.len()) {
        Io.Println(entries.get(i as int32));
        i += 1;
    }
}
```

## Windows x64 原生 AOT：包缓存与子进程

`import fs;` 里的 `fs.exists(path)` 与内置函数 `Fs.Exists(path)` 不同。前者通过 `Sys.FsExists` 使用上述沙箱和读权限；后者与解释器的 `Path::exists` 一样，直接按进程路径检查文件和目录，返回布尔值，不解包 JSON。原生实现使用 UTF-16 路径，遇到重解析点时跟随目标；缺失、不可访问或含 NUL 的路径返回 `false`。不要用后者进行权限判断。

`import os;` 的 `os.exec(program, argv, cwd)` 调用 `Sys.Exec`，返回 `{code, stdout, stderr}`，不是文件操作信封。原生 AOT 用 `CreateProcessW` 启动受信任的可执行文件，不拼接 shell 脚本。空工作目录表示继承；参数按 Windows CRT 规则转义，可包含空参数、空格、引号与尾随反斜线。子进程标准输入接 NUL，标准输出和错误分别读入 UTF-8 字符串；非零退出码照实返回。启动失败时 `code = -1` 且 `stderr` 含诊断，具体措辞可能不同于解释器。

这个原生分支不支持直接执行 `.bat` / `.cmd`，拒绝内嵌 NUL 和过长命令行。每条输出流限制为 16 MiB；超限继续排空管道，最终显式返回 `-1`，不将截断数据当作成功。没有超时机制。子进程和 `Fs.Exists` 不受 `fs` 能力令牌约束，仅适合可信本地工具。此处不承诺其他平台或 Wasm 行为。

Windows x64 的 [子进程回归](../crates/wang-cli/tests/windows_child_console.rs) 在 VM 和默认 Cranelift PE 中调用同一段 `os.exec`，启动仓库自带的 x64 控制台子程序。测试核对子程序没有可见控制台窗口（允许系统创建的后台控制台句柄）、标准输入为 NUL、输出和错误各有管道，以及参数、工作目录和非零退出码。它不是对桌面是否闪过窗口、Wang GUI 或 BlackEngine 启动的观察。

## 回归

```powershell
.\target\debug\wang.exe test crates\wang-core\stdlib\tests\Fs.test.wang -j 4
.\target\debug\wang.exe test tests\NativeFs.test.wang -j 1
.\target\debug\wang.exe test tests\NativeFs.test.wang --native -j 1
```

## 多个解释器 VM 的权限生命周期

每次新建原生解释器根 VM 时独立创建 read、write、traverse 三项默认授权，delete 关闭。热重载保持授权。该 VM 的任务与协程在自己的调度器内共享这一组令牌，任何一方授权或撤销对同组后续调用生效；并行测试和其他根 VM 互不修改授权。未知令牌不产生部分修改。

此处只隔离令牌，不把同一进程中的 VM 当成隔离不可信代码的安全边界。文件句柄注册表、根路径配置、咨询锁和进程环境并未随令牌拆分；不影响独立 AOT 游戏进程或 Wasm。用 `cargo test -p wang-core --test fs_grants` 复验。

## 文件接口的验收范围

- [sandbox_fs.rs](../crates/wang-cli/tests/sandbox_fs.rs) 在临时根目录分别运行源码和归档，核对文件内容、权限错误、路径越界、链接和临时文件清理；另以原生程序检查递归删除沙箱根时不触及子文件。Windows 缺乏创建链接权限时，未执行分支不算通过。
- [cli_tools.rs](../crates/wang-cli/tests/cli_tools.rs) 的 `build_defaults_and_explicit_native_produce_cranelift_apps` 对照 VM、归档和 Cranelift：同目录原子替换、切换工作目录后仍从固定根读取、撤销读取权限、拒绝越界、标准流及退出码。新增检查待集中验收。
- 不要由源码和归档通过推断原生沙箱等价。[POSIX 运行时](../crates/wang-aot/src/posix_fs.inc) 读取 `WANG_SANDBOX`；[Windows x64 自链接运行时](../crates/wang-aot/src/runtime_types.c) 使用 `GetCurrentDirectoryW` 固定首次访问时的工作目录。后者不使用这个环境变量，非 ASCII 路径及错误细节要单独验证。

## 命令行参数

`os.args()` 不含可执行文件名。以下 PowerShell 7 示例要求两次都输出 `argv ok`，覆盖带空格的参数和空参数：

```powershell
wang run tests/NativeArgs.wang -- 3306 'a b' ''
wang build tests/NativeArgs.wang --no-plugins -o build/args
$exe = if ($IsWindows) { './build/args/native_args.exe' } else { './build/args/native_args' }
& $exe 3306 'a b' ''
```
