# Wang 1.0.0 能力缺口与验收路线图

> 基础重构以 [25 项契约](foundation.md) 和 [主线 F0–F5](../PLAN.md) 为准。以下历史顺序与计数用于定位旧缺口，不代表当前版本状态。

> 最新执行入口为 [Wang 语言项目总计划](../PLAN.md)。本页保留历史问题及验收条件，既有测试数字不代表正在修改的候选。按[本地交付规则](parallel-delivery.md)在 Foshan 分工并行，受影响的组验证通过后才正常快进 `main`。
> [长期架构决策](implementation-policy.md)：优先解决真实业务。“自托管”指 Wang 自己编写库、工具和 App。正式语言底座用 Rust，Linux 静态 musl；不要求编译器和运行时改写。

## 2026-12-13 底座验收顺序

1. **跨平台原生运行时**：Windows x64 和 Linux musl x86_64 的严格套件已无 unsupported；Linux 新增日志、整数所有权、裸指针与相应入口裁剪，见 [Kiri 验证](aot-cranelift.md#35-linux-hosted-运行时)。后续验证真实外部函数调用、完整负载类型与结构化日志。macOS ARM64 仍需 Apple Silicon 实跑，交叉检查不是运行证据。
2. **库与工具自托管**：以 Rust 版 Wang 为正式入口。先盘点宿主原语与可迁移的库逻辑，用 `.wang` 实现库和工具，在 VM 与严格 Cranelift 上核对行为、错误、权限和按需打包，单列真实归档消费和实验 Wasm 证据。保留可替换的前端、IR、诊断及 ABI 边界。历史[子集编译器三代重建](selfhost-compiler.md)只说明研究进展，不是当前交付范围。
3. **按需打包**：按模块验证 `--prune` 和 deny，分别证明引用被拒与产物不含目标域的初始化、数据和依赖。函数明细只作调试。VM 包仍携带完整宿主，不算按需裁剪。
4. **语言对标**：对照 [Go 1.27 泛型方法](https://go.dev/doc/go1.27#language) 与 [C# 11 的列表模式、泛型数学和原始字符串](https://learn.microsoft.com/en-us/dotnet/csharp/whats-new/csharp-version-history#c-11)，分别建立正例、类型错误、跨后端结果及编辑器用例；已有类似语法也需逐项验证。
5. **库边界**：以 [Go 标准库目录](https://pkg.go.dev/std) 对照编码、Unicode、时间、文件、进程、并发、网络、测试与诊断的行为覆盖。通用能力逐包验证可裁剪性；MySQL、Redis、Kafka 等依赖外部服务的客户端保持为[独立官方库](libraries.md)，分别验收协议、超时、取消、重连和实服互通。不能按包名或测试总数宣称全面对等。

> 最新范围见 [主线计划](../PLAN.md) 和 [测试分组与严格执行](testing.md)。下表是历史问题和长期验收条件，单个回归通过不代表整项签收。

> 2026-12-12。当前语言版本 **1.0.0**，不是旧时间轴中的 0.1。版本基线、实测失败、修复顺序与量化门禁见 [PLAN](../PLAN.md)。本页回答“还欠什么、怎样算补齐”，不把路线图当发布说明。

依据 [OpenSpec 索引](../openspec/project.md)、[语言参考](language-reference.md)、[VM 与原生差分](parity.md)、[官方库](libraries.md)及当前工作区。每行编号对应一个规格目录；点击名称查看完整需求。表中任务均未签收，**待复测不等于未实现**。P0 先修，P1 在稳定签收前补证，P2 是候选扩展。标为 P2 的子项不因所在行优先级升级。W1–W6 见 PLAN §6。

## 1. 语言、类型与运行时

| ID · 优先级 · 负责 | 能力 | 缺口或待裁决点 → 最小验收 |
|---|---|---|
| L01 P0 W2 | [language-core](../openspec/specs/language-core/spec.md) | 规格 R3 将 `async/await` 写成普通标识符，lexer 已识别；总览与正文对 `go`、短名也有冲突。生成关键字对照表，锁定保留字、`wang func`、分号字段、全称类型、插值、优先级、入口参数和退出码，正反例一致 |
| L02 P0 W2 | [type-system-generics](../openspec/specs/type-system-generics/spec.md) | 固化整数宽度、字面量收窄、有符号混算、浮点特殊值、`as`、数组推断、`any`、只读视图及泛型擦除边界；检查期拒绝非法写入和类型漂移，运行时不误转型 |
| L03 P0 W2 | [interpreter](../openspec/specs/interpreter/spec.md) | 定义溢出、零除、短路、求值顺序、参数别名、嵌套字段写回、栈深和容器越界；debug/release 同结果或同诊断，调用栈定位 Wang 源码 |
| L04 P1 W2 | [interfaces-contracts](../openspec/specs/interfaces-contracts/spec.md) | 跨包动态分派、参数/返回签名、同名方法和可见性；错误实现检查期拒绝，正确调用命中实际类型 |
| L05 P1 W2 | [annotations-reflection](../openspec/specs/annotations-reflection/spec.md) | 明确普通元数据和有执行语义的注解边界，消除未知注解静默失效；逐端核对目标、参数类型、顺序、跨包和热更后旧元数据失效 |
| L06 P1 W2 | [extensions](../openspec/specs/extensions/spec.md) | 方法与 UFCS 自由函数同名、导入冲突、接收者求值次数和私有性；验证合法调用只求值一次，歧义有定位 |
| L07 P1 W2 | [linq](../openspec/specs/linq/spec.md) | 命名谓词、空集合、稳定顺序、链式调用、跨包函数引用；复测 native 的谓词与 `Map.values`，不能把命名引用写成已支持闭包 |
| L08 P0 W1 | [gc-memory](../openspec/specs/gc-memory/spec.md) | 引用计数回收无环对象，强环可泄漏；量化别名、临时串、循环重绑定、模块卸载的存活量。无环负载回基线，强环提供可复现边界与断环方案 |
| L09 P0 W1 | [ownership-memory](../openspec/specs/ownership-memory/spec.md) | 解释器已有部分原语，不代表完整借用模型。按 N05 复核 rc/weak/arc、arena、释放后访问和跨线程传递；禁止悬垂访问、重复释放和静默泄漏 |
| L10 P2 W1 | [gc-free-mode](../openspec/specs/gc-free-mode/spec.md) | “无收集器”不等于“零分配”；设计热路径分配预算、逃逸、跨区引用和静态拒绝，运行时计数器交叉验证 |
| L11 P0 W1 | [coroutines](../openspec/specs/coroutines/spec.md) | 等待、阻塞扩容、父子任务退出、任务错误传播、通道关闭、取消与 join 竞争；单线程和多 worker 均有确定完成条件，退出后不残留任务 |
| L12 P1 W2 | [async-await](../openspec/specs/async-await/spec.md) | 现有 `async fn/await` 是同步求值；对嵌套、方法、main、非法上下文和后端拒绝逐项验收。真正挂起、恢复、结构化取消与调度器为 P2 |

## 2. 后端、热更与交付格式

| ID · 优先级 · 负责 | 能力 | 缺口或待裁决点 → 最小验收 |
|---|---|---|
| B01 P0 W2 | [parity](../openspec/specs/parity/spec.md) | 同输入对照解释器与严格 Cranelift 的状态、字节、退出码和诊断；实际消费 `.wanglib` 和显式 VM 包另计，Wasm 单列为实验结果 |
| B02 P0 W2 | [原生构建迁移](aot.md#consumers) | 复测 Cranelift 标准库、参数借用与逃逸、数组、日志、反射和扩展。BlackEngine 正式旧玩家尚不兼容；迁至受支持的宿主接口后验真实打包、快照和重载，不以旧工具维持并行链路 |
| B03 P0 W4 | [hot-reload-modules](../openspec/specs/hot-reload-modules/spec.md) | 整包替换已有基础；验证嵌套新增字段零值、默认值、删除告警、类型冲突、旧函数消失、并发活跃帧和切换失败保留旧状态。单模块增量及迁移钩子为 P2 |
| B04 P0 W4 | [wanglib-packaging](../openspec/specs/wanglib-packaging/spec.md) | WBC 容器（`WANGWBC1`/`wanglib/1`/`wbc/1`）校验魔数、ABI、target、section/整体摘要、镜像/程序/栈图/slab；旧 `WANGLIB\x01/\x02` 与 `--format` 已移除。签名 WBC 更新（`hybrid::update`，feature `publisher-archives`）校验受众/epoch/目标/ABI/严格 WBC/防回滚，生产信任提供者与受保护会话已落地，本机/模拟器/Kiri 验收即可；WBC capability 元数据（section 9）与 section 10 构建 profile 策略快照及 VM/Embed 安装前准入已落地；WBC extern 宿主回调绑定与 `wang-host` 路径式 C ABI `with_modules` / C 会话 ABI `wang_host_session_create_with_modules` 模块 allow-list 准入已落地；静态路径清单（section 12）与宿主 `host_policy` 预安装检查已落地；依赖闭包、跨版本布局校验与全语言 lowering 缺口仍待补齐 |
| B05 P0 W4 | [aot-plugin-host](../openspec/specs/aot-plugin-host/spec.md) | 分别验证 Cranelift 插件宿主及 `--no-plugins`；核验宿主负载来源、签名、ABI、在途请求和卸载时序。拒载时旧实例可继续服务，不能把内嵌 VM 称作原生插件执行 |
| B06 P0 W5 | [module-gating](../openspec/specs/module-gating/spec.md) | 配置继承、deny 优先、profile 透传、反射/动态入口与装载二次检查；负例触发 `E_MODULE_DENIED` 或明确装载拒绝，跨实例授权不互串 |
| B07 P1 W3 | [module-trimming](../openspec/specs/module-trimming/spec.md) | 分开证明不可调用和产物中不存在；比较模块清单、初始化器、数据、能力域依赖及体积，可达引用被裁项必须构建失败 |
| B08 P0 W3 | [ffi-dllimport](../openspec/specs/ffi-dllimport/spec.md) | 区分 FFI `ptr` 与未开放的通用 `*T`。校验实际参数、返回值、布局、调用约定、字符串生存期和未绑定 extern 间接调用；不支持的 ABI 明确拒绝，不伪造 0 |
| B09 P1 W3 | [build-profiles](../openspec/specs/build-profiles/spec.md) | 逐对照 server/app/lib、插件开关、产物元数据、缓存失效、独立目录运行；原生失败不回退，`--backend auto`、`build-cpp` 和 `--emit-cpp` 必须拒绝且不生成产物。本机 Windows x64 的 app 已使用 GUI 子系统，不等同窗口宿主 |
| B10 P2 W5 | [wasm-target](../openspec/specs/wasm-target/spec.md) | [experimental]。复核 Node 与浏览器加载、单线程 FIFO、阻塞操作拒绝、异常和 JS 值映射；不承诺网络或并行，发布前仍执行既定冒烟 |
| B11 P2 W5 | [mobile-hot-update](../openspec/specs/mobile-hot-update/spec.md) | Android/iOS target 标记不是 SDK。分别用 NDK/Xcode 构建桥接，验证值编组、生命周期、坏包回滚和设备实跑；发布合规另审 |
| B12 P1 W5 | [engine-runtime](../openspec/specs/engine-runtime/spec.md) | embed ABI 版本、多实例、回调错误、单线程降级和 shutdown/init 先验收；容器跨 ABI、Unity WebGL、组件注册/调度/复制和序列化钩子为 P2。GPU、窗口由外部引擎和 `wang-gui` 负责 |

## 3. 标准库与平台

| ID · 优先级 · 负责 | 能力 | 缺口或待裁决点 → 最小验收 |
|---|---|---|
| S01 P0 W1 | [stdlib-bytes](../openspec/specs/stdlib-bytes/spec.md) | N01：二进制缓冲区、零拷贝视图与独立切片的所有权；空、越界、非 UTF-8、含零字节和大包往返逐字节一致 |
| S02 P0 W5 | [stdlib-fs](../openspec/specs/stdlib-fs/spec.md) | 跨 VM/worker 授权、路径规范化、链接与替换竞争、同目录原子写、失败清理；越界与未授权分开诊断，旧文件不被破坏。跨进程锁、完整 locale 和宿主 VFS 为 P2 |
| S03 P0 W5 | [stdlib-io](../openspec/specs/stdlib-io/spec.md) | N03：Reader/Writer 句柄、短读写、seek、flush、EOF、关闭幂等、错误后回收。补轮询、文件观察与分散读写边界；重复打开关闭无句柄增长 |
| S04 P0 W1 | [stdlib-sync](../openspec/specs/stdlib-sync/spec.md) | N06：屏障代际、锁竞争、超时、原子 CAS、Once、等待组；多轮验证计数准确、写者可前进和失败可退出 |
| S05 P0 W2 | [stdlib-network](../openspec/specs/stdlib-network/spec.md) | TCP/UDP/WS 分客户端和服务端做回环，断连、拆包、半关闭、超时、端口复用、句柄回收和非文本载荷均有断言；区分解释器、native 及 TLS 拒绝面 |
| S06 P1 W2 | [stdlib-server](../openspec/specs/stdlib-server/spec.md) | N01 后验帧长限制、畸形帧、慢客户端、并发上限、背压、请求取消与优雅停服；队列有界，单连接失败不拖垮服务。集群接口为 P2 |
| S07 P1 W2 | [stdlib-serialization](../openspec/specs/stdlib-serialization/spec.md) | JSON/YAML 重复键、数字精度、转义、深度限制、空值、非法输入和往返；普通对象不擅自承诺有序，错误不返回伪造空对象 |
| S08 P0 W2 | [json-order](../openspec/specs/json-order/spec.md) | N04：独立有序模型的插入、覆盖、嵌套和往返；VM 与 Cranelift 的序列化字节一致，普通 JSON 行为不被改写 |
| S09 P1 W2 | [stdlib-platform](../openspec/specs/stdlib-platform/spec.md) | 覆盖数学边界、Unicode 索引、空搜索串 Replace、时间、随机、UUID、压缩、HTTP 明文与错误路径。区分 stored DEFLATE 和通用解压；HTTPS/WSS 不支持时必须显式拒绝，不允许明文降级 |
| S10 P1 W2 | [stdlib-crypto-parity](../openspec/specs/stdlib-crypto-parity/spec.md) | 已公开哈希、HMAC、编码接口逐算法跑标准向量与负例；分清非安全随机和密码学随机。Go 全量对等、密钥格式扩展为 P2 |
| S11 P1 W6 | [logging](../openspec/specs/logging/spec.md) | 级别、结构化字段、并发写入、滚动、磁盘满、权限不足和退出刷新；捕获控制台和文件，去时间戳后比对，日志不得包含凭证 |

## 4. 工具链、生态与运维

| ID · 优先级 · 负责 | 能力 | 缺口或待裁决点 → 最小验收 |
|---|---|---|
| T01 P0 W2 | [testing-runner](../openspec/specs/testing-runner/spec.md) | F02：文件与用例清单、重复名、过滤、显式跳过、超时、失败退出码、并发隔离；空跑、意外少跑、unsupported 均不能通过严格验收，自动生成 mock 为 P2 |
| T02 P0 集成 | [tooling-lsp](../openspec/specs/tooling-lsp/spec.md) | F01：目录环、负例、格式幂等、原始字符串及行尾不变；检查诊断 code/span、中文列号与 JSON 可解析。编辑器格式化跟踪 [在途变更](../openspec/changes/integrate-editor-formatting/proposal.md)，LSP 跳转/补全/重命名与调试器为 P2 |
| T03 P1 W5 | [task-runner](../openspec/specs/task-runner/spec.md) | 多项目发现、嵌套成员、循环依赖、任务转义、build 钩子失败和中断；每个成员只运行一次，on_fail 不覆盖原错误，未支持的 `--all` 组合明确拒绝 |
| T04 P1 W5 | [package-registry-git](../openspec/specs/package-registry-git/spec.md) | Git tag/rev/path、锁文件、分支边界、离线缓存、依赖环与并发更新；清缓存重建解析到相同提交，失败不损坏旧锁，不将本地路径写入可分发包 |
| T05 P1 W6 | [profiler](../openspec/specs/profiler/spec.md) | worker 聚合、递归计时、开销和 JSON 字段稳定；`wang-pprof/1` 含主函数与 worker，普通运行无插桩输出；AOT 插桩单独验证 |
| T06 P1 W6 | [runtime-analysis](../openspec/specs/runtime-analysis/spec.md) | 堆、栈、错误与 profile 快照互相对应；`wang-analysis/1`、heap/quit、断连和空闲退出回归。确认端点默认范围与脱敏，导出到真实 collector 才算 OTLP 打通 |
| T07 P1 W6 | [container-workflows](../openspec/specs/container-workflows/spec.md) | init 不覆盖用户文件；在真实 Docker 主机验 build/run、参数透传、停止、退出码和缺少 Docker 的明确诊断，不用生成 Dockerfile 替代实跑 |
| T08 P1 W3/W6 | [distribution](../openspec/specs/distribution/spec.md) | CLI 六目标与自研链接器矩阵分开记录。PE 基址、RVA、导入目录和大重定位回归；ELF 静态 musl、Mach-O 双架构实跑。版本校验从仅格式升级为 Cargo/CLI/tag 一致，安装、镜像校验失败、离线回滚和站点按 PLAN §10 验收 |

## 5. 跨规格缺口（不另造已实现的规格）

- **X01 P1 · W6 官方库**：[清单](../libraries/libraries.json)有 27 个外部库，不能据此声称 27 个均通过。当前工作区只有 redis/mysql/cache/guava 四个子目录；[任务配置](../wang.tasks.toml)的两条库任务也没有覆盖全部清单。先清点仓库、tag/commit 和缺失项，再逐库登记解释器、native 与真实服务端结果。先前记录的 `wang-orm` 缺失与 `wang-redis` API 差异需复测，禁止直接在主仓提交子库内容。
- **X02 P1 · W6 对外承诺**：清单中 8 个 partial 分开验收：`wang-orm` 关系与迁移；`wang-pg` TLS 与扩展查询；`wang-mysql` TLS、完整 SHA-2 认证和流式大结果；`wang-kafka` 传输与客户端；`wang-bytemsg233` 编解码与 schema；`wang-qcp` UDP、重传和会话；`wang-otel` 真网络导出；`wang-http` 网络与流式边界。P1 是核实承诺、补回归和标清边界，未承诺的协议扩展为 P2。Redis 不把 RESP2 子集称作完整客户端。
- **X03 P1 · W5/W6 内置包**：注册表、源码、目录和测试必须同步。新增纯 Wang [bigint](bigint.md)、[decimal](decimal.md) 与受限工程导入策略已写待验。保留原始十包回归；完整时区库和终端事件循环为 P2。
- **X04 P1 · 集成**：把 PLAN 的严格检查接入日常验证，存档失败样本、跨平台差异、性能历史与版本迁移说明。建立缺陷级别、受影响版本、安全修复通知及撤回机制。Rust 格式化和 clippy 先独立治理存量，再提议收紧门禁，不宣称已通过。
- **X05 历史研究，不计交付**：[selfhost](selfhost.md) 是子集。保留原型、参考实现和对照语料；当前不排编译器迁移或自举，不要求它接管正式工具链。

## 6. 语言还缺哪些表达能力 [planned]

**不以语法数量定义稳定。** 逐项写提案，先判断能否用现有组合表达，再决定是否加入。加入时同步语法、类型、解释器、Cranelift、格式化、诊断、文档、测试和迁移规则；涉及归档或实验目标时按各自边界验收。新关键字若会破坏旧标识符，不能直接塞进 1.x。

| 候选顺序 | 缺口 | 先决条件和判定题 |
|---|---|---|
| 1 | 枚举、带数据的变体、模式匹配 | 先定表示和穷尽性；漏分支、重复分支和序列化未知值如何诊断？ |
| 2 | 可恢复错误、`Result`、`Option`、错误传播、确定性资源清理 | 先定泛型约束与变体；能否区分缺值与合法零值，保证提前返回、取消、失败均只释放一次？ |
| 3 | 泛型约束、显式类型实参、推断失败诊断、擦除与特化取舍 | 先统一约束检查与接口分派；跨模块推断是否一致，递归实例化和二进制大小是否有上界？ |
| 4 | 一等函数、匿名函数、闭包与捕获、自动 mock | 先定按值/引用捕获、逃逸、线程传递与热更后旧代码寿命；闭包逃出作用域还能否安全调用？ |
| 5 | 集合遍历、迭代协议、解构与多返回值取舍 | 当前以区间循环为基线；先定 map 顺序、遍历中修改和提前退出清理，避免隐式分配 |
| 6 | 真异步、超时、取消、任务组、异步 I/O | 先定 task/channel 生命周期和状态机；挂起不占工作线程，取消不丢资源，禁止悄悄改变现有同步 await 语义 |
| 7 | 所有权、借用、显式内存区、可空指针或安全替代 | [旧版远景](../EVIDENCE.md#旧版远景)仅供追溯，按[现行契约](../PLAN.md#2-基础契约)独立评审；先证明失效引用被拒绝、跨 ABI 责任明确，再讨论暴露新语法 |

**范围边界**：不引入 tracing GC、宏系统、多重继承、第三套并发语法或中央包注册中心。窗口、GPU 和 BlackEngine 业务不进入 Wang 核心。未来计划不覆盖 [1.0.0 的验收顺序](../PLAN.md)。
