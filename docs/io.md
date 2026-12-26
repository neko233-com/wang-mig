# io — 句柄/流 IO 门面

> Windows x64 Cranelift 已接入 `Sys.FsSeek`，文件句柄往返测试通过。包函数和 `Io.*` 内建不等价，后者需按操作核验。

`io` 是内置官方包，`import io;` 不需要 `wang.toml` 依赖。它叠在沙箱化 `fs` 包所用的同一套 `sys.*` 原语之上，提供句柄/流式 API、整文件读写、有序 gather/scatter 辅助与调用方驱动的轮询 watch 原语。

## 与 `fs` 的关系（不允许两套语义）

> 命名提示：`import io;` 引入本包后，若同一文件还要用内置 stdio（`Io.Println` / `Io.Print` / `Io.ReadLine` 等），请用包别名避免遮蔽：`import io as iof;`，包调用写 `iof.open(...)`，stdio 仍写 `Io.Println(...)`。

| 层 | 位置 | 职责 |
|---|---|---|
| 低层原语 | `sys.fs_*`（`crates/wang-core/src/builtins.rs`） | 路径规范化、containment 校验、能力令牌、句柄表、实际 syscall；返回 JSON 错误信封 |
| 沙箱文件系统包 | `fs`（`crates/wang-core/stdlib/Fs.wang`，文档 [`fs.md`](./fs.md)） | 目录/元数据/遍历/原子写/能力令牌的 Wang 层封装 |
| 流门面包 | `io`（本包，`crates/wang-core/stdlib/Io.wang`） | 句柄 open/read/write/seek/close、整文件读写、gather/scatter、watch 快照 |

- `io` 不做第二套沙箱：每个调用仍走 `sys.*` 信封，继承 `fs` 的 `SandboxViolation` / `PermissionDenied` / `NotFound` 分类。
- 需要目录遍历、元数据、原子写、能力令牌时用 `fs`；需要持有句柄做流式读写/随机定位时用 `io`。
- 二进制负载沿用 `fs` 约定：字符串承载 UTF-8 文本；原始字节用小写 hex（`crypto.hex_*` / `fs.read_bytes`），语言暂无 bytes 类型。

## API

### 句柄

| 类型 / 函数 | 签名 | 说明 |
|---|---|---|
| `open` | `(path: string, mode: string) -> Handle` | `mode`：`r` 读、`w` 截断写、`a` 追加；其它模式含 `rw` 显式报错 |
| `Handle.read` | `(max: int64) -> string` | 请求上限限制到 1 至 1,048,576 字节（含边界）；`max <= 0` 按 1 字节请求；EOF 返回空串 |
| `Handle.write` | `(data: string) -> int64` | 写一段，返回字节数 |
| `Handle.seek` | `(offset: int64, whence: int64) -> int64` | 定位；`whence` 0=起点、1=当前、2=末尾；返回新位置 |
| `Handle.close` | `() -> void` | 关闭句柄 |
| `read` | `(handle: Handle, max: int64) -> string` | 句柄方法的自由函数形式 |
| `write` | `(handle: Handle, data: string) -> int64` | 同上 |
| `seek` | `(handle: Handle, offset: int64, whence: int64) -> int64` | 同上 |
| `close` | `(handle: Handle) -> void` | 同上 |

### 整文件

| 函数 | 签名 | 说明 |
|---|---|---|
| `read_all` | `(path: string) -> string` | 整文件读为 UTF-8 字符串 |
| `write_all` | `(path: string, data: string) -> void` | 覆盖写整文件 |

### scatter / gather

| 函数 | 签名 | 状态 | 说明 |
|---|---|---|---|
| `writev` | `(handle: Handle, buffers: List<string>) -> int64` | 按顺序写出所有段并返回总字节数；实现可聚合或逐段写，契约是有序完整交付，不承诺单次 `writev(2)` 系统调用。 |
| `readv` | `(handle: Handle, caps: List<int64>) -> List<string>` | 按容量逐段顺序读并返回同长度字符串列表；允许短读/EOF，契约是有序段填充，不承诺单次 `readv(2)`。 |

> 跨平台语义契约：gather/scatter 的结果字节与段顺序在所有后端一致；系统调用批量优化不是 API 承诺。

### 同步 IO 包装

| 函数 | 签名 | 说明 |
|---|---|---|
| `async_read` | `(path: string) -> string` | 等价 `read_all`（同步阻塞） |
| `async_write` | `(path: string, data: string) -> void` | 等价 `write_all`（同步阻塞） |
| `async_read_all` | `(path: string) -> string` | 等价 `read_all`（同步阻塞） |
| `async_write_all` | `(path: string, data: string) -> void` | 等价 `write_all`（同步阻塞） |

`async_*` 是本包保留的同步兼容别名：不创建线程、状态机或 Future，调用阻塞当前执行流直到系统调用返回。真正的 Task 并发由语言 `Task.Launch`/Channel 提供；通用非阻塞异步 IO 属于语言异步状态机路线，不把本包标为残缺。

### 文件 watch（轮询）

| 函数 | 签名 | 说明 |
|---|---|---|
| `watch_snapshot` | `(path: string) -> json` | 取 `fs.stat` 快照：`size`、`modified`（epoch 毫秒）、`is_file` 等 |
| `watch_poll` | `(path: string, prev: json) -> json` | 对比上一快照，返回 `{changed: bool, current: <stat>}` |

