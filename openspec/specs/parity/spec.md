# parity — 解释器与原生后端一致性矩阵规格

> 主线只比较 VM 解释器和严格 Cranelift 原生执行。WBC `.wanglib` 归档、自包含 VM 包和嵌入宿主另验实际消费（旧源码归档已移除）；Wasm 单列为实验目标。

## Purpose

> 范围：逐项核对语法、类型、内置库和工具链的真实支持范围。
> 基准为 `wang run`，原生使用 `wang build --target native` 或 `wang build-bin --backend native`。
> `wang build --target wasm` 仅单列 `[experimental]` 结果，不参与主线通过数。
> 不含：BlackEngine、所有权/借用模型、LSP、未来异步状态机。
> 实现依据：`crates/wang-core/src/{lexer,parser,checker,interp,builtins,host,net}.rs`、
> `crates/wang-aot/src/lib.rs`、`crates/wang-aot/src/runtime_types.c`、`crates/wang-wasm`。
> 矩阵必须按本次提交、操作系统、架构和工具链记录结果，不沿用已退役 wang2cpp 的历史通过数。旧参数只保留[拒绝契约](../native-source-export-retirement/spec.md)，不是可执行的对照面。

## Requirements

### Requirement: parity 约束

各执行面 MUST 保持公开能力行为一致，否则显式拒绝并记录缺口。

#### Scenario: 声明某项跨后端一致

- **WHEN** 声明某项跨后端一致
- **THEN** 必须提供对应的可复现证据。

**parity 约束与验证依据**

**1. 完整性判据（唯一口径）**

**每项已公开能力必须列出解释器和严格原生模式的行为。无法对齐时必须显式拒绝并记录诊断，不得把未支持、未运行、静默降级或默认占位值记作一致。**

- 解释器是语义基准。Cranelift 必须独立编译并运行实际原生产物；不允许用 VM 回退代替。
- 涉及 `.wanglib` 的支持声明必须由 `wang run` 或兼容嵌入宿主实际装载并执行 WBC 归档（`WANGWBC1` / `wanglib/1`）；显式 VM 自包含包须运行其生成的可执行文件。两者均与解释执行源码对照，并单列证明，不计算为新的后端或原生通过。
- Wasm 如参与验证也以解释器为准，实验目标的结果不计入主线通过数。
- 共享 checker 产出的语法与类型错误，各适用执行面必须同文本、同 span。
- 运行期拒绝必须结构化：构建期 `UnsupportedFeature` 或运行期带 Wang 侧位置的诊断，不允许只抛原生异常或返回零值。

**2. 状态词汇表（矩阵单元格只能取这五态）**

| 状态 | 含义 |
|---|---|
| `一致` | 适用执行面 stdout / 退出码 / 诊断对齐；有实跑证据 |
| `不一致: <描述>` | 同一份程序在不同面产出不同结果或不同诊断；记录差异现象 |
| `显式拒绝: <错误文本>` | 该面不支持，但构建期或运行期显式报错，错误文本可复现 |
| `未实现: [planned]` | 解释器自身也未暴露，或属规划项；附规格/文档入口 |
| `未验证: <依据>` | 本次审计未实跑该面；依据源码桩 / 文档 / 相邻探针推断，下次审计补探针，不得凑数记 `一致` |

**3. 分维度**

- **A 语法**：词法、声明、语句、表达式、控制流、协程/通道、异步、泛型、extern。
- **B 类型系统**：原始类型、`struct` 紧凑值和 `class` 引用、`int32x4`、复合容器、动态类型 any、只读契约、数组、泛型擦除、`byte[]`/`memview`。
- **C 标准库命名空间**：io/fs/os/json/yaml/math/time/random/thread/channel/task/net/ws/http/reflect/容器方法/string 方法/Simd/soa/uuid/crypto/compress/datetime/cron/cli/stopwatch/log/mock/parse_*/assert/panic。
- **D 工具链**：run/check/format/test/build/build-bin/wasm/build-lib/pprof/analysis/new/init/get/add/task/docker/交叉目标/LSP。

**4. 证据要求**

