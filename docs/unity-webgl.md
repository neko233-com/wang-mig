# Unity WebGL — 单线程 VM 接入

> 状态：运行时已支持单线程 Wasm 执行与协作式 `go`；Unity 侧 `.jslib` 适配器仍是集成层，不在本仓库内提供完整 Unity Package。
> 目标：Unity WebGL 把 Wang 当作嵌入式脚本 VM 使用，不依赖 IL2CPP、不引入第二个 GC、不创建 pthread。

## 1. 执行模型

- 每个 WebAssembly 实例一份 `thread_local` VM，运行在浏览器主线程 / Unity WebGL 主线程。
- 不启用 `SharedArrayBuffer`，不链接 pthread，不创建 Worker。
- `wang func f(args)` 入 FIFO 延迟队列；`Time.SleepMs`、`Thread.YieldNow()`、脚本退出时排空。
- 任务是运行到完成的协作任务，不抢占。长循环必须自己分片并调用 `Thread.YieldNow()`，否则 Unity 主线程会卡住。
- `Thread.Id()` 恒为 `0`，`Thread.AvailableParallelism()` 恒为 `1`。
- `fs` / `net` / `ws` 在 Wasm 中显式报错；资源加载走 Unity `UnityWebRequest`，再经宿主桥注入脚本。

## 2. 产物

```powershell
wang build game.wang --target wasm -o build/web
```

产物：

```text
build/web/
├── bundle.json      # 入口模块与源码
├── index.html       # 独立预览页
└── wang_wasm.wasm   # VM 运行时
```

Unity 工程把 `bundle.json` 与 `wang_wasm.wasm` 放到 `Assets/StreamingAssets/wang/`，WebGL 构建后通过 `Application.streamingAssetsPath` 拼接 URL 下载。不要把 `index.html` 放进 Unity 产物；它只用于本地预览。

## 3. ABI 调用顺序

运行时导出：

| 导出 | 作用 |
|---|---|
| `wang_alloc(len) -> ptr` | 在线性内存分配 bundle 缓冲区 |
| `wang_run_bundle(ptr, len) -> i32` | 执行 bundle，返回退出码 |
| `wang_load_bundle(ptr, len) -> i32` | 一次检查并装载 bundle，不运行入口 |
| `wang_run_loaded() -> i32` | 执行已装载入口并保留 VM 全局状态 |
| `wang_unload()` | 释放当前 Wasm 实例中的 VM |
| `wang_free(ptr, len)` | 释放缓冲区 |
| `wang_abi_version() -> u32` | ABI 版本，当前 `2` |
| `wang_run(ptr, len)` | 直接执行 UTF-8 源码，适合热重载调试 |

宿主导入：

| 导入 | 作用 |
|---|---|
| `wang_host_print(ptr, len, is_err)` | 接收 stdout / stderr |
| `wang_host_now_ms() -> f64` | 当前毫秒时间戳 |

调用顺序：

1. `WebAssembly.instantiateStreaming` 加载 `wang_wasm.wasm`，提供 `env.wang_host_print` 与 `env.wang_host_now_ms`。
2. 下载 `bundle.json` 字节。
3. `wang_alloc(bytes.length)`，把字节写入 `memory.buffer`。
4. 初始化时调用一次 `wang_load_bundle(ptr, len)`，然后释放输入缓冲。
5. 每帧设置 Host 输入并调用 `wang_run_loaded()`；全局状态保留在同一个 VM 中。
6. 关闭工程时调用 `wang_unload()`。
7. 把输出缓冲转发给 Unity C#（`SendMessage` 或 `.jslib` 回调）。

`wang_run_bundle` 是同步调用；一次调用内会跑完 `main` 与排空的 `go` 队列。Unity 不要在主线程上运行超长脚本。

## 4. `.jslib` 边界

Unity 的 `.jslib` 负责：

- 加载 `.wasm` 与 `bundle.json`（`UnityWebRequest` 或 `fetch`）。
- 持有唯一的 Wasm 实例。
- 把 `wang_host_print` 的字节转成 UTF-8 字符串，回调 C#。
- 暴露 `WangRunBundle(ptr, len)` 之类的桥函数给 C#。

`wang_wasm.wasm` 本身不依赖 Unity API，也不依赖 DOM。加载器与 C# 回调属于 Unity 集成层，需按项目版本实现；当前仓库只保证运行时 ABI 与单线程行为。

## 5. 与热更的关系

- `wang_run_bundle` 是一次性入口，每次调用都会重建 VM 状态。实时玩法使用 `wang_load_bundle` + `wang_run_loaded`，VM 在整个会话中保留 Wang 全局状态；换包时重新装载，结束时显式 `wang_unload`。
- WebGL 不能加载 native `.so` / `.dll`；Unity 侧热更路径是重下 `bundle.json` 并重新执行。`.wanglib` 的装载逻辑在 native 宿主中，浏览器侧尚未提供 `.wanglib` 装载器。
- 生产环境应给 bundle 做版本号与哈希校验；当前 ABI 没有签名层。

## 6. 验收

```powershell
wang build examples/Coroutine.wang --target wasm -o build/wasm-coroutine
node tests/wasm_coroutine_smoke.mjs build/wasm-coroutine

wang build examples/WebThread.wang --target wasm -o build/wasm-web-thread
node tests/wasm_single_thread_smoke.mjs build/wasm-web-thread
```

两条命令都必须退出码 0。第一条验证 FIFO 协程，第二条验证 `Thread.Id() == 0` 与 `available_parallelism() == 1`。