契约：

- 调用方驱动轮询循环与间隔；`watch_poll` 只做一次 stat 对比，不启动后台线程，不承诺 OS 事件订阅（FSEvents / ReadDirectoryChangesW / inotify）或命名函数回调。
- 变更判定比较 `size`、`modified` 和文件类型；同毫秒同长度的覆盖可能漏报，需要强一致检测时由调用方比较内容摘要或使用宿主事件桥接。
- Windows/macOS/Linux native 与 Wasm 宿主桥接按 `platform-capabilities.md` 执行；Wasm 的内存 VFS 支持相同接口，未桥接平台操作返回明确 `Unsupported`。

## 能力矩阵

| 能力 | Windows | Linux | macOS | 备注 |
|---|---|---|---|---|
| 句柄 open / read / write / close | ✅ | ✅ | ✅ | 复用 `sys.fs_open_*` / `read_chunk` / `write_chunk` / `close` |
| `seek`（set / cur / end） | ✅ | ✅ | ✅ | 解释器 `std::io::Seek`；Windows x64 native 用 `SetFilePointerEx`，Linux x86_64 hosted native 用 `lseek`；macOS native 待验证 |
| 整文件读 / 写 | ✅ | ✅ | ✅ | 复用 `Sys.FsReadText` / `write_text` |
| `writev` 有序 gather 写 | ✅ | ✅ | ✅ | 按段顺序写出并返回总字节数 |
| `readv` 有序 scatter 读 | ✅ | ✅ | ✅ | 按容量顺序读并返回字符串列表 |
| `async_*` 同步别名 | ✅ | ✅ | ✅ | 同步阻塞兼容包装，非语言 Task |
| watch 快照 / 轮询对比 | ✅ | ✅ | ✅ | 调用方驱动轮询，比较 size/mtime/类型 |
| Web/Wasm 运行时 | 通过宿主 VFS 桥接（`fs` 同一后端）；未连接口显式 `Unsupported`/按 profile 屏蔽 | 同左 | 同左 | 见 [平台能力矩阵](platform-capabilities.md) |

## 实测数据

> 机器：Windows 本机；debug 构建（`target\debug\wang.exe`）与 Cranelift `build-bin --backend native` 产物各跑一次。基准程序：`benchmarks/wang/io_throughput.wang`、`io_writev.wang`、`io_watch.wang`。读取耗时受 UTF-8 有损转换与解释器分发影响，两次运行有抖动，下列为首轮原始值。

### 8 MB 顺序写 / 读回吞吐

| 运行时 | 写耗时 | 写吞吐 | 读耗时 | 读吞吐 |
|---|---|---|---|---|
| 解释器（debug） | 16 ms | 500.00 MB/s | 39 ms | 205.13 MB/s |
| native AOT（Cranelift PE） | 6 ms | 1333.33 MB/s | 40 ms | 200.00 MB/s |

原始输出（解释器）：

```text
io-throughput bytes=8388608 write_ms=16 read_ms=39 write_mb_s=500.0 read_mb_s=205.12820512820514
```

原始输出（native AOT）：

```text
io-throughput bytes=8388608 write_ms=6 read_ms=40 write_mb_s=1333.3333333333333 read_mb_s=200.0
```

### writev 4 段聚合写 vs 4 次单独写（500 轮，每轮 4 KB，共 2 MB/臂）

| 运行时 | `writev` 聚合 | 4 次单独写 | 比值 |
|---|---|---|---|
| 解释器（debug） | 67 ms | 169 ms | 聚合约 2.52× 快 |
| native AOT | 15 ms | 27 ms | 聚合约 1.80× 快 |

原始输出：

```text
# 解释器
io-writev rounds=500 writev_ms=67 separate_ms=169
# native AOT
io-writev rounds=500 writev_ms=15 separate_ms=27
```

### watch 轮询成本（10 000 轮 tight poll，无 sleep）

| 运行时 | 总墙钟 | 单次轮询 |
|---|---|---|
| 解释器（debug） | 27532 ms | 2753.20 µs/次 |
| native AOT | 11740 ms | 1174.00 µs/次 |

单次轮询 = 一次 `stat` syscall + 快照字段对比 + JSON 信封往返。CPU 时间**未测**：Wang 侧没有暴露进程 CPU tick 接口，上表为墙钟（wall-clock）值。

### 分配次数

**未测**。`wang analysis --json` 暴露的字段为 `calls` / `elapsed_ms` / `live_slots` / `profile`，没有堆分配计数器；watch 基准结束时 `live_slots = 0`。逐次分配计数需要分析器新增分配事件埋点，列为后续项。

## 示例

```wang
import io;
import fs;

fn main() {
    let dir = fs.temp_dir("io-demo");
    let path = fs.join(dir, "demo.txt");

    let w = io.open(path, "w");
    io.write(w, "hello ");
    io.write(w, "wang");
    io.close(w);

    let r = io.open(path, "r");
    io.seek(r, 6, 0);
    Io.Println(io.read(r, 16)); // wang
    io.close(r);

    Io.Println(io.read_all(path));
}
```

## 回归

```powershell
.\target\debug\wang.exe test crates\wang-core\stdlib\tests\Io.test.wang -j 4
```