- 每条矩阵行必须指到：源码位置（文件:行）、探针路径（`build/parity/src/<probe>.wang`）、或可复现命令。
- 一致项必须保存输出字节与退出码的独立对照证据。随机 UUID 核对格式与版本位；时间戳只去掉约定前缀；并发输出分别核对完整事件集合和各 worker 的事件顺序。
- 拒绝类能力必须抓真实错误文本，不允许凭文档推断。旧 `build-cpp` / `--emit-cpp` 的非零退出且不生成输出由 `removed_cpp_entry_points_are_rejected` 回归用例覆盖。
- 生成物放在已忽略的 `build/parity/`，不提交；探针源码或可复现命令必须留在仓库，不能依赖未检入的本机脚本。

**5. 缺口编号与严重度**

| 级别 | 定义 |
|---|---|
| P0 | 影响真实项目落地：静默错误、核心构造不可用、任务完成判定错误 |
| P1 | 只影响特定场景：单个内置未接线、某后端类型缺失、文档口径漂移 |
| P2 | 体验：诊断文案不一致、未暴露的标准数学函数、规划项 |

缺口编号：`PARITY-P0-1`、`PARITY-P1-1` …… 编号只增不改；修复后在矩阵行改状态，不删号，条目保留"已修复 + 回归用例 + 遗留边界"。

已修复（2026-12-10）：`PARITY-P0-1`（未绑定 extern 构建期拒绝，回归用例 `extern_unbound_fails_with_function_name`；FnRef 传递路径未拦截）、`PARITY-P0-2`（`Task.Join()` 完成状态对齐，回归用例 `Task.Join::launch_join_completes_and_state_visible`；不复制任务返回值）。

**6. 审计入口命令**

```powershell
# Windows x64 工作区根目录，PowerShell 7.4+；仅在集中验收阶段运行
$wang = './target/debug/wang.exe'
& $wang test . --strict -j 8
if ($LASTEXITCODE -ne 0) { throw "VM suite failed" }
& $wang test . --native --strict -j 8
if ($LASTEXITCODE -ne 0) { throw "native suite failed" }
# 单程序差分，分别保留进程退出码和原始输出字节
& $wang build-bin examples/Tour.wang --backend native -o build/parity
if ($LASTEXITCODE -ne 0) { throw "native build failed" }
& $wang run examples/Tour.wang > build/parity/vm.txt
$vmCode = $LASTEXITCODE
& ./build/parity/tour.exe > build/parity/native.txt
$nativeCode = $LASTEXITCODE
$vm = (Get-FileHash build/parity/vm.txt).Hash
$native = (Get-FileHash build/parity/native.txt).Hash
if ($vmCode -ne 0 -or $nativeCode -ne $vmCode -or $native -ne $vm) { throw "tour parity failed" }
```

**7. 边界**

- 语言没有终点：本规格与 `docs/parity.md` 是当前快照 + 缺口编号，不是"100% 完成"声明。
- 设计差异（例如 Wasm 单线程调度）须标明范围与原因，不能混入已对齐计数。套件必须分别报告通过、跳过、失败与 unsupported 文件数。
- 本规格不授权改源码；发现的缺陷进缺口清单，由对应车道修复。

### Requirement: R2-builtin-catalog — 核对内置包
官方包目录 MUST 与内置注册表、真实源码和测试文件一一对应，区分已运行和未支持的后端。

#### Scenario: 目录漂移
- **WHEN** 目录漏登一个内置包或测试路径无效
- **THEN** 回归检查失败并报告包名。

### Requirement: 集合谓词跨调用边界
Cranelift native MUST 将集合谓词结果转换为调用目标签名要求的布尔表示，不允许因运行时槽为 i64、布尔形参为 i8 而触发验证器错误。

#### Scenario: 直接传递 Has
- **WHEN** 将 Map.Has 或 Set.Has 结果不经中间局部变量直接传给接收 bool 的函数
- **THEN** 命中和未命中的结果都与 VM 一致，且能用 native 编译自举编译器。

### Requirement: 字符串赋值保留已有引用
Cranelift native MUST 保持字符串值语义。只有能证明当前缓冲区独占时才允许原地拼接；参数、字段、集合读出值、局部副本及插值的源值都不得被改写或提前释放。

#### Scenario: 泛型特化键与声明共用初值
- **WHEN** 编译器从声明标签初始化局部字符串并循环追加多个类型参数
- **THEN** 声明标签和先前保存的键不变，多次实例化的 IR 和 C 输出与 VM 相同。

#### Scenario: 循环和分支中的别名
- **WHEN** 循环中按条件保存局部字符串，然后通过 `+=` 或 `s = s + rhs` 继续拼接
- **THEN** 获取快照之后的追加不改变先前快照，不论追加是否触发扩容。
