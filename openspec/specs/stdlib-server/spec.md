# stdlib-server — 线程化 TCP 服务 + 二进制 RPC

## Purpose

> 范围：`server` 内置包的生命周期、并发模型、帧 RPC、超时/取消、优雅关闭，以及集群三原语的接口冻结。
> 不含：集群组网实现（发现 / 心跳 / 成员变更协议）、就绪多路复用、真异步调度器。
> 实现：`crates/wang-core/src/server.rs`、`crates/wang-core/src/builtins.rs`（`sys.server_*` / `sys.cluster_*` 分派）、`crates/wang-core/stdlib/Server.wang`；检查器签名见 `checker.rs`。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| S1-lifecycle | `bind` / `start` / `shutdown` / `count` / `addr` 句柄模型 | [implemented] 解释器 |
| S2-concurrency | acceptor OS 线程 + 每连接 worker OS 线程 | [implemented]（完整契约；事件循环为性能优化路线） |
| S3-frame-rpc | 长度前缀二进制帧，`echo` / `add` 方法，byte[] 直出直读 | [implemented]（VM 与 Windows x64 / Linux x86_64 / macOS arm64 native） |
| S4-shutdown | 停止接受 → 排空（带超时）→ 强关，返回关闭耗时 µs | [implemented] |
| S5-timeout-cancel | 读超时沿用 `Net.SetTimeout`；worker 随连接退出 | [implemented] |
| S6-async | 语言无调度器；`async fn` / `await` 同步求值 | 现状冻结，不得假装真调度器 |
| S7-wasm-host | Web/引擎目标经宿主桥接或 profile 屏蔽 | [implemented]（见平台能力矩阵） |

---

## Requirements

### Requirement: S1-lifecycle — 服务句柄模型 [implemented] 解释器

服务句柄 MUST 以 `i64` 暴露；底层 `ServerRegistry` 用 `HashMap<i64, Arc<Mutex<ServerInner>>>` 保管，编号从 1 递增。

#### Scenario: S1-lifecycle 场景
- **Given** 解释器执行 `let srv = server.bind("127.0.0.1:0")`，**When** 求值，**Then** `srv` 为正整数句柄，`server.addr(srv)` 返回 `127.0.0.1:port`。
- **Given** 对未知句柄调用 `server.count(9999)`，**When** 求值，**Then** 返回错误信封，不含崩溃栈。

**S1-lifecycle 约束与验证依据**

| 函数 | 参数 | 返回 |
|---|---|---|
| `server.bind` | `addr: string` | 服务端句柄 `int64` |
| `server.start` | `handle: int64, mode: string` | `void` |
| `server.shutdown` | `handle: int64, drain_ms: int64` | 关闭耗时 µs `int64` |
| `server.count` | `handle: int64` | 在途连接数 `int64` |
| `server.addr` | `handle: int64` | 绑定本地地址 `string` |
| `server.failures` | `handle: int64` | OS 拒绝派生 worker 线程次数 `int64` |

- 依据：`server.rs::ServerRegistry`、`builtins.rs::sys.server_*` 分派臂、`checker.rs` 签名。
- 约束 1：未知句柄、重复 `start`、绑定失败 MUST 转成 `sys_err_value` 信封（`kind` / `message` / `path`），不 panic。
- 约束 2：`mode` 当前仅识别 `echo`（默认）与 `add`；未识别模式按 `echo` 回显处理（向后兼容），不报错。

### Requirement: S2-concurrency — 线程模型 [implemented]

当前服务端 MUST 由接收线程分派连接，每条连接由独立工作线程处理。

#### Scenario: 接受新连接

- **WHEN** 接受新连接
- **THEN** 由独立 worker 处理。

**S2-concurrency 约束与验证依据**

- 依据：`server.rs` acceptor 线程 + `thread::spawn` 每连接 worker。
- 约束 1：`start` 起一个 acceptor 线程 `accept`；每成功接受一条连接，登记到 `ServerInner.conns` 并为该连接起独立 worker 线程（`thread::Builder::spawn`，OS 拒绝派生时计入 `failures` 并移除该连接，不 panic）。
- 约束 2：worker 线程数随连接数线性增长；acceptor + 每连接 worker 是当前完整并发契约。epoll / IOCP / kqueue 就绪多路复用是后续性能优化，不是 API 缺口；超大 fan-out 通过引擎宿主桥接或 profile 屏蔽。
- 约束 3：解释器 worker Vm 各自持有独立 `NetRegistry`，socket 句柄不能跨 Vm 共享；并发服务循环因此落在 Rust 后端，Wang 代码层不自行 fan-out 连接。
- 实测（debug 构建，本机回环，`docs/server.md` 压测小节）：2000 连接 / 30 s 0 丢失、峰值 RSS 82.25 MB（约 2009 线程）；10000 连接 / 60 s 0 丢失、0 错误、峰值 RSS 350.07 MB。万级线程为当前模型上限边界。

### Requirement: S3-frame-rpc — 二进制帧 RPC [implemented]

二进制 RPC 帧 MUST 使用四字节小端长度前缀，随后直接传输有效载荷。

