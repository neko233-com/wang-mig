# stdlib-io — 句柄/流 IO 门面、有序 gather/scatter、轮询 watch

## Purpose

> 范围：内置包 `io` 的签名、与 `fs`/`sys.*` 的分层关系、同步求值边界、watch 轮询契约与平台可用面。
> 实现：`crates/wang-core/src/builtins.rs`、`crates/wang-core/src/builtin_packages.rs`、`crates/wang-core/stdlib/Io.wang`；测试 `crates/wang-core/stdlib/tests/Io.test.wang`。

## 总览

| 需求 | 主题 | 状态 |
|---|---|---|
| R1-handle | open / read / write / seek / close / 整文件读写 | [implemented]（VM / native / WBC；`r`/`w`/`a` 模式） |
| R2-gather | writev / readv 有序多缓冲 | [implemented]（有序 gather/scatter 语义契约） |
| R3-async | `async_*` 同步兼容别名 | [implemented]（同步阻塞，不是语言 Task） |
| R4-watch | 调用方驱动轮询快照 | [implemented]（size/mtime/类型轮询） |
| R5-sandbox | 复用 fs containment，回归不弱化 | [implemented] |
| R6-boundary | AOT / wasm / 宿主桥接边界 | [implemented]（平台矩阵见 `docs/platform-capabilities.md`） |

## Requirements

### Requirement: R1-handle — 句柄与整文件读写 [implemented]

`io.open(path, mode)` MUST 返回持有底层 `sys.*` 句柄的 `Handle`；`mode` 接受 `r` / `w` / `a`，其余（含 `rw`）MUST 显式 panic 拒绝。

- `read(handle, max)` MUST 经 `Sys.FsReadChunk` 读取；`write(handle, data)` MUST 经 `Sys.FsWriteChunk` 写出并返回字节数；`close(handle)` MUST 释放句柄槽位。
- `seek(handle, offset, whence)` MUST 定位并返回新位置；`whence`：0=起点、1=当前、2=末尾；其它值 MUST 返回 `InvalidPath` 信封。
- `read_all(path)` / `write_all(path, data)` MUST 经 `Sys.FsReadText` / `Sys.FsWriteText` 整文件读写，与 `fs.read_text` / `fs.write_text` 同一沙箱路径。

#### Scenario: R1-handle 场景

- **Given** 写入 `"0123456789"`，**When** reader `seek(5, 0)` 后读 5 字节，**Then** 返回 `"56789"`；`seek(-3, 1)` 与 `seek(-3, 2)` 均落到位置 7。
- **Given** 4 段各 4 字节经 `writev` 写出，**When** 读回整文件，**Then** 等于 `"0123456789abcdef"`，返回写入字节数 16。
- **Given** `io.open(path, "rw")`，**When** 运行，**Then** 显式 panic 并给出允许模式 `r|w|a`。

### Requirement: R2-gather — 有序 gather/scatter [implemented]

- `writev(handle, buffers: List<string>)` MUST 按段顺序完整写出所有字符串并返回总字节数；实现可聚合或分段写，不承诺单次 `writev(2)` 系统调用。
- `readv(handle, caps: List<int64>)` MUST 按容量顺序逐段读并返回同长度字符串列表，允许短读/EOF；不承诺单次 `readv(2)`。
- 两函数 MUST 在所有支持后端保持相同字节结果与段顺序。

#### Scenario: R2-gather 场景

- **Given** 容量 `[4, 4, 8]`，**When** 对 `"0123456789abcdef"` 调 `readv`，**Then** 三段依次为 `"0123"`、`"4567"`、`"89abcdef"`。

### Requirement: R3-async — 同步兼容别名 [implemented]

`async_read` / `async_write` / `async_read_all` / `async_write_all` MUST 分别等价于 `read_all` / `write_all`。

- 文档与代码注释 MUST 显式标注同步求值与无后台线程。
- 真并发使用语言 `Task.Launch` / Channel；通用非阻塞异步 IO 属于语言 `async-await` 路线，不属于 `io` 包的 partial 状态。

#### Scenario: R3-async 场景

- **Given** `io.async_write(path, body)` 后 `io.async_read(path)`，**When** 运行，**Then** 往返一致且不切换线程。

### Requirement: R4-watch — 调用方驱动轮询 [implemented]

- `watch_snapshot(path)` MUST 返回 `fs.stat` 快照（`size`、`modified` 等）；`watch_poll(path, prev)` MUST 对比上一快照并返回 `{changed: bool, current}`。
- 变更判定 MUST 比较 size、modified 与文件类型；不承诺内容哈希或 OS 事件订阅。
- 包不创建后台线程；调用方拥有轮询循环与间隔；Web/引擎通过宿主桥接或 profile 屏蔽。

#### Scenario: R4-watch 场景

- **Given** 快照 `prev` 后改写文件（size 变化），**When** `watch_poll(path, prev)`，**Then** `changed == true`；未改动再轮询，**Then** `changed == false`。

### Requirement: R5-sandbox — 沙箱回归 [implemented]

`io` 门面 MUST NOT 弱化 `fs` containment：越界路径返回 `SandboxViolation`；未授权能力返回 `PermissionDenied`。

### Requirement: R6-boundary — 平台与宿主桥接边界 [implemented]

- VM / native / AOT 目标 MUST 通过 `Io.test.wang` 的 VM 与 native 套件；WBC/宿主沿用统一 `sys.fs_*` 原语。
- Web/Wasm 与游戏引擎目标遵循 `docs/platform-capabilities.md`：经宿主 VFS 桥接（`Host::sys_fs_bridge` / 宿主 VFS）或按目标 profile 屏蔽；不可用操作返回明确 `Unsupported`，不静默回退到本机磁盘。
- 本包不提供 `rw` 模式、OS 文件事件订阅或内置异步调度器；这些不是残缺 API 或 partial 承诺。
