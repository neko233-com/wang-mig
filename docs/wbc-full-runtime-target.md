# WBC 全语言运行时目标架构

状态：目标设计，不是已完成实现。

## 0. 版本裁决（2026-12-21）

Wang 没有需要长期兼容的外部历史包，因此不保留“源码 wanglib/1 → hybrid wanglib/2”的版本演进叙事。最终发布规范重置为唯一的 **wanglib/1 = WBC 全语言二进制程序包**；不存在面向用户的 wanglib/2、`--format 1|2` 双格式或旧源码归档兼容承诺。

为避免开发期旧魔数和新格式互相误判，WBC 容器使用独立 wire magic（目标为 `WANGWBC1`），文档和 pack sidecar 的产品格式名仍为 `wanglib/1`、`runtime=wbc/1`。旧 `WANGLIB\x01` / `WANGLIB\x02` 只属于迁移期编译器内部实现和测试夹具；WBC 加载链闭合后连同 section 5 过渡 VM 载荷、CLI format 选择和旧读取分支一起删除，不做长期兼容层。

本文定义 Wang 替代 Unity IL2CPP + HybridCLR 组合时的生产级边界。当前 `hybrid::bytecode` 只是 WBC 标量/对象基础切片；在全语言 lowering、运行时桥接和差分门禁完成前，现有 format2 内嵌 VM 归档只能作为迁移期测试执行载荷，不能称为最终 WBC 分发，也不能作为保留旧格式的理由。

## 1. 与 IL2CPP / HybridCLR 的对应关系

| Unity/C# 方案 | Wang 目标 | 职责 |
|---|---|---|
| C# Compiler + Roslyn IL | Wang frontend + checker + WBC lowering | 编译期完成解析、类型检查、泛型实例化决策和 IR 降级 |
| HybridCLR interpreter / metadata | WBC runtime + WangMeta | 加载可移植 WBC、类型元数据、函数表、异常表、调试符号并解释执行热更代码 |
| IL2CPP AOT | Wang Native AOT / Cranelift backend | 对发布包内稳定热点生成目标平台机器码 |
| IL2CPP + HybridCLR 混合执行 | WBC baseline + optional native slab | 未 AOT 的函数走 WBC；已生成且 target/ABI 匹配的 native 段可直接执行，并可回退 WBC |
| CoreCLR/GC 与 C# 对象模型 | Wang runtime/value model + GC safepoint/stackmap | 字符串、集合、class、接口、异常、async 状态机、任务和跨边界句柄 |
| Assembly/DLL | `wanglib/2` 容器 + 签名 section | 模块、WBC、元数据、native 优化段、资源、版本和签名统一分发 |

WBC 单独只对应“可移植 IL + 解释器”部分。只实现字节码编码，不等于达到 IL2CPP + HybridCLR 的完整生产效果。

## 2. 发布物边界

对外只保留 `WANGLIB\x02`。旧的独立源码型 `WANGLIB\x01` 发布包不保留兼容义务；但其编解码当前仍是 format2 section 5 的过渡 VM 载荷，不能在 WBC 全语言运行时完成前直接删除。

format2 section 规划：

| ID | Section | 状态 | 用途 |
|---:|---|---|---|
| 1 | `wangmeta` | 已有 | 类型、字段、方法、布局哈希、泛型/接口元数据 |
| 2 | `wbc-scalar/1` | 已有 | 当前标量/基础对象 WBC 方法切片 |
| 3 | stackmap | 已有 | GC 引用槽和 safepoint |
| 4 | diagnostic source | 可选 | 诊断源码，生产包默认不写入 |
| 5 | `vm-source-archive/1` | 过渡 | 完整 checked/source VM 载荷，仅用于尚未 WBC 化的程序 |
| 6 | `wbc-program/1` | 待实现 | 全语言 WBC 程序段：模块、函数、常量池、异常表、调试映射和导入绑定 |
| 7 | `native-slab/<triple>` | 待实现 | 可选 AOT 机器码与符号/重定位信息；iOS 下载热更不启用 |
| 8 | assets | 可选 | 资源索引或资源包 |
| 9 | signature | 待实现 | 证书链、整包签名、anti-rollback 和权限声明 |

section 必须携带独立版本、长度和 SHA-256。未知 required section 拒绝加载；未知 optional section 可跳过。

## 3. `wbc-program/1` 最小表结构

所有多字节整数使用小端；所有长度有上限；字符串使用 UTF-8 并记录字节长度。

