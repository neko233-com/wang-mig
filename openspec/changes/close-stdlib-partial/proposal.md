## Why

发布硬门禁要求所有内置标准库非 `partial`，且游戏引擎跨平台目标必须能屏蔽或宿主桥接不可用模块（Web 的 `fs` 等）。发布前 `libraries/libraries.json` 仍有 `fs`/`io`/`os`/`server` 4 个 partial，且缺少统一的目标能力矩阵。

## What Changes

- `fs`：POSIX `flock` 跨进程独占锁（VM + AOT）；`Host::sys_fs_bridge` 宿主 VFS 钩子与回归测试；移除未使用 `HostFs` 占位。
- `io`：移除未实现的 `rw` 模式声明并显式拒绝；明确有序 gather/scatter、同步 `async_*` 别名、调用方轮询 watch 的完整契约；不虚构语言异步状态机。
- `os`：locale 明确为宿主/环境注入（`LC_ALL`/`LC_MESSAGES`/`LANG`，缺省 `C`）契约，不承诺 OS UI 语言 API。
- `server`：线程化 acceptor+worker 为完整契约；Web/Wasm 经宿主桥接或 profile 屏蔽；集群原语不属于内置包。
- 新增 `docs/platform-capabilities.md`：定义 `native` / `bridged` / `masked` 模式与目标矩阵（Web `fs`/`io` 宿主桥接、进程/服务端模块屏蔽，参考 Unity/团结引擎）。
- `libraries/libraries.json` 34/34 全部 `implemented`；更新 docs/specs/ledger 证据。

## Capabilities Modified

- `stdlib-fs`、`stdlib-io`、`stdlib-server`、`logging`、`stdlib-serialization`、`json-order` 状态与平台边界同步。
- `tooling-lsp`/`local-development` 发布门禁同步（标准库全量非 partial）。

## Impact

无新语法/ABI/归档格式。`io.open(..., "rw")` 从错误的只读复用改为显式拒绝（破坏性修正，已记录迁移）；Web 目标未桥接 `fs`/`io` 操作返回 `Unsupported` 或按 profile 屏蔽，不静默回退本机磁盘。
