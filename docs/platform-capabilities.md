# 跨平台模块能力矩阵与宿主桥接

本文定义 Wang 在游戏引擎/多端（参考团结引擎/Unity 的 WebGL、移动端与桌面端模型）上的标准库可用性边界：**能被支持、显式屏蔽（mask）或宿主桥接（bridge）**，不允许静默不可用或伪装支持。它是 1.0.5 标准库全量非 `partial` 发布门禁的一部分。

## 1. 三种模式

| 模式 | 含义 | 机制 |
|---|---|---|
| `native` | 目标平台直接提供实现 | VM / Cranelift AOT / WBC 正常执行；能力令牌与沙箱规则不变 |
| `bridged` | 目标平台由宿主提供实现（如 Web JS/jslib、Unity 引擎宿主） | 宿主注册桥接回调；未注册桥接或操作不支持时返回明确 `Unsupported`/错误，不静默回退 |
| `masked` | 该目标不承诺该模块/操作 | 构建期或装载期显式拒绝（`[modules]` profile/allow/deny、`allowed_modules`、WBC capability 准入）；错误可定位，不生成或执行半支持代码 |

模块整体可由 `wang.toml [modules]` 的 profile/allow/deny 裁剪（或宿主 `allowed_modules`、`wang_host_run_with_policy`），模块内部不可用的单个能力由宿主桥接层或运行时显式 `Unsupported` 返回。游戏引擎应从“目标 profile”选择允许模块，而不是等运行时失败。

## 2. 内置标准库目标归属（按包）

| 包组 | 包 | native桌面/移动 | Web/Wasm | 说明/桥接 |
|---|---|---|---|---|
| 纯计算/数据 | `baseenc`, `bigint`, `binary`, `binary_float`, `checksum`, `csvbytes`, `csvstream`, `decimal`, `framing`, `heap`, `jsonwire`, `minstd`, `ticktrace`, `timer`, `utf8`, `uri`, `zlib`, `soa`, `soa_float` | `native` | `native`（随 Wasm 解释器/模块提供） | 不依赖 OS 能力；以纯 Wang/内置原语实现 |
| 游戏常用 | `hit2d`, `png`, `png_compressed`, `wav`, `stopwatch`, `flags`, `cli`（终端能力在 Web/编辑器经宿主输出桥接）, `datetime`, `cron`, `yamlconfig`, `os`（部分能力） | 视包逐项 | 逐项 | 纯计算部分 native；终端/时间/环境通过宿主桥接或显式 mask |
| 文件系统 | `fs` | `native`；POSIX/Windows 均支持跨进程锁 | `bridged`：宿主提供虚拟 FS（写入沙箱/持久存储桥接） | 未注入桥接时按 `Unsupported` 显式拒绝；虚拟键/资源键不冒充真实文件；见 `docs/fs.md` |
| 流 I/O | `io` | `native` | `bridged`（经同一 FS 桥接） | 句柄/流、scatter/gather 与 watch 语义与 `fs` 共用桥接后端；不支持的操作显式 `Unsupported` |
| 进程/环境 | `os` | `native`（`exec` 在无进程能力目标或 Wasm 上 `masked`） | `masked`（进程/环境默认屏蔽，环境参数可由宿主注入受控值） | `locale` 系统 API 与宿主注入须区分；`os.exit` 仅 CLI/宿主明确允许时可用 |
| 同步/并发 | `sync`, `io` 任务包装 | `native` | 单线程协作/受限模型 | 目标若无线程能力，Wasm 使用单线程协作语义并显式说明 |
| 网络/服务 | `server`（及 `http`/WebSocket 宿主入口） | `native`（TCP 回环/线程或事件循环实现） | `masked` 或 `bridged`（浏览器用 WebSocket/fetch 桥接；不能直接开 TCP 服务端） | Web 上 `server.*` 需宿主桥接或显式屏蔽；`Net.*` 在 wasm 返回明确不可用 |
| 日志 | `logging` 内存/控制台 sink | `native` | `bridged`（宿主控制台/输出）；文件 sink `masked` | 文件滚动日志在 Web 不可用，应在目标 profile 中裁剪 |
| 类型/反射/元数据 | 注解、`reflect.*`、`stable-symbols`、schema 身份 | `native` | `native`（数据侧） | 跨 ABI 边界仍按既有校验 |

