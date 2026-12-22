# non-gc-gate — Wang 非 GC 现状证据

> 本页是**现状 survey**，不是“完整 0-GC 证明”。所有数字来自 `target/debug/wang.exe` 实跑，不是规格推断。
> 状态口径沿用 `openspec/specs/`：`[implemented]` / `[partial]` / `[planned]` / `[removed]` / `[blocked]`。
> 采集脚本：`scripts/non_gc_gate.ps1`。脚本只读仓库、不写 git、不写入仓库；所有 fixture / 构建产物 / 原始日志写 `%TEMP%\nongc_gate`，每次运行先清空（幂等）。

## 1. 复现命令

```powershell
pwsh -NoProfile -File .\scripts\non_gc_gate.ps1
```

- 退出码：`0` = 无 FAIL（`[planned]` / `[blocked]` 不算 FAIL）；`1` = 至少一条 FAIL；`2` = 缺少 rg。
- 原始输出：`%TEMP%\nongc_gate\logs\*.log`（含每条命令、exit code、完整 stdout/stderr）。
- 末次实跑日期：2026-12-11。摘要：`11 PASS, 0 FAIL, 5 planned, 9 INFO, 1 blocked`，脚本退出 `0`。

## 2. 可用 / 不可用矩阵

| 能力 / 命题 | 状态 | 实跑证据（命令 → 数字） |
|---|---|---|
| 容器共享 `Rc<RefCell<Vec<Value>>>` | `[implemented]` | `rg -n` value.rs → L120/121/123 `Rc<RefCell<Vec<Value>>>` |
| 被动 `HEAP` 弱诊断槽 | `[implemented]` | value.rs L381/382/384 `Weak<RefCell<Vec<Value>>>`，L391 `static HEAP`，L416 `heap_live_count` |
| 无环值即时回收（无 GC） | `[implemented]` | 500 个无环 Node+list → `wang analysis ... --json` `live_slots=0` |
| legacy collector 符号（collect_cycles / w_gc_collect / gc.collect / GC_THRESHOLD 等） | `[removed]` | `rg ... crates` → 0 命中；全仓源码文件类型扫描 → 0 命中 |
| `gc.collect()` API | `[removed]` | `wang check` fixture → exit 1，`error: unknown variable \`gc\`` |
| `wang check --ownership` v0 `E_MOVE_USE` | `[implemented]`（partial） | bad → exit 1 + `E_MOVE_USE`；good → exit 0 + `ownership: ok` |
| 顶层 `var`（scalar）native AOT 与解释器一致 | 本构建一致（未复现历史差异） | interp `counter=2`，native `counter=2`，两者 exit 0 |
| 顶层 `var`（`List<int64>`）native AOT 与解释器一致 | 本构建一致 | interp `len=2`，native `len=2`，两者 exit 0 |
| 环引用自动回收 | 不存在 / by-design leak | 500 自环 → `live_slots=1000,1000,1000`（3 次），永不下降 |
| 运行时 `arena.*` builtin（解释器） | `[implemented]` | `wang run examples/OwnershipArena.wang` → exit 0，`after end len = 0` |
| `arena { }` 语句 / gc-free-mode N2 | `[planned]` | `wang check` fixture → exit 1，`expected ';' ... found identifier 'frame'` |
| `--gc=off` / `#nogc` 模块开关（N1） | `[planned]` | `wang run ... --gc=off` → exit 2，`unexpected argument '--gc' found` |
| 完整所有权（take / clone / var 参数 / `E_BORROW_ESCAPE`） | `[planned]` | 仅 v0 `E_MOVE_USE` 落地；见 `ownership-model.md` §4/§6、`gc-free-mode/spec.md` N8/N9 |
| 每帧 alloc/free 字节、零分配验证（`wang bench --alloc`） | `[planned]` / 未验证 | gc-free-mode N3/N6；本脚本未测 |
| AOT / wasm heap 遥测 | `[blocked]` | `docs/analysis.md` §Semantics and limits：只有解释器有端点 |
| BlackEngine `src/**/*.wang` 顶层 `var` | 0 命中 | `rg '^var\s' <BE>/src -g '*.wang'` → 0 / 110 文件 |
| BlackEngine 函数内局部 `var` | 存在（非全局） | `rg '^[ \t]*var[ \t]'` → 2005 行 / 110 文件 |

## 3. 关键数字原始摘要（末次实跑）

```text
1) rg -n --no-heading --color never '<collector pattern>' crates
   EXIT_CODE: 1, STDOUT 空 => 0 hit(s)
   rg -n ... -g '*.rs|*.c|*.h|*.hpp|*.cpp|*.cc|*.wang' '<pattern>' .
   EXIT_CODE: 1, STDOUT 空 => 0 hit(s)
   wang check gc_collect_call.wang => exit=1, error: unknown variable `gc`

2) rg value.rs =>
   120: Array(Rc<RefCell<Vec<Value>>>)
   121: List(Rc<RefCell<Vec<Value>>>)
   381: Array(Weak<RefCell<Vec<Value>>>)
   391: static HEAP: RefCell<Vec<HeapSlot>> ...
   416: pub fn heap_live_count() -> usize

3) wang check ownership_bad.wang --ownership
   exit=1, error: [E_MOVE_USE] use of moved value `a`
   wang check ownership_good.wang --ownership
   exit=0, ownership: ok (single-owner model)

4) wang run global_var.wang            => counter=2 (exit 0)
   wang build-bin global_var.wang --backend native --no-plugins -o <temp>/global_var
   <temp>/global_var/global_var.exe    => counter=2 (exit 0)
   wang run global_list.wang           => len=2 (exit 0)
   <temp>/global_list/global_list.exe  => len=2 (exit 0)

5) wang analysis cycles.wang --json  x3
   live_slots = 1000, 1000, 1000   (status=exited, exit_code=0)
   elapsed_ms = 5.4333 / 4.9134 / 7.7861
   500 self-cycles x 2 tracked slots each = 1000，三次完全一致
   wang analysis acyclic.wang --json
   live_slots = 0 (elapsed_ms=2.6488)

6) rg '^var\s' BlackEngine/src -g '*.wang'  => 0 hit(s), 110 files scanned
   rg '^[ \t]*var[ \t]' ...                => 2005 lines (function-local)

gap probes:
   wang run cycles.wang --gc=off  => exit=2, unexpected argument '--gc' found
   wang check arena_stmt.wang     => exit=1, expected `;` after expression; found identifier `frame`
   wang run examples/OwnershipArena.wang => exit=0, after end len = 0
```