#### Scenario: S3-frame-rpc 场景
- **Given** `echo` 服务，客户端 `call(b"hello-wang")`，**When** 收到回包，**Then** 长度 10，逐字节一致。
- **Given** `add` 服务，`pack_i64(40, 2)` 后调用，**When** 解包回包，**Then** 结果为 42。

**S3-frame-rpc 约束与验证依据**

线格式：`frame = u32 LE payload_len | payload`；禁止 JSON 中转。

| 函数 | 参数 | 返回 |
|---|---|---|
| `server.frame` | `payload: byte[]` | 帧 `byte[]` |
| `server.frame_len` | `header: byte[]` | 长度 `int64`（短头 `-1`） |
| `server.pack_i64` | `a: int64, b: int64` | 16 字节 i64 LE 对 `byte[]` |
| `server.unpack_i64` | `reply: byte[]` | i64 LE `int64`（短缓冲 `0`） |

内置方法（`mode`）：

- `echo`：回包 = 请求 payload 原样。
- `add`：入参 16 字节（两 i64 LE），回包 8 字节（和的 i64 LE）。

- 约束 1（零拷贝）：帧收发复用 `Net.TcpSendBytes` / `Net.TcpRecvInto`；通路内 MUST NOT 产生中间 `String`。`frame`/`pack_i64` 产出的 `byte[]` 是显式打包缓冲，不属于字符串中转。
- 约束 2（帧完整性）：worker 内 `read_exact` 收满 4 字节头再收满 payload；EOF / 重置 / 写失败即断开该连接，不向其它连接传播错误。
- 约束 3（AOT 边界）：Windows x64、Linux x86_64 与 macOS arm64 Cranelift/VM 已接入帧与服务生命周期并通过 `Server.test.wang`（VM/native 10/10）；其它目标按平台能力矩阵桥接或屏蔽。

回归证据：

- Wang 用例：`crates/wang-core/stdlib/tests/Server.test.wang`（echo 回显、add 参数调用 40+2=42）。
- 示例：`examples/ServerEcho.wang`、`examples/ServerRpc.wang`。

### Requirement: S4-shutdown — 优雅关闭 [implemented]

`shutdown(handle, drain_ms)` 顺序 MUST 为：

1. 置 `stopping`，关闭监听，停止接受新连接；
2. 等待在途连接排空（上限 `drain_ms`）；
3. 超时后打断剩余连接并等待 worker 注销；
4. 返回经过墙钟时间（µs）。

- 约束 1：`drain_ms <= 0` 表示不等待，直接强关。
- 约束 2：`ServerRegistry` `Drop` 置 `stopping` 并清空残留连接；进程退出时未显式关闭的服务由析构 + OS 回收。
- 约束 3：关闭耗时以 µs 返回；空闲排空为亚毫秒量级，实测数字记入 `docs/server.md`。

#### Scenario: 请求关闭服务器

- **WHEN** 请求关闭服务器
- **THEN** 先停止接收新连接。

### Requirement: S5-timeout-cancel — 超时与取消 [implemented]

本项 MUST 遵守以下行为与支持边界：

- 约束 1：`Net.SetTimeout(handle, ms)` 只对持有的流或 UDP 句柄生效，不设置另一端私有 worker 的请求期限。
- 约束 2：既有 `Task.Cancel` / `token.cancel` 在 sleep / 通道阻塞点协作返回；生成代码 MUST 清理局部所有权句柄并由任务入口释放捕获的 Arc；server worker 随连接关闭退出，不承诺按请求粒度的在线取消（不属于本包契约）。
- 约束 3：连接关闭即 worker 退出；不提供服务端主动踢除单连接的 API。

#### Scenario: 设置连接超时

- **WHEN** 设置连接超时
- **THEN** 阻塞读受同一超时约束。

### Requirement: S6-async — 异步语义现状冻结

- 约束：语言当前**无异步调度器**；`async fn` / `await` 同步求值，无协程就绪队列、无线程切换。本包不引入调度器。文档 MUST 写明"当前无异步调度器"，MUST NOT 把线程模型描述成协程调度。

#### Scenario: 执行 await

- **WHEN** 执行 await
- **THEN** 同步求值，不启动调度器。

### Requirement: S7-wasm-host — 平台边界 [implemented]

本项 MUST 遵守以下行为与支持边界：

- wasm32：`sys.server_*` 整组返回 `` `<name>` is not available in the WebAssembly runtime ``；Web/引擎目标按 [平台能力矩阵](../../docs/platform-capabilities.md) 通过宿主桥接或 profile 屏蔽。
- native AOT：见 S3 与 S9；禁止静默回退解释器。
- 集群发现/心跳/成员变更不属于本包；不提供 `cluster.*` 内置契约。

#### Scenario: WebAssembly 访问服务原语

- **WHEN** WebAssembly 访问服务原语
- **THEN** 返回不可用错误或由宿主桥接接管。

#### Scenario: 宿主屏蔽服务模块

- **WHEN** Web 目标 profile 禁用 `server`
- **THEN** 编译/装载期显式拒绝，不静默回退本机 TCP。