> 具体到每个函数的可用性以对应 `docs/<pkg>.md` 的矩阵和可执行拒绝用例为准；跨平台构建以目标 profile/宿主策略为准，不依赖运行时“碰运气”。

## 3. 屏蔽与桥接的执行点

1. **编译/打包期**：`wang.toml [modules]` 的 `allow`/`deny` 与 `--profile`；AOT 裁剪不生成被禁模块；WBC section 9/10/11/12 记录 required capabilities、profile 策略快照与静态路径，安装前准入拒绝。
2. **宿主装载期**：VM `allowed_modules`、`wang-host` `HostPolicy`/`with_modules`、`wang-embed` 的 `allowed_modules`/`allow_ffi`/`allow_native_pointer`/`allowed_paths`；宿主必须显式注入桥接实现，未注入时返回 `Unsupported`。
3. **模块调用期**：对当前目标不支持的操作返回稳定错误类别（`Unsupported`/`PermissionDenied`/`SandboxViolation`），绝不静默改用本机文件/网络或吞掉错误。
4. **游戏引擎参考（Unity/团结引擎类比）**：WebGL 构建用 `.jslib`/JS 桥接 IndexedDB/虚拟 FS、网络与输入；进程、原生 DLL、文件监听、服务端监听器在 Web profile 中 mask；桌面/移动用 native 实现或移动 SDK 桥接。`wang-wasm` 的宿主入口提供 JS/引擎侧桥接点，宿主负责实际后端，Wang 代码保持同一 API 与显式错误。

## 4. 标准库非 partial 收口清单（发布门禁）

所有 34 个 `libraries/libraries.json` 内置包已从 `partial` 收口为 `implemented`；逐项审计与证据见 `docs/change-records.md` §5。收口内容：

| 包 | 已收口内容 | 验收证据 |
|---|---|---|
| `fs` | POSIX `flock` 跨进程独占锁（VM + AOT）、Windows 共享模式锁、`Host::sys_fs_bridge` 宿主 VFS 注入、Web 桥接/屏蔽矩阵 | `crates/wang-cli/tests/fs_cross_process_lock.rs`（VM+native 路径）、`crates/wang-core/tests/host_vfs_bridge.rs`、`crates/wang-core/stdlib/tests/Fs.test.wang` VM/native 22/22 |
| `io` | `r`/`w`/`a` 模式（`rw` 显式拒绝）、有序 gather/scatter、原始字节 Handle façade 边界、同步 `async_*` 别名、调用方驱动 watch 轮询 | `Io.test.wang` VM/native 12/12、`docs/io.md` 契约 |
| `os` | 环境/参数/时钟/stdio 全平台，locale 明确为宿主/环境注入契约，native `exec` 与 Web masks | `Os.test.wang` VM/native 12/12、`docs/os.md` |
| `server` | 线程化 acceptor+worker 完整契约、RPC 帧/限流/关闭与本地错误、Web 桥接/屏蔽矩阵 | `Server.test.wang` VM/native 10/10；Windows x64/Linux x86_64/macOS arm64 审计 |

全量审计命令（2026-12-26 本机 macOS arm64，Kiri/Linux 由 `verify-kiri.ps1` 另验）：

- `wang test crates/wang-core/stdlib/tests --strict -q -j 4` → 4326 passed, 1 skipped, 0 failed
- `wang test crates/wang-core/stdlib/tests --native --strict -q -j 4` → 4326 passed, 0 failed, 0 unsupported（67 files）
