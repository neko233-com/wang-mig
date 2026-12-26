# Wang

[English](README.md) · **简体中文** · [繁體中文](docs/i18n/README-zh-Hant.md) · [日本語](docs/i18n/README-ja.md) · [한국어](docs/i18n/README-ko.md) · [Español](docs/i18n/README-es.md) · [Português (Brasil)](docs/i18n/README-pt-BR.md) · [Français](docs/i18n/README-fr.md) · [Deutsch](docs/i18n/README-de.md) · [Italiano](docs/i18n/README-it.md) · [Русский](docs/i18n/README-ru.md) · [Bahasa Indonesia](docs/i18n/README-id.md) · [हिन्दी](docs/i18n/README-hi.md) · [العربية](docs/i18n/README-ar.md)

英文和简体中文版提供完整参考，其余版本覆盖构建、脚本、依赖、测试和部署。[已发布版本](https://github.com/neko233-com/wang/releases)可能不包含下文的脚本命令。

Wang 是一门**为游戏客户端、游戏后端和游戏引擎设计**的编程语言。开发时用解释器快速迭代，交付时用 Cranelift 编译原生二进制，业务逻辑用 `.wanglib` 做模块级热替换。WebAssembly 是可选的实验性目标（`[experimental]`）。

- 官网与下载：[wang.neko233.com](https://wang.neko233.com)
- [实现语言与自托管路线](docs/implementation-policy.md)：Rust 写语言，Linux 默认输出静态自包含产物（musl 只是内部实现细节，不是用户可选变体）。“自托管”指用 Wang 编写自己的内置库、官方二方库、工具和 App，不要求重写编译器和底层运行时。
- 新手教程：[wang.neko233.com/tutorial](https://wang.neko233.com/tutorial/)
- [编辑器与 TypeScript API](docs/editor-plugins.md)：Rider / IntelliJ IDEA、VS Code、OpenIDEA。使用 `git submodule update --init --recursive` 获取锁定源码。支持单文档跳转和局部重命名，不是项目级 LSP。
- [变更日志](CHANGELOG.md)、[变更与审核记录](docs/change-records.md)、[OpenIDEA 市场收录指引](docs/openidea-marketplace.md)：发布变化、兼容说明、验证证据与插件分发步骤；Agent 查询入口见 [docs/agent-cli.md](docs/agent-cli.md)。

> 语言与工具链版本：**1.0.3**（补丁发布）。剩余稳定性缺口见[计划](PLAN.md)。解释器、native AOT、`.wanglib`、Git 包管理、注解/反射、interface、日志、TCP/UDP/WebSocket、JSON/YAML、泛型容器、并行测试、工作区工程、嵌入 C ABI、任务运行器、Docker 脚手架、`wang pprof`、`wang analysis` 都已落地并实机验证。Wasm bundle 是可选实验目标（`[experimental]`），本轮不作为主推路径维护。标 `[planned]` / `[partial]` / `[blocked]` 的能力尚未生产可用，不要把本文当成“所有平台都已完成”的承诺。

## 为什么要有 Wang

游戏团队通常要为同一个能力付两遍成本：

- **C# + Unity** 迭代和工具链好，但 IL2CPP 构建慢，热更需要再挂一套 Lua / HybridCLR / ILRuntime，AOT 产物和热更路径是两个世界。
- **Go** 静态二进制小、构建快、语法简单、后端并发强，但没有 Java 式注解/反射元数据，没有内置模块热替换，也没有游戏客户端/引擎叙事。
- **Lua** 热更好，但动态类型、无 JIT 时性能弱，大型工程维护困难。
- **Rust** 控制力和性能强，但迭代速度与 gameplay 代码的人机工学不是它的优先级。

Wang 想做的事情是：保留 Go 那种**简单、好读、低心智负担**的写法，补上 Java/C# 那种**注解元数据**，并让**热替换、AOT、解释执行成为同一门语言的三种形态**，而不是三条互不相干的管线；WebAssembly 是叠加上去的可选实验输出。

需要共享同一个对象时用 `class`，需要传递小型数值副本时用 `struct`。两者都不依赖特定框架，也不要求为了热更再学第二门脚本语言。

**不做历史兼容。** 字段声明只认 `;` 结束，逗号分隔字段写法被拒绝。类型名只认 Go 全称：`int`、`int64`、`uint`、`byte`、`float64`、`string`、`bool`；`i32` / `i64` / `f64` 这类短名被拒绝。格式化命令是 `wang format`，没有 `fmt` 子命令。

## Wang 面向的领域

### 1. 游戏客户端

- 桌面原生二进制配小型运行时；移动宿主打包和设备验证单独验收。
- 解释器 + `.wanglib` 支撑开发期热重载与业务层热修复。
- Java 风格注解可标在 class / field / method / global 上，`reflect.*` 在运行时读取，用于对象注册、序列化、UI 绑定、编辑器工具。
- UI/GPU 不进入语言核心。BlackEngine-Editor 使用独立的纯 Wang 库 `wang-gui`，已验证 Windows x64 原生 AOT。
- iOS/Android 打包目标与平台合规是语言的一级设计约束，不是事后补丁。

### 2. 游戏后端

- 内置 TCP、UDP、WebSocket，长驻服务不需要额外网络框架。
- 内置 JSON、YAML；官方 `log` 支持级别、结构化字段、JSON Lines、按大小滚动。
- 业务模块以 `.wanglib` 发布，可卸载旧模块、装载新模块，进程不退出；`hot var` 跨替换保留指定状态。
- `wang pprof` 与 `wang analysis` 提供函数耗时、存活堆槽位、实时栈、错误详情，以及逐行 JSON 端点，方便 agent 或 sidecar 流式分析。
- `server` / `app` / `lib` 三种打包模式，分别面向服务、桌面程序、热更模块。

### 3. 引擎与工具链野心

长期目标不是“给 Unity 挂一门脚本语言”，而是让 Wang 能描述引擎对象、系统、序列化与 gameplay 代码，同时不牺牲迭代速度。这是多年方向，不是 1.0 的既成事实。当前仓库刻意把窗口/GPU/引擎代码挡在 `wang-core` 之外。

## 设计原则

1. **语法小、可读性高。** 一个声明尽量只有一种显然写法，避免 C# 级仪式感。
2. **从类型判断复制行为。** `class` 保存对象引用，可定义方法；`struct` 按值复制，字段只读。两者都用 `new T { ... }` 构造，不支持 `partial`。
3. **注解是元数据，不是宏。** `@name(key = value)` 可标 class / field / method / global；`reflect.*` 读取。不做编译期代码生成。
4. **开放 Git 依赖，不需要私人 registry。** 依赖就是机器能访问的 Git 仓库：公网 GitHub、内网 GitLab、Gitea、本地 path 都行；支持 tag / branch / path。
5. **多后端，一套语义。** 解释器是基准；AOT 与 Wasm 必须对齐。差异是 bug，不是“后端特性”。
6. **平台边界必须显式。** 原生后端不支持的语言特性直接报错。原生构建失败不生成 VM 包；需要解释器包时显式使用 `build-bin --backend vm`。
7. **体积要小。** release CLI 预算 8 MiB；游戏客户端和后端 sidecar 不应该为浏览器级运行时付费。
8. **不要隐藏 GC 停顿。** 当前仅引用计数，无 tracing/循环收集器；环引用为设计内泄漏。长期向值类型、所有权/借用、arena 收敛。

## Wang Script

不用创建项目，也不用写入口函数。以下命令使用 PowerShell 7：

```powershell
wang script -e '6 * 7'
'{"id":42}' | wang script --input -e 'Json.Order.Get(Json.Order.Parse(input), "id")'
wang script -e 'let who = args[0]; "Hello, {who}!"' -- Wang
wang script scripts/WangSourceReport.script.wang -- crates/wang-core/stdlib
' one ', ' two ' | wang script --each -e '"{lineNo}: {line.Trim()}"'
```

`wang script --check FILE` 只检查不执行。末尾表达式自动回显，加分号可关闭。脚本权限与普通解释执行相同，只运行可信代码。详见 [脚本指南](docs/script.md)。

## 执行与打包模型

| 形态 | 命令 | 运行时 | 适用 | 状态 |
|---|---|---|---|---|
| 解释执行 | `wang run app.wang` | `wang-core` VM | 开发、工具、热重载 | `[implemented]` |
| 脚本 | `wang script -e CODE` / `wang script FILE` | `wang-core` VM | 短代码、文件、逐行管道 | `[implemented]` |
| watch 热重载 | `wang run app.wang --watch` | 语句安全点换入新 program | gameplay / 后端迭代 | `[implemented]` |
| 原生 AOT 二进制 | `wang build app.wang --target native` 或 `wang build-bin app.wang --backend native` | Cranelift 机器码 + 小型 C 运行时 | 服务端、工具、原生应用 | `[implemented: 核心子集]` |
| VM 自包含包 | `wang build-bin app.wang --backend vm` | Wang VM + 内嵌 `.wanglib` 负载 | 需要解释器的程序 | `[implemented]` |
| Wasm bundle | `wang build app.wang --target wasm` | 内嵌 Wasm 运行时 | 浏览器 playground、Web 实验 | `[experimental: 可选，本轮不维护]` |
| 热更模块 | `wang build-lib app.wang` | WBC `wanglib/1` 容器（`WANGWBC1`，运行时 `wbc/1`）；已移除 `--format` 选择 | 业务热替换 | `[implemented]` |
| AOT 宿主 + 热更插件 | `WANG_PLUGIN=room.wanglib app.exe` | 内嵌 `wang_host` 的 AOT 二进制 | 单文件发布 AOT、热更业务模块 | `[partial: 仅整模块替换]` |

**Cranelift 是唯一的原生代码生成后端。** `wang build --target native` 直接生成目标文件并链接运行时。`wang build-bin` 还能选择打包策略：

- `native`（默认）：仅 AOT。遇到未支持的构造或工具链失败就报错，不回退 VM。
- `vm`：直接打包运行时与 `.wanglib`，不做原生编译。

对照解释器输出时使用 `--backend native`。原生产物直接执行机器码，可选的插件宿主另行加载 `.wanglib`。详见[原生能力](docs/aot-cranelift.md)和[宿主集成](docs/aot.md)。能生成归档不代表已完成[移动端实机验证](docs/mobile-hot-update.md)。

### 显式 SIMD 与列式存储

`int32x4` 是四个有符号 32 位整数构成的向量，大小和对齐均为 16 字节。`Simd.Add`、`Simd.Sub`、`Simd.Mul` 逐通道回绕。`Simd.Load` 和 `Simd.Store` 允许未对齐的字节偏移，访问前检查完整的 16 字节范围。Wang 编写的内置包 [soa](docs/soa.md) 用 `bytes` 按列存储数据。[粒子示例](examples/Soa.wang)展示了如何每批更新四行，再用标量处理剩余行。

### 热插件与极致性能

AOT 二进制默认开启插件宿主。CLI 在构建时读取当前平台的 `wang_host` 运行时并把它嵌进可执行文件，所以产物仍然只有一个文件：不需要额外分发 `wang_host.dll` / `libwang_host.so`。启动时 `wang_plugin_bootstrap()` 检查 `WANG_PLUGIN`；设置后把内嵌宿主解压到临时文件、加载、把模块路径交给宿主，并在操作系统允许时立即删除临时文件。未设置 `WANG_PLUGIN` 时直接执行 AOT `main`，不会写任何宿主文件。

传 `--no-plugins` 会把 bootstrap 和内嵌宿主一起编译掉。高性能网关、延迟敏感服务建议使用：没有 `dlopen`、没有解压、没有解释器、也没有插件负载。代价是该二进制无法在运行期加载 `.wanglib` 业务模块。本机 debug 实测：内嵌宿主约 8.91 MB，`--no-plugins` 约 0.14 MB；零工具链的 `vm` 包约 25.48 MB（内嵌整个 debug 运行时）。

交叉编译（非 Win64 目标）需要目标平台的 C 工具链。设置 `TARGET_CC`（例如 `x86_64-linux-musl-gcc`）或 `CC_<清洗后的 triple>`：

```powershell
wang build-bin app.wang --backend native --target linux --no-plugins
```

交叉构建需加 `--no-plugins`，因为插件宿主与平台绑定。Windows x64 本机默认用内嵌运行时对象自链接 PE，不调用宿主工具链；显式设 `WANG_AOT_CC=1` 才改用 MSVC 托管链接。`--target linux` / `linux-arm64` 默认产出静态自包含二进制，musl 只是内部实现细节，不是用户可选的变体。macOS 产物使用 Darwin 工具链。各目标和实测范围见[链接与验收矩阵](docs/aot-cranelift.md#85-内置-windows-pe-与托管平台的实际边界)。

### AOT + 热更：宿主运行时

目标生产形态：

1. 引擎或后端按平台编译为 AOT。
2. 业务代码以 `.wanglib` 模块发布。
3. 宿主持有模块槽，卸载旧模块、安装新模块，进程不重启。
4. `hot var` 显式保留需要跨替换的状态。
5. 同一模块格式既能被解释器装载，也能被 AOT 宿主装载。

当前桌面行为：CLI 构建的 AOT 二进制把匹配的 `wang_host` 运行时追加在自身文件尾部（`[宿主字节][u64 长度]["WANGHOST"]`），交付物仍是一个可执行文件。设置 `WANG_PLUGIN=/path/module.wanglib` 后，按需从尾部解出宿主并加载，把 `.wanglib` 装入 VM，并监听归档变化，整包替换旧模块；`WANG_PLUGIN_ONCE=1` 只跑一次。未设置 `WANG_PLUGIN` 时仍执行编译进去的原生入口。

迁移与门禁：模块替换支持 v1→v2 字段级迁移，以及 v1→v3 大版本迁移矩阵；换装在并发安全记账下进行。长驻服务经 297 次热更请求实测，0 失败、进程 PID 不变。模块 capability 门禁读取 `wang.project.toml` 的 `[modules]` allow/deny/profiles 规则：依赖被禁模块的包在装载时被拒绝，旧模块继续服务，直到合法替换装载完成。

边界：内嵌宿主仍然解释执行可替换的 `.wanglib` 业务模块；AOT 的是宿主与引擎。按函数粒度 AST 替换与活跃帧安全切换仍待补。Android/iOS 桥接源码在 `mobile/`，App 负责打包与签名。编译器仍会在代码生成阶段拒绝 AOT 不支持的仅解释器标准库调用，而不是生成运行时才失败的二进制。

## 语言能力

### 值结构与函数契约 [部分支持]

将下面的代码保存为 `point.wang`，即可配合 [CLI 查询示例](#cli) 查看布局。

```wang
struct Vector3 {
    x: float32;
    y: float32;
    z: float32;
}

@Pure
@NoAlloc
fn twice(n: int32) -> int32 { return n + n; }

fn main() {
    let p = new Vector3 { x: 1.0, y: 2.0, z: 3.0 };
    var q = p;
    q = new Vector3 { x: 9.0, y: p.y, z: p.z };
    Io.Println(p.x);
    Io.Println(twice(3));
}
```

重新赋值后，`p.x` 仍是 1.0。值结构限 1–4 个 `int32` 或 `float32` 字段，构造时逐一初始化，绑定、传参、返回均复制。可以整体替换 `var`，不能改写单个字段。`Vector3` 大小为 12 字节、对齐为 4 字节，不会因为后端使用向量寄存器而变成 16 字节。暂不支持嵌套、装箱、存入集合或全局变量、经 FFI 传递。类对象布局不公开。

`@Pure`、`@NoAlloc`、`@NoBlock`、`@NoPanic`、`@Deterministic` 适用于受限的普通函数。检查器沿直接调用链检查源码，无法证明就报错，不保证宿主运行时行为。见[函数契约](docs/effects.md)和[语言基础](docs/foundation.md)。

### 其他语言特性

- `fn`、`class`、字段、隐式 `self` 方法、`new Class { ... }`。
- `interface` + `implements` + 运行时动态分派，支持跨模块 `module.Interface`。
- Java 风格注解标 class / field / method / global；`reflect.type_of`、`kind`、`fields`、`annotations`、`has`、`get`、`field_type`、`field_annotations`、`field_get`。
- `let` / `var`、`if` / `else`、`while`、`for i in 0..n`、`break`、`continue`、`return`。
- `wang func f(args);` 协程：native 为可增长 M:N 工作线程池 + 每任务隔离 VM（初始 worker 数取可用并行度，协程在 `task.join` 阻塞时按需扩容，上限 1024）；wasm32 为单线程 FIFO 任务队列，在 `time.sleep_ms`、`thread.yield_now()` 与退出时排空。`go` 不是 Wang 关键字。
- `Channel<T>` / `Task` / `CancellationToken`，Kotlin 风格工厂与方法：`channel.create/buffered/unlimited/rendezvous/select`、`send/trySend/receive/tryReceive/receiveOr/close`、`task.launch/launch_with/cancel/join/isDone/isCompleted/isCancelled`、`cancel.token/cancel/isCancelled/throwIfCancelled`。取消在语句、循环与阻塞通道操作处协作检查。
- `thread.id` / `thread.available_parallelism` / `thread.yield_now` 运行时探测；wasm 分别返回 `0` / `1` / 协作让出。不开放裸线程创建 `thread.create`。
- UFCS 扩展方法：首参数接收该类型的自由函数，可直接写成 `value.method(...)`。
- 数组 / List 支持 LINQ 风格 `Where` / `Map` / `Any` / `All` / `Count` / `First`，谓词使用命名函数引用；匿名 lambda 为 `[planned]`。
- `async fn` / `await` 语法 + 确定性同步求值；真正的状态机、调度器、取消、超时为 `[planned]`。
- 内置泛型容器：`List<T>`、`Map<K, V>`、`Set<T>`、`Queue<T>`，以及零包装只读视图 `ReadOnlyList<T>` / `ReadOnlyMap<K, V>` / `ReadOnlySet<T>`。
- 可装箱的类型能隐式上转为 `any`，显式 `as` 下转时做运行期校验。值结构和 `int32x4` 不可装箱。
- 首字母大写 public，小写模块私有；显式 `pub` 可公开小写 API。字段默认公开，类字段可用 `readonly` 限制初始化后的写入。
- `as` 转换、字符串插值、原始字符串、数组。
- 引用计数即时回收无环值；无 tracing GC、无循环收集器。环引用为设计内泄漏，待所有权/arena 模型落地。

已知缺口：

- `class Box<T>` / `class Pair<T, U>` 与泛型函数 `fn identity<T>(value: T) -> T` 按类型擦除在解释器与 AOT 运行；约束与单态化特化为 `[planned]`。
- 闭包 / 一等函数为 `[planned]`。
- 整数枚举与 `match` 部分支持。完整的 `Result`/`Option` 错误处理模型为 `[planned]`。
- 所有权检查需显式启用（`wang check --ownership`）。完整借用模型为 `[planned]`，环引用不会自动回收。
- Go 风格指针（`*T`、`&value`、`*pointer`）为 `[planned]`；当前用 class 的引用语义承载共享可变对象。
- 按设计不支持 `partial` class。

## 注解与反射

注解保存为元数据，运行时读取。目标场景：游戏对象注册、路由表、序列化提示、编辑器工具、后端 handler。

```wang
@route("/player")
class Player {
    @column("player_id")
    id: int64;

    @json("display_name")
    name: string;
}

fn main() {
    io.println(reflect.get("Player", "route", "value")); // /player
    io.println(reflect.field_type("Player", "id"));       // int64
}
```

`reflect.get(type, annotation, key)` 支持命名参数，也支持 Java 风格的 `"value"` 回退到第一个位置参数。

## 开放的 Git 包管理

Wang 不需要中央 registry。一个包就是一个 Git 仓库 + tag / branch / path。公网 GitHub、内网 Git 服务、本地 checkout 都可作为依赖。

```toml
[package]
name = "game_server"
version = "1.0.0"
entry = "src/main.wang"

[dependencies]
mathlib = { git = "https://github.com/example/mathlib", tag = "v0.2.0" }
internal = { git = "ssh://git@git.internal.example/game/shared.git", branch = "main" }
local = { path = "../shared" }
```

```powershell
wang get          # 递归解析并写 wang.lock
wang add mathlib --git https://github.com/example/mathlib --tag v0.2.0
```

`wang.lock` 锁定解析后的 commit。解析器刻意保持简单透明：没有私服、没有不透明 registry 协议。“绝对自由”的另一面是：用户对自己引入的仓库负信任责任。

## 标准库

标准库按平台拆分；完整签名与边界见 `docs/stdlib.md`。

| 命名空间 | 能力 | native 解释器 | Wasm | AOT |
|---|---|---|---|---|
| `io` | 打印、读行、flush | 可用 | 可用 | 可用 |
| `fs` | 沙箱文件/目录；capability token 读/写/删/遍历分权；原子写；流式；symlink 默认不跟随 | 可用 | 报错 | 可用 |
| `os` | env、args、platform、时钟、stdio、locale | 可用 | 部分 | 可用 |
| `json` / `yaml` | 解析、序列化、路径访问 | 可用 | 可用 | 可用 |
| `net` | TCP / UDP | 可用 | 报错 | 可用 |
| `ws` | WebSocket 客户端/服务端（`ws://`） | 可用 | 报错 | `[unsupported]` |
| `reflect` | 注解/类型元数据 | 可用 | 可用 | 可用 |
| `log` | 级别、JSON Lines、滚动文件 | 可用 | 仅 console | 可用 |
| `uuid` | UUID v4 / v7 | 可用 | 可用 | 可用 |
| `crypto` | SHA-256/512、HMAC-SHA-256、PBKDF2-HMAC-SHA-256、Base64、Hex | 可用 | 可用 | `[partial]` |
| `compress` | gzip / zlib（Base64 承载） | 可用 | 可用 | `[partial]` 仅 stored DEFLATE，不解码固定或动态 Huffman 块 |
| `http` | HTTP 客户端 + 阻塞 HTTP/1.1 服务端（`http://`） | 可用 | 报错 | `[unsupported]` |
| `thread` | `id`、`available_parallelism`、`yield_now` | 可用 | 可用（`0` / `1` / FIFO 让出） | `[unsupported]` |

`Uuid.New()` / `Uuid.V7()` 在 VM 内使用进程内随机源，在 Win64 自链接程序中使用系统随机字节。v7 以 Unix 毫秒时间戳开头。不保证唯一或严格递增；不要用于密钥、令牌或安全敏感标识。

`std.fs` 与 `std.os` 是内置包。文件路径相对沙箱根解析（进程 cwd 或 `WANG_SANDBOX`）；越界（`..`、绝对路径、`\\?\` 前缀、UNC、symlink 重定向）在任何系统调用触盘前抛出 `SandboxViolation`。capability token 把读 / 写 / 删 / 遍历分权；缺少对应权限的操作显式失败。写文件走同目录临时文件 + 重命名（目标原子；崩溃只留下临时文件，不会损坏原文件）。流式文件 I/O 已按 8MB 样本实测。symlink 默认走 lstat 语义，只有显式 `follow = true` 才解析。跨进程文件锁与 locale 系统 API 为 `[partial]`；宿主提供的 VFS 为 `[planned]`。

### 测试与 mock

`wang test <dir>` 递归发现 `*.test.wang` 文件（跳过 `target`、`build`、`build-*`、`dist`、`node_modules`、`.git`、`.worktrees`），并行执行其中的 `@Test` 函数；传单个文件保留历史单文件形态。`@Skip` 可跳过测试且不算失败。当前断言面是 `assert`、`assert_eq`、`assert_ne`、`panic`。`mock.set/get/has/clear` 提供每个 VM 独立的值注册表；接口替换负责行为替身。自动 mock 生成仍为 `[planned]`，因为它需要函数值/闭包。

`wang test --native` 用 Cranelift 编译并运行同一批 `*.test.wang`。无法编译的文件计入 `unsupported`，不算通过，也不回退到解释器。

`wang check`、`wang build`、`wang test` 加 `--all` 可处理当前 `wang.project.toml` 工作区的全部成员；不加则按单包工程处理当前目录。清单支持 `[workspace] members`、`[modules] allow/deny/profiles` 门禁，以及 `[build]` 生命周期 `before` / `after` / `on_fail` 钩子（钩子失败中止主操作；主操作失败时跑 `on_fail`）。`wang new <path> --template plugin` 脚手架出带构建钩子的插件包；`wang get --update` 重新解析依赖并刷新 `wang.lock`，锁文件固定解析后的 commit。

当前支持的 mock 模式是接口替换：真实类和假类实现同一个 `interface`，测试注入假类。`examples/Mock.test.wang` 现在可直接跑。

```wang
interface Greeter { fn greet(name: string) -> string; }

class FakeGreeter implements Greeter {
    fn greet(name: string) -> string { return "fake:{name}"; }
}

@Test
fn mock_replaces_dependency() {
    let greeter: Greeter = new FakeGreeter {};
    assert_eq(greeter.greet("wang"), "fake:wang");
}
```

### 官方日志

`log` 是官方命名空间，不是第三方包。支持 `trace/debug/info/warn/error`、结构化字段、JSON Lines、按大小滚动。native 解释器与 AOT 的文件/console 行为一致；Wasm 仅 console。

### HTTP 与密码学边界

`http.get` / `http.post` 当前返回：

```json
{"status": 200, "headers": {"content-type": "text/plain"}, "body": "..."}
```

它是纯 `http://` 的 HTTP/1.1 客户端，支持重定向。`http.serve(port, "handler")` 是阻塞式 HTTP/1.1 服务端：命名的 handler 收到原始请求文本，返回完整响应或返回 body 由运行时包成 200 文本响应。这些 HTTP API 需要解释器；原生 TCP/UDP 支持不等于提供 HTTP 或 TLS。提供基础路由 helper（`http.method/path/query/header/response`）；暂无路由表、连接池调参、streaming、HTTP/2。`crypto` 覆盖可组合基础原语，并提供 PBKDF2-HMAC-SHA-256 口令派生；Argon2/bcrypt 适配为 `[planned]`。`compress` 用 Base64 字符串承载二进制。

## 官方库

Wang 的官方能力分两种形态。

**内置官方包**编译进编译器与 VM，`import` 即用，不需要 `wang.toml` 依赖；
解释器、native AOT、Wasm 与 `.wanglib` 共用同一份源码。

| 包 | 导入 | 用途 |
|---|---|---|
| [`bigint`](docs/bigint.md) | `import bigint;` | 纯 Wang 有符号任意精度整数和进制转换 `[partial：已写待验]` |
| [`decimal`](docs/decimal.md) | `import decimal;` | 基于 bigint 的精确十进制运算与显式舍入 `[partial：已写待验]` |
| [`binary`](docs/binary.md) | `import binary;` | 大小端定宽字段、全宽 uint64、ZigZag、无符号变长整数和重叠复制 `[partial：已写待验]` |
| [`framing`](docs/framing.md) | `import framing;` | 三种长度前缀、帧上限与分块解码 `[partial：已写待验]` |
| [`checksum`](docs/checksum.md) | `import checksum;` | CRC-32、CRC-32C、Adler-32 与分块合并 `[partial：已写待验]` |
| [`utf8`](docs/utf8.md) | `import utf8;` | Unicode 标量编解码与跨块校验 `[partial：已写待验]` |
| [`uri`](docs/uri.md) | `import uri;` | HTTP 引用解析、转义与有序表单 `[partial：已写待验]` |
| [`csvstream`](docs/csvstream.md) | `import csvstream;` | 分块读写分隔文本、引号与记录限额 `[partial：已写待验]` |
| [`yamlconfig`](docs/yamlconfig.md) | `import yamlconfig;` | 单文档 YAML 配置子集 `[partial：已写待验]` |
| [`flags`](docs/flags.md) | `import flags;` | 命令行选项、重复参数与帮助 `[partial：已写待验]` |
| [`heap`](docs/heap.md) | `import heap;` | 稳定最小和最大优先队列 `[partial：已写待验]` |
| [`timer`](docs/timer.md) | `import timer;` | 显式推进时间、取消和周期调度 `[partial：已写待验]` |
| `datetime` | `import datetime;` | 不可变 Joda-Time 风格日期时间、格式化、解析、固定偏移、时长 |
| `cron` | `import cron;` | 五字段 cron 解析与下一次触发计算 |
| `cli` | `import cli;` | ANSI/真彩色样式、表格、进度条、Spinner、光标与超链接 |
| `stopwatch` | `import stopwatch;` | 单调毫秒秒表：链式 start/stop/reset/restart、lap、秒与浮点秒 |

`fs`、`io`、`os`、`sync`、`server` 和后端限制见[完整目录](docs/libraries.md)。共用源码不等于各后端已经验证；Wasm 仍为实验项。[库存变动](examples/StockDelta.wang)、[分块校验](examples/PartChecksum.wang)和[订单链接](examples/OrderLink.wang)都不需要网络。

```wang
import datetime;
import cron;
import cli;
import stopwatch;

fn main() {
    let watch = stopwatch.start_new();
    let now = datetime.now();
    Io.Println(now.format("yyyy-MM-dd HH:mm:ss"));
    Io.Println(cron.next("*/15 * * * *", now.to_epoch_ms()));
    Io.Println(cli.bold("wang"));
    Io.Println(watch.elapsed_ms() >= 0);
}
```

**外部官方库**是独立 Git 仓库，不是 submodule，也不 vendor 进主仓库；主仓库
只跟踪目录清单与同步脚本。

| 库 | 状态 | AOT | 用途 |
|---|---|---|---|
| [`wang-redis`](https://github.com/neko233-com/wang-redis) | implemented | 可用 | 基于 TCP 的 RESP2 客户端、离线 RESP 编解码 |
| [`wang-cache`](https://github.com/neko233-com/wang-cache) | implemented | 可用 | 进程内 TTL 缓存 |
| [`wang-guava`](https://github.com/neko233-com/wang-guava) | implemented | 可用 | Guava 风格字符串、前置条件、集合、Stopwatch、令牌桶限流 |
| [`wang-dborm`](https://github.com/neko233-com/wang-dborm) | partial | 连接池/builder 可用；wire 未实现 | 连接池、Session、Repository SQL builder；仅内存驱动 |
| [`wang-mysql`](https://github.com/neko233-com/wang-mysql) | partial | Linux x86_64 VM/native | 本地工作树实测文本查询、参数绑定、二进制结果与事务；不支持 TLS 或 SHA-2 完整认证 |

每个外部库都按 Go module 的方式消费，可写 tag 或本地路径：

```toml
[dependencies]
redis = { git = "https://github.com/neko233-com/wang-redis", tag = "v0.1.0" }
```

```powershell
.\scripts\sync-libraries.ps1          # 克隆缺失仓库
.\scripts\sync-libraries.ps1 -Pull    # 拉取并快进已有仓库
wang task test-builtin                # 内置包测试
wang task test-libraries              # 清单全量 VM 测试，缺库即失败
wang task native-libraries            # 同上，使用 native
```

目录清单在 `libraries/libraries.json`（27 条）；用法、状态与库规则见
`docs/libraries.md`。“implemented”表示测试与解释器/AOT smoke 都通过，不代表库
README 里所有 planned 项都已实现。历史记录中 4 个独立库逐库通过三项验证，另缺 23 个仓库，清单全量门禁未通过；这不是当前候选的验收结果。

`wang-otel` 是监控入口：counter / gauge / histogram、span 与 OTLP-ish JSON
序列化已落地；OTLP/HTTP 网络导出为 `[partial]`。`wang-bytemsg233` 与 `wang-qcp`
是无 `wang.toml` 的 Go 仓库对应的 Wang 侧子集实现，不是上游 SDK 移植。

清单中的历史 tag 不能证明本地改动已发布，部分仓库仅有本地版本。消费方可固定
tag、commit 或本地 `path`；验证未发布改动应使用本地路径。
`libraries/wang-datetime`、`libraries/wang-cron` 与 `libraries/wang-cli` 是冻结的
历史镜像，权威源码在 `crates/wang-core/stdlib/`。

## 热重载与模块替换

两套机制：

1. **整工程 watch 热重载**：`wang run app.wang --watch` 文件变化后重建，在语句边界换入新 program；`hot var` 全局跨重载保留。
2. **`.wanglib` 模块替换**：`wang build-lib` 写 WBC `wanglib/1` 容器（`WANGWBC1`，运行时 `wbc/1`）。以替换语义装载时安装新的 WBC 代际，`hot var` 值保留。

```powershell
wang run app.wang --watch
wang build-lib examples/hotpatch -o build/hotpatch.wanglib
wang run build/hotpatch.wanglib
```

设计边界：替换是**整模块**，不是 C# `partial` 式新旧同名类型共存，也还不是按函数粒度替换 AST。模块被替换后旧函数消失——这是刻意选择，让热更行为可理解。

## 打包模式

```powershell
wang build app.wang --mode server -o build/server
wang build app.wang --mode app    -o build/app
wang build app.wang --mode lib    -o build/app.wanglib
```

- `server`：默认原生构建；Windows 使用控制台子系统。
- `app`：Windows x64 MSVC 本机原生构建使用 GUI 子系统，不打开控制台。仍执行 Wang 的 `main`，不附加窗口或 GPU 宿主。
- `lib`：输出 `.wanglib` 热更归档（默认 format 2 = wanglib/1 混合 AOT；format 1 源码归档已废弃）。

每次 native/Wasm 构建写 `wang.pack.json`；`.wanglib` 写 `<stem>.pack.json`，包含 package、mode、target、source_files、entry_module。

## 可观测性

```powershell
wang pprof examples/Tour.wang --top 8
wang pprof examples/Tour.wang --json
wang analysis examples/Tour.wang --json
wang analysis app.wang --serve --addr 127.0.0.1:19999 --idle-timeout 60
```

- `wang pprof`：按函数统计 inclusive wall time；仅解释器；不是 CPU 采样。
- `wang analysis`：状态、存活堆槽位、实时函数栈、profile、错误详情、捕获的 stdout；`--serve` 暴露逐行 JSON 命令（`snapshot`、`heap`、`stack`、`profile`、`status`、`quit`）。
- 堆计数是容器/对象槽位，不是 RSS/字节数。
- AOT/Wasm 尚未暴露这些端点。

## 性能

Release 构建 AOT（`--backend native --no-plugins`）与同机 Go 对比；完整表格与
口径见 `docs/benchmarks.md`。

- 递归（fib(30)，调用密度）：与 Go 持平，1.00×。
- 整数/浮点递归循环（1e8 次）：落后 Go 2.13×。
- Channel 往返（10 万次，一个回显 task）：Go 的 1.48×。
- 朴素字符串拼接 + 插值：Go 的 7.36×；这是当前支持路径里最弱的一项，且 workload
  刻意反复整串复制（两侧都是二次方复杂度）。
- 历史基准表中标有 `[unsupported]` 的项目没有 AOT 实测数据，不代表当前支持范围。
- 关插件 AOT 二进制 0.14 MB，对照 Go 1.59 MB（JSON 密集型 Go 二进制 2.60 MB）。

## UI 与 GPU

UI 层刻意不放进 `wang-core`。同级 `../wang-gui` 的控件、事件、虚拟检索和 GPU 后端全用 Wang，通过系统 FFI 调用 Win32 与 OpenGL。macOS、Linux 后端仍为 `[planned]`。不要与早期 Rust 实验混淆。[`wangui`](https://github.com/neko233-com/wangui) 是独立 Rust crate，提供 32-bit framebuffer、即时模式图元、按钮、标签、60 fps 窗口循环；已有 demo 与 Windows/Linux/macOS CI。Wang 宿主绑定与 wgpu/WebGPU 后端为 `[planned]`。

目标是做一个 MyGo 精神的小型、可 hack 官方 UI/GPU 库：足够做工具和游戏 UI，但不把语言运行时变成引擎。

## 嵌入：C ABI

`crates/wang-embed` 对外提供稳定 C ABI，用于在引擎或独立宿主里挂载 Wang。导出 9 个
`wang_embed_*` 函数：`abi_version`、`init`、`shutdown`、`eval`、`load_bytecode`、
`call`、`register_host_fn`、`hot_reload`、`set_error_cb`；`abi_version = 1`。
多实例、domain 重载、单线程协作调度由嵌入测试套件覆盖（8/8）。共享
`wang_embed.dll` 体积 3.58 MB。

边界：跨 C 边界传容器值、真实 Unity WebGL 构建仍为 `[blocked]` / `[planned]`；
当前桥接只覆盖标量、字符串与宿主函数回调。

## 移动端：Android 与 iOS

`wang build-lib --target android|ios` 会把平台元数据写进 `.wanglib` 头。桥接源码在 `mobile/android`（Kotlin + JNI C）与 `mobile/ios`（Swift + bridging header），走 `wang-host` C ABI；App 需用 NDK/Xcode 构建，嵌入 VM，并实现模块安装、签名与回滚。

平台合规是硬约束：

- **Android** 允许在平台/Play 政策范围内动态加载代码；宿主仍需处理签名、存储、更新完整性。
- **iOS** 不允许 JIT，并限制下载可执行代码。任何 `.wanglib` 热更都必须符合 App Store 对解释型脚本、随包/签名资源的规定；每种发行模式都需要法务/产品评审。Wang 不绕过平台政策。
- 安全默认值是：AOT 主程序 + 本地签名业务模块；远程补丁分发必须按目标商店当期规则评估。

## 官网、分发与交叉编译

- 官网：[wang.neko233.com](https://wang.neko233.com)，Cloudflare Workers 静态资产。
- 部署只允许 `cf` CLI；本仓库禁用 `wrangler`。
- 下载区自动选择 GitHub 直连或镜像（`ghfast.top`、`gh-proxy.com`），旧版本可选。
- 安装器保留 `versions/v<version>/` 与 `current` 切换，支持 `--list` / `--use` / `--rollback` 回滚；`wang update` 可在托管安装上更新、切换或回滚版本。Windows 同时支持 PowerShell 7（`pwsh`）与 Windows PowerShell（`powershell`）；`install.cmd` 优先 `pwsh.exe`，否则回退 `powershell.exe`。
- Linux 发布产物为静态自包含（`x86_64`、`aarch64`；musl 仅为内部实现细节，不是用户可选变体）；Windows 为 MSVC x64/ARM64；macOS 为 arm64/x64。所有门禁通过前不发布。
- 资产命名固定为 `wang-<version>-<target>.msi`（Windows）或 `.tar.gz`（Unix），安装器依赖该命名。

## 安装

**公开下载：**看 [GitHub Releases](https://github.com/neko233-com/wang/releases)。已发布的 [v0.1.0](https://github.com/neko233-com/wang/releases/tag/v0.1.0) 使用旧后端，按[该版本的说明](https://github.com/neko233-com/wang/blob/v0.1.0/README.md)使用；先用同一发布的 SHA256SUMS 核对资产。Windows x64 公开包是 ZIP，不是 MSI。

**当前补丁版本：1.0.3**。请[从源码构建](#从源码构建)或使用匹配的发布资产；可以[在本机打包 Windows MSI](docs/install.md#3-msi-本地出包)，无需 GitHub Actions。该指南中的历史 v1.0.0 解包结果不代表 1.0.3 通过安装、升级或回滚验收。

## 从源码构建

环境：Rust stable、编译运行时所需的 C 工具链（Windows 用 MSVC，Unix 用 `cc`）。交叉编译另需目标平台编译器；可选的 Wasm 冒烟需要 Node.js。

```powershell
cargo build
.\target\debug\wang.exe version
.\target\debug\wang.exe run examples\Hello.wang
.\target\debug\wang.exe run examples\Tour.wang
.\target\debug\wang.exe check examples\Hello.wang
.\target\debug\wang.exe test examples -j 8
.\target\debug\wang.exe format examples --check
```

Cranelift 原生 AOT 二进制与显式 VM 打包：

```powershell
.\target\debug\wang.exe build examples\Hello.wang --target native -o build
.\build\Hello.exe

# 高性能网关：编译掉插件 bootstrap
.\target\debug\wang.exe build-bin --backend native examples\Hello.wang -o build\gateway --no-plugins

# 显式打包解释器
.\target\debug\wang.exe build-bin examples\Tour.wang -o build\vm --backend vm
```

在本机 Windows x64 MSVC 上，普通独立构建可显式启用私有 COFF 符号改名。服务器模式保留控制台子系统，应用模式保留 GUI 子系统：

~~~powershell
.\target\debug\wang.exe build-bin tests\fixtures\PrivateSymbolPublicParity.wang --mode server --backend native --no-plugins --private-symbols -o build\private-labels
.\target\debug\wang.exe build-bin tests\fixtures\PrivateSymbolGuiParity.wang --mode app --backend native --no-plugins --private-symbols -o build\private-labels-app
~~~

默认关闭，只改名符合条件的非公开本地函数。这不是加密，不改变公共 ABI 或程序启动方式。必须使用默认自链接器及 `--no-plugins`；不支持替换链接器或重定位设置、构建钩子、交叉目标、VM 包、监视构建或备用运行时、裁剪、增量编译、构建会话或发布。仍生成基本打包信息，但不输出保留报告或符号映射。

用解释器和原生产物运行同一个 SIMD 示例：

```powershell
.\target\debug\wang.exe run examples\Soa.wang
.\target\debug\wang.exe build-bin examples\Soa.wang --backend native --no-plugins -o build\simd
.\build\simd\soa.exe
```

Wasm（可选实验目标，本轮不维护）：

```powershell
.\target\debug\wang.exe build examples\Tour.wang --target wasm -o build\wasm
node tests\wasm_smoke.mjs build\wasm
```

WebSocket 双进程回显：

```powershell
# 终端 A
.\target\debug\wang.exe run examples\WsEcho.wang
# 终端 B
.\target\debug\wang.exe run examples\WsClient.wang
```

## CLI

用上面的 `point.wang` 做静态查询，无需运行入口。以下命令对应当前源码，以[语言基础与验收状态](docs/foundation.md)为准，不代表旧版 CLI 已具备这些功能。

```powershell
wang check point.wang --json
wang layout point.wang --type Vector3 --json
wang symbols point.wang --json
wang ir point.wang --json
wang capabilities --json
```

同一检查工程中，不同模块的同名类型要按类型键区分，不能只看显示名。类型键和布局指纹都不是持久存档 ID。`ir` 只展示带类型的语句控制流图，供工具观察分支、循环和返回路径，不能直接执行，也没有替代 Cranelift 后端。

| 命令 | 用途 | 状态 |
|---|---|---|
| `wang run [PATH]` | 解释执行；`-w/--watch` | `[implemented]` |
| `wang check [PATH]` | 解析 + 类型检查 | `[implemented]` |
| `wang format [PATH]` | 保守格式化；`--check` | `[implemented]` |
| `wang build [PATH]` | `--target native\|wasm`、`--mode server\|app\|lib`、`--all` 工作区成员 | `[implemented]`（wasm `[experimental]`） |
| `wang build-bin [PATH]` | Cranelift AOT 二进制；`--backend native\|vm`、`--no-plugins`、`--target <triple>` | `[implemented: 核心子集]` |
| `wang build-lib [PATH]` | `.wanglib` 归档；`--target server\|android\|ios` | `[implemented]` |
| `wang pprof [PATH]` | 函数 profile；`--json` | `[implemented]` |
| `wang analysis [PATH]` | 堆/栈/profile/错误；`--serve` | `[implemented]` |
| `wang test [PATH] [FILTER]` | 递归 `*.test.wang` 发现；`@Test` 函数；`-j`、`--all`、`--native`（不支持计入 unsupported，不回退 VM） | `[implemented]` |
| `wang task [NAME]` | `wang.tasks.toml` 运行器 | `[implemented]` |
| `wang new PATH` | 脚手架包；`--template default/plugin`、`--lib` | `[implemented]` |
| `wang new PATH --template extension` | [语言扩展插件](docs/language-extensions.md)，用 Wang 包添加类型方法，不依赖运行时热更宿主 | 已写待验 |
| `wang get` / `wang add` | Git 依赖解析；`--update` 重新解析并刷新 `wang.lock` | `[implemented]` |
| `wang clean` | 清理 build/dist | `[implemented]` |
| `wang docker init/build/run` | 容器工作流 | `[partial]`（`build/run` 未在 Docker 机器实测） |
| `wang version` | 版本 | `[implemented]` |

## 仓库结构

```text
wang/
├── Cargo.toml                  # workspace: wang-core / wang-aot / wang-cli / wang-host / wang-wasm
├── wang.tasks.toml             # 任务运行器定义
├── .cargo/config.toml          # musl 静态链接基线
├── crates/
│   ├── wang-core/
│   │   └── src/
│   │       ├── lexer.rs        # 词法、字符串、注解
│   │       ├── ast.rs          # AST + 注解元数据
│   │       ├── parser.rs       # 解析器（公共契约）
│   │       ├── checker.rs      # 类型检查 + 反射元数据
│   │       ├── interp.rs       # VM、reload、profiler/analysis 钩子
│   │       ├── builtins.rs     # 标准库分派
│   │       ├── wanglib.rs      # .wanglib 打包/打开
│   │       ├── manifest.rs     # wang.toml / wang.lock / Git 缓存
│   │       ├── net.rs          # TCP/UDP/WebSocket
│   │       ├── logging.rs      # 官方日志
│   │       ├── profiler.rs     # pprof 采样
│   │       ├── analysis.rs     # 运行时分析
│   │       ├── formatter.rs    # wang format
│   │       ├── testing.rs      # 并行 @Test
│   │       ├── tasks.rs        # wang.tasks.toml
│   │       └── wasm_bundle.rs  # Wasm bundle
│   ├── wang-cli/src/main.rs    # CLI 入口
│   ├── wang-aot/src/lib.rs     # Cranelift AOT 后端（build-bin）
│   ├── wang-aot/src/runtime.c # 原生字符串/打印/插件运行时
│   ├── wang-aot/src/simd.rs   # int32x4 运算与字节缓冲区读写
│   ├── wang-cli/src/bundle.rs  # VM bundle trailer + 内嵌负载
│   └── wang-wasm/src/lib.rs    # Wasm ABI 导出
├── examples/                   # hello、tour、class、coroutine、mn、linq、thread、tests、async、gc、interface、logging、ws...
├── docs/                       # 语言参考、stdlib、AOT、Wasm、热更、打包...
├── libraries/                  # 清单 + 独立官方库仓库（非 submodule）
├── openspec/                   # capability 规格 + change 提案
├── site/                       # 官网、文档页、Wasm playground
├── scripts/                    # 安装器、站点构建/部署、AOT 验证
├── deploy/                     # Cloudflare Worker 静态资产配置
└── editors/                    # Rider / IDEA、VS Code、OpenIDEA 和 TypeScript
```

## 最小示例

```wang
@version("1")
class Player {
    name: string;
    hp: int;
}

fn greet(p: Player) -> string {
    return "Player({p.name}, hp={p.hp})";
}

fn main() {
    let p = new Player { name: "Neko", hp: 100 };
    io.println(greet(p));

    let xs: List<int> = list.new();
    for i in 1..6 {
        xs.push(i * i);
    }
    io.println("list len={xs.len()}");

    let doc = json.parse(r#"{"name":"wang","stars":5}"#);
    io.println("json name={json.as_string(json.get(doc, "name"))}");
}
```

已知边界：`for` 当前只支持 `for i in 0..n`，没有 for-each；泛型类（`class Box<T>`）与泛型函数（`fn identity<T>(value: T) -> T`）按类型擦除在解释器与 AOT 工作，约束尚未开放，内置容器已泛型化。

## 状态与路线图

见[稳定性计划](PLAN.md)与[逐项缺口清单](docs/roadmap.md)。语言版本取自 Cargo workspace，不是业务包版本或插件 ABI。

1. 恢复可重建环境，修复格式化崩溃，拦截不完整的测试结果。
2. 逐项比较解释器与 Cranelift 的输出、诊断和状态，补齐原生覆盖缺口。
3. 验证内存、并发、带负载热更、宿主隔离及目标平台的打包和回滚。

语言扩展和引擎演进单独规划，不替代稳定性验收。

## 已知限制（不要忽略）

- `1.0.3` 工作区包含本文所述解释器、AOT 子集、嵌入 ABI 与工具链；它不是生产引擎，下列若干后端面仍是 `[planned]` / `[partial]`。
- 原生网络支持仍有限，不能从解释器的结果推断 WebSocket 或 TLS 可用。部署前请按目标平台核对 [AOT 说明](docs/aot-cranelift.md)。
- Wasm 没有网络，也没有并行调度；`wang func` 是单线程 FIFO 任务队列，`time.sleep_ms` 是协作让出点，不是真实延迟。
- `.wanglib` 是整模块替换，不是按函数替换；AOT 宿主解释器默认内嵌在可执行文件里，`--no-plugins` 可完全移除。
- `app` 打包模式仍是控制台程序，没有窗口/GPU 宿主。
- Android/iOS 桥接源码已在 `mobile/`；App 仍负责打包、签名与商店审核。平台标记的 `.wanglib` 是热更单元。
- `wang docker build/run` 已接线，但未在有 Docker 的机器上实测。
- 用户泛型、闭包、enum、`Result`/`Option`、所有权/借用尚未实现。
- formatter 是保守的按行规范化，不是完整 AST pretty-printer。

## 文档索引

- `docs/language-reference.md` — 语法、类型、语句、表达式。
- `docs/stdlib.md` — 标准库签名与示例。
- `docs/benchmarks.md` — Wang vs Go：AOT 计算、协程、Channel、内存与二进制体积。
- `docs/libraries.md` — 官方库清单、依赖写法与边界。
- `docs/aot.md` — Cranelift 与宿主集成边界。
- `docs/interface.md` — interface 与动态分派。
- `docs/logging.md` — 官方日志。
- `docs/docker.md` — 容器工作流。
- `docs/mobile-hot-update.md` — Android/iOS `.wanglib` 契约。
- `docs/packaging.md` — server/app/lib 模式与 `wang.pack.json`。
- `docs/pprof.md` — 函数性能分析。
- `docs/analysis.md` — 运行时分析与 NDJSON 端点。
- `docs/wasm.md` — Wasm bundle 与 JS API。
- `docs/unity-webgl.md` — Unity WebGL 单线程 VM 接入。
- `docs/hot-reload.md` — watch 热重载与 `.wanglib` 替换。
- `docs/cross-compilation.md` — 六目标发布矩阵。
- `docs/self-check.md` — 最近一次深度自检与剩余缺口。
- `openspec/project.md` — 范围、约束、capability 地图。
- `openspec/specs/<capability>/spec.md` — 规范行为。
- `openspec/specs/stdlib-platform/spec.md` — UUID/密码学/压缩/HTTP 签名与平台边界。
- `openspec/specs/aot-plugin-host/spec.md` — AOT 宿主插件契约（桌面运行时已实现，硬化待补）。

## License

MIT，版权所有 (c) 2026 neko233-com。详见 `LICENSE`。

仓库：https://github.com/neko233-com/wang