### Requirement: S9-loopback — 可靠 RPC 回环
解释器和 Windows x64 native SHALL 支持完整帧读写、echo 和二进制 add，按补码回绕求和；单帧上限 16 MiB。停止服务 MUST 退出 accept 循环并在排空期限后断开未完成连接。

#### Scenario: 分段和重用
- **WHEN** 复用连接发送多条请求，或客户端在关闭时保持空闲
- **THEN** 帧之间不串包，关闭后不再保留监听器和活动连接。

### Requirement: S10-codec — 帧编码独立于传输
Windows 与 Linux native MUST 在不需要 RPC 服务端或套接字的情况下实现相同的小端帧编码、长度读取、int64 对打包和首整数读取。Linux hosted 链接仅调用编解码的程序时不得引入监听或连接依赖。

#### Scenario: 字节往返
- **WHEN** 打包负数、空帧、含零字节的负载并读取短帧
- **THEN** 字节与解释器一致，短帧长度为 -1，短整数读取为 0。

### Requirement: S11-hosted — Linux musl 原生 RPC
Linux hosted native MUST 使用独立接收线程及每连接工作线程，支持跨读分片的帧、多帧复用、echo、补码回绕 add、并发连接与单调时钟限时排空。空请求、超限和截断必须关闭对应连接，不能终止服务进程。

#### Scenario: 存在半帧连接时关闭
- **WHEN** 一条连接只发送部分帧头，另一连接完成请求，随后以有界预算关闭服务
- **THEN** 完整请求先得到正确响应，超时后半帧连接被释放，活动数归零，监听端口可重新绑定。

### Requirement: S12-interruption — 关闭不依赖对端继续发送
Windows 和 Linux 解释器及原生服务 MUST 在排空期限届满时打断阻塞的工作线程，完成注销后才返回；不能要求客户端先关闭。等待请求分片期间不得因内部轮询超时而截断有效帧。

#### Scenario: Windows 半帧断开
- **WHEN** 保持两个连接，一个只发出下一帧的单字节头，服务端发起限时关闭
- **THEN** 无需客户端进一步写入或关闭即返回，活动连接数为零。

### Requirement: S13-wang-wire — Wang 负责帧与参数

server 的公开编解码入口和 RpcClient 的长度读写 MUST 使用 Wang 的 binary / framing，不调用 Sys.ServerFrame、Sys.ServerFrameLen、Sys.ServerPackI64 或 Sys.ServerUnpackI64。保留已有宿主原语供直接调用者使用。客户端发送大帧时 MUST 直接使用原始负载缓冲，先写完整头再写载荷，不能分配第二份等长请求。单连接按请求顺序使用，不承诺并发复用。

#### Scenario: 分开验证裁剪与宿主兼容性
- **WHEN** Windows x64 或 Linux x86_64 musl native 分别构建仅用 server 编解码、直接使用 Sys 帧原语和完整 RPC 的程序
- **THEN** 只有直接调用 Sys 帧原语者保留 wang_frame_codec，只有 RPC 服务使用网络及服务入口；四个公开编解码函数的返回值与既有协议一致。

### Requirement: S14-rpc-admission — 单次请求与响应预算

`RpcClient.call_limited(payload, max_reply_bytes)` MUST 在发送前依次检查已关闭、响应预算不在 0 至 16777216、请求大小不在 1 至 16777216，分别返回 `closed`、`invalid_limit`、`invalid_request_size`。参数错误未发送请求，原连接可重试。成功的 RpcReply 含 ok=true、空 code、完整 payload 及回复字节数 length。空回复合法。失败时 ok=false、payload 为空，length 是已知的响应头长度字段值，未收齐头时为 -1。

#### Scenario: 参数更正后复用连接

- **WHEN** 对同一客户端依次传入负预算、空请求及预算恰等于正常响应字节数的合法请求
- **THEN** 前两次不发送数据，第三次返回完整响应；预算只限制回复，不限制原协议范围内的请求大小。

### Requirement: S15-rpc-cleanup — 不能恢复帧边界时关闭

收齐头后 MUST 在分配响应载荷前检查预算。超出时立即关闭客户端并返回 `reply_too_large`，不得把剩余响应误当成下一帧。正常 EOF 导致头或载荷不完整时，分别关闭并返回 `truncated_header` 或 `truncated_reply`。通过同一 RpcClient 及其别名重复 close 必须无害，is_closed 反映封装的关闭状态。原 call 保留成功输出和原有帧错误诊断；不改变 Net.Close 原语或把宿主 I/O 异常伪装为协议状态，不自动重放。

#### Scenario: 正常回复超过调用方预算

- **WHEN** echo 收到四字节请求，调用方只允许三字节回复
- **THEN** 返回 reply_too_large、length=4 及空载荷；原客户端后续调用报告已关闭，其它连接仍可正常使用。

#### Scenario: 对端提前结束

- **WHEN** 正常回显请求中，对端只写出部分头或写完头但未写完整个载荷便正常关闭
- **THEN** 不能交付部分载荷，原客户端不可继续收发，重复关闭不再触碰底层句柄。