1. **Module table**：模块 ID、名称、入口标记、导入边、模块策略哈希。
2. **Type table**：闭合类型、泛型实例、数组、可空/联合、函数签名和布局哈希。
3. **Function table**：函数 ID、模块、名称、签名、寄存器数、参数映射、异常表、调试行号、代码段偏移。
4. **Constant pool**：整数、浮点、字符串、字节串、类型句柄、函数句柄和静态数据。
5. **Import table**：宿主函数、Wang 库函数、模块导出和能力名；按名称+签名+能力版本解析。
6. **Code section**：固定或紧凑变长指令编码；跳转目标使用指令偏移，加载期验证后可转内部 PC。
7. **Exception table**：try/catch/finally 范围、异常类型、处理 PC 和展开动作。
8. **Async/resume table**：await 点、状态机槽位、取消和调度恢复元数据。
9. **Debug section（可选）**：WBC PC 到 Wang 源文件/行/列、变量名和内联帧映射。

WBC 指令集必须版本化。加载器在执行前完成：magic/版本、容器摘要、签名、target、最低 host ABI、能力白名单、模块策略、寄存器类型格、确定赋值、跳转边界、调用签名、常量池边界、异常表和恢复点校验。

## 4. 全语言运行时能力清单

WBC 不能只覆盖算术循环。达到 Tour 和真实游戏逻辑至少需要：

- 字符串、字节串、格式化、UTF-8 边界和常用字符串内建；
- list、map/set、queue、tuple、record、class、interface、enum、inline sum；
- 泛型单态化或运行时类型实例化，避免 HybridCLR 式 AOT 泛型元数据补丁；
- 异常抛出、捕获、finally、错误值和堆栈映射；
- 闭包、upvalue、委托/函数值和动态分发；
- `async/await`、Task、调度器、取消、超时、join/when-all 和跨 await GC 引用；
- JSON/YAML/时间/随机/集合算法等标准库绑定；
- 文件、网络、存储、日志等宿主能力的权限声明和 C ABI 稳定绑定；
- 热更代际、旧帧保留、句柄代际、状态迁移、回滚和激活记录。

宿主对象继续使用稳定 `u64` 句柄跨 WBC/原生边界，句柄包含 generation，避免热更后悬垂引用和 ABA 复用。

## 5. AOT 与移动端策略

- WBC 是 Android/iOS 都允许的可移植执行基线；下载型热更包不以下载原生机器码作为主方案。
- Native AOT 段用于随 App 编译、签名和发布的性能热点；target triple、CPU feature、Wang ABI、布局哈希或运行时版本不匹配时回退 WBC。
- iOS 模拟器和 Android 模拟器（APK/JNI 或原生 C ABI harness）通过即可作为无真机签名/设备时的验收证据。
- release 移动构建使用严格模式：若存在未降级函数、缺失宿主能力、target 不一致或只能依赖过渡源码 VM 归档，则构建失败；debug/内部包可显式允许过渡载荷，并在 pack.json 标记 `vm_fallback=true`。

## 6. 完成定义

只有同时满足以下条件，才能删除 section 5 和公开源码归档执行链：

1. `wang build-lib --format 2 --target ios|android` 生成 `wbc-program/1`，不嵌入源码型 VM 归档。
2. `wang_host_run`、`wang run`、`ArchiveWatch`、`wang-embed` 和 `build-bin` 全部从 WBC 程序段加载。
3. Tour 与 VM 测试语料在 WBC 下通过；输出、异常、堆栈、取消和热更行为与当前 VM 对拍。
4. class、集合、字符串、JSON/YAML、async/Task 和模块策略有端到端测试。
5. iOS Simulator、Android emulator APK/JNI、热替换和回滚实测通过。
6. 包体、启动耗时、解释执行吞吐、AOT 命中率和内存占用有改前后基准。
7. 旧 `WANGLIB\x01` 独立发布包、CLI `--format 1` 和相关文档移除；内部测试夹具可直接构造 WBC，不再以源码归档作为生产中间格式。

## 7. 推荐实施顺序

1. 固化 `wbc-program/1` wire schema、版本协商、错误码和容器 section。
2. 建立 IR → WBC lowering 的函数级框架和差分测试 harness；先覆盖纯函数、控制流、类字段和集合。
3. 把标准库/宿主能力改为显式 import 绑定，避免 WBC 解释器反向依赖整个 CLI。
4. 迁移 async/异常/闭包/泛型和热更状态，逐类替换当前高层 IR 解释执行。
5. 接入 native slab 与 Cranelift parity；保留 WBC fallback。
6. 移动 release 严格模式、模拟器 CI、包体/性能基准和签名更新。
7. 删除公开 format1、section 5 源码载荷和端上二次 parse/typecheck 路径。

当前不能把第 1 步或现有 53 个 WBC opcode 宣称为“全语言一步到位”；第 2–6 步是编译器、运行时和移动工程的连续迁移专项。