`live_slots` 是 `HEAP` 弱注册表里仍存活的 Rc 容器/对象槽位数，**不是 OS RSS，也不是字节数**（`docs/analysis.md`）。所以第 5 条证明的是“没有自动回收环”，不是“内存占用数值”。

## 4. 明确缺口（不冒充已实现）

| 缺口 | 规格状态 | 说明 |
|---|---|---|
| 环回收 | `[removed]`（R3/R5） | 无 trial-deletion 收集器、无 4096 分配阈值、无 `gc.collect`。互持环设计内泄漏，活到进程退出。断环只能靠 `weak<T>` / 显式 arena。 |
| `--gc=off` / `#nogc`（N1） | `[planned]` | 当前 CLI 直接拒绝该参数。`docs/ownership-model.md` §5 另称旧开关“作废，不再保留”——两种口径都指向“不可用”，本页以实跑拒绝为准。 |
| `arena { }` 作用域（N2） | `[planned]` | 语法解析失败。**注意区分**：运行时 `Arena.Begin()/alloc()/end()` builtin 已能在解释器跑（`docs/ownership.md`），但那是 API，不是语句级 arena 区域；AOT 侧 docs 标 partial，weak 死亡路径 / arc 跨线程 `[unsupported]`。 |
| 零隐式分配检查（N3）、值类型（N4）、边界深拷贝（N5） | `[planned]` | 无 `E_ALLOC_IN_NOGC`，无 `wang bench --alloc` 实测。 |
| 每帧确定性 / 双模式 parity（N6/N7） | `[planned]` | 未验证；本脚本不跑帧基准。 |
| 所有权全面落地 | `[partial]` | `--ownership` 只做 v0 移动/use-after-move 静态检查；`take` / `clone` / `var` 参数修饰 / `E_BORROW_ESCAPE` 未触发。见 `openspec/specs/gc-free-mode/spec.md` N8/N9、`docs/ownership-model.md` §6。 |
| ownership-memory S1–S3 | `[planned]` | S1 显式句柄已落地（`rc/arc/weak/arena`），但分层内存、借用与跨模块移交、模块卸载 arena 整体释放仍 `[planned]`。 |
| AOT heap 遥测 | `[blocked]` | `wang analysis` 只接解释器；AOT/wasm 无端点，无法在 native 侧复现第 5 条计数。 |

**边界声明**：以上证据只说明“当前运行时没有 tracing GC / 收集器 API，无环值靠 Rc 即时回收，环按设计泄漏”。它**不**证明：零分配、无泄漏、每帧确定性、native 侧内存行为、或“语言层面完整无 GC”。行内任何“已支持”都以上表实跑命令为准；未跑的写“未验证”，缺能力的写 `[blocked]`。

## 5. 口径冲突（诚实标注，未替任何一方背书）

- 旧扫描未核验当时的 C++ 产物符号。该后端已删除；当前源码扫描仍不能替代 Cranelift 最终产物的符号检查。
- `BlackEngine/AGENTS.md` 写“AOT 不支持顶层 `var` 全局”（指代历史踩坑：全局 XOR 表 lazy 初始化在 native 下每次重建）。当前 `target/debug/wang.exe` 实测 scalar 与 `List` 两种顶层 `var` 都与解释器输出一致。可能是已修复，也可能是触发条件不同；本页只报实测，不断言该文档过时。

## 6. 未验证 / [blocked] 清单

- 未跑全量测试套件（按并行子 agent 纪律），未跑 release 构建；本页数字只对 `target/debug/wang.exe` 有效。
- `[blocked]` native/wasm 侧的存活槽位与 RSS 测量：无分析端点。
- 未验证 `wang bench --alloc`（取证时 `--help` 中无此子命令）。
- `[planned]` 环回收、arena 语句、零隐式分配检查、双模式 parity、完整所有权检查——均为缺口，不是“已实现”。

## 7. 相关规格

- `openspec/specs/gc-memory/spec.md`（R1/R2 implemented；R3/R5 removed）
- `openspec/specs/gc-free-mode/spec.md`（N1–N7 planned；N8 partial）
- `openspec/specs/ownership-memory/spec.md`（S1 显式句柄 implemented；其余 planned）
- `docs/ownership.md`、`docs/ownership-model.md`、`docs/analysis.md`
- `crates/wang-core/src/value.rs`、`crates/wang-cli/tests/cli_tools.rs::ownership_check_flags_use_after_move`
- `examples/MemoryModel.wang`、`examples/OwnershipArena.wang`