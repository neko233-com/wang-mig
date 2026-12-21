# wang-embed 宿主接入示例

本目录是把 Wang 嵌入游戏引擎（Unity / 原生宿主 / 移动 App）的最小对照样例，不要求安装 Unity。

## 文件

| 文件 | 作用 |
|---|---|
| `wang_embed.h` | C 头文件，与 `crates/wang-embed/src/abi.rs` 一一对应 |
| `WangEmbed.cs` | C# P/Invoke 包装：结构体、委托、`WangEngineInstance` 句柄封装 |
| `Demo.cs` | 最小控制台示例：eval、call、注册宿主函数 |

## 构建原生库

仓库根目录：

```powershell
cargo build -p wang-embed --release
```

产物（`target/release/`）：

| 平台 | 产物 |
|---|---|
| Windows x64 / ARM64 | `wang_embed.dll`（同时出 `staticlib`/`rlib`） |
| Linux x64 / ARM64 | `libwang_embed.so`（+ `libwang_embed.a`） |
| macOS arm64 / x64 | `libwang_embed.dylib`（+ `libwang_embed.a`） |

C# 侧无需第三方依赖；`.NET 6+` / Unity 2021+ 均可编译。

## 托管初始化约定

`WangEngineInstance.Create()` 直接调用最终 C 入口 `wang_embed_init`，
传入托管 `WangConfig`。只有原生返回成功且交付非空引擎，托管对象才公开句柄。
请选择同版发布的本机库；1.0 前不保留旧初始化入口或多版本协商。

`tests/embed-dotnet-checked-init/` 只验证 Windows x64 上用绝对路径加载匹配
DLL 后的创建、UTF-8 返回值和释放，不代表 Unity/IL2CPP 或其他平台已验收。

## 托管容器子值的持有与释放

`GetIndex`、`GetKey` 和迭代只读取，不发放子句柄。需要在释放父句柄后继续
使用列表、映射或类实例等嵌套容器时，请调用 `RetainIndex` 或 `RetainKey`。
每次成功都返回一个新的自有句柄，指向原来的子值，不复制数据，也不绑定到
父容器的槽位。不同保留句柄可观察同一子值的变动；请在发放它们的同一引擎
上分别调用 `Release`，然后释放引擎。按名称保留使用完整 UTF-8 字节长度，
空键支持；保留不改变 `ResultHandle`。

这两个方法直接使用发布库已有的可选 C ABI 导出，不提供旧库模拟路径。
`tests/embed-dotnet-nested-retain/` 只针对 Windows x64 的同一引擎顺序调用，
检查父句柄释放后子值仍可读写，以及每个保留句柄均可单独释放。

## Windows x64 .NET 冒烟

仓库根目录使用 MSVC Rust 和已安装的 .NET SDK 8+：

```powershell
cargo build --locked -p wang-cli -p wang-embed
pwsh -NoProfile -File ./tests/embed-dotnet-hot-reload.ps1
```

脚本用当前 CLI 打包三代真实 `.wanglib`，让 .NET 进程按路径载入当前 Windows DLL。一个实例内 `HotReload` 保留热状态，拒绝不兼容版本并继续服务；只有显式 `LoadBytecode` 才重新初始化全局变量。也验证 C# UTF-8 入参。该测试不等于 Unity/IL2CPP、移动设备或 WebGL 验收。

## Unity 接入步骤（桌面 / 移动端）

1. 按目标平台构建上面的原生库，放到 `Assets/Plugins/<平台目录>/`，在 Inspector 里勾选对应 CPU 与操作系统。
2. 把 `WangEmbed.cs` 放进 `Assets/Scripts/`。
3. 游戏启动时 `WangEngineInstance.Create(singleThread: false)`；每个脚本上下文一个实例，不要跨线程共享同一个句柄（解释器实例非线程安全）。
4. 业务脚本用 `.wanglib` 归档经 `LoadBytecode` 加载；运行期热更走 `HotReload`，失败时旧版本继续服务。
5. 引擎能力（查实体、播音效、改 UI）通过 `RegisterHostFn` 绑定到 Wang 侧的 `extern fn` 声明。
6. 场景退出时 `Dispose()` 释放实例；需要彻底重置全局状态时，销毁旧实例再 `Create` 新实例（domain reload）。

## 边界与未落地项

- **真 Unity WebGL 构建** `[blocked]`：需要 wasm32 目标产物与 JS 宿主桥接；本仓库当前只在宿主模拟层验证了单线程降级语义（见 `crates/wang-embed/tests/embed_test.rs` 的 `single_thread_runs_channel_program_and_degrades_sleep`）。WebGL 下 `go`/`task.launch` 的协作调度队列要等 core 的 wasm32 路径补齐。
- **容器值跨边界** `[partial]`：当前 ABI 只映射标量与字符串；array/list/map/object/json/fn 引用返回 `WANG_ERR_UNSUPPORTED_VALUE`，不做隐式扁平化。
- **FS 沙箱** `[implemented]`：`allowed_paths` 非空时 `Fs.*` 内建只放行相对根、命中名单的路径；未命中、绝对路径与 `..` 逃逸在打开文件前拒绝。根内 symlink/junction 经逐级 canonicalize 解析后指向根外的，按 `SandboxViolation` 拒绝。`allow_ffi` / `allow_native_pointer` 在宿主边界、派发处之外，归档 open 与源码 load 准入阶段即拒绝对应能力候选。归档头不记录静态路径清单，装载前无法穷举候选将访问的文件。
- **进程级共享注册表**：channel / task / logger 表是 core 层 OnceLock 进程级表；引擎实例自身的全局、函数表、宿主注册表、输出缓冲互不共享。

完整 ABI 表、错误码与语义说明见 [`../../docs/embedding.md`](../../docs/embedding.md)。


## Windows x64 独立 C SDK（离线）

使用 `scripts/package-windows-embed-sdk.ps1` 将已核验、同一版本的
`wang_embed.dll`、微软动态导入库 `wang_embed.dll.lib`、公开 `wang_embed.h`
及该源码版本的 `LICENSE` 放入独立 ZIP。它不是 CLI/MSI 安装包，
也不接受 `wang_host.dll` 或静态 `wang_embed.lib`。

先在单独的只读核验步骤确认构建产物、真实编译单元及头文件和许可对应
同一源码提交，再准备批准用的 UTF-8 JSON。不要从待打包目录临时重新算出
一份“批准”来代替来源核验。JSON 仅含以下字段（此处描述结构，不提供示例哈希）：

- `format`: `wang-embed-sdk-inputs/1`；`source`: 已核验的小写 40 位 Git 提交。
- `version`: 数字 `major.minor.patch`；`target`: `x86_64-pc-windows-msvc`；`abi_version`: `2`。
- `sha256`: 以 `LICENSE`、`wang_embed.dll`、`wang_embed.dll.lib`、`wang_embed.h`
  为键的四个确切大写 SHA-256，来自上述独立核验。

在 PowerShell 7.4+ 运行（下列变量分别是同一台 Windows 机器上的明示绝对路径、
以及提前核验过的批准 JSON 的 SHA-256）：

```powershell
./scripts/package-windows-embed-sdk.ps1 -InputDir $sdkInputs -ApprovedInputs $approvedJson -ApprovedInputsSha256 $approvedJsonSha256 -OutputDir $outputDir
```

输入目录只放上述四个普通文件，输出目录须预先存在且与输入目录不同。命令不
编译、加载 DLL、联网、安装或覆写已有包。ZIP 用固定顺序和时间存放原字节，
另含无绝对路径的 `manifest.json`；相同已批准的字节在同一打包环境生成相同产物。
这是完整性核对，不是发布签名、第三方依赖许可清单或其他平台的 SDK 验收。

使用解包后的 `wang_embed.h` 编译 C 调用方，链接解包后的 `wang_embed.dll.lib`，
将同包 `wang_embed.dll` 和调用方程序放在一起。不要使用静态库代替导入库。
