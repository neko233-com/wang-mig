# selfhost — Wang-in-Wang compiler and interpreter

Status: **self-rebuilding subset compiler, not the complete Wang CLI.**
[`Compile.wang`](../docs/selfhost-compiler.md) emits typed IR or C11. After the
initial native seed, three generations rebuild using only the previous
compiler and a C toolchain. C matches across Windows x64 and Linux x86_64;
binaries match within each platform. Run
`pwsh -NoProfile -File ./selfhost/gates/compile.ps1` from a VS developer pwsh.
Pass a project directory or a `wang.toml` for offline path dependencies.
`check` type-checks a library without a main. `--entry` is project-relative;
`--profile` selects the root module policy, and `--stdlib crates/wang-core/stdlib`
supplies standard package sources. The compiler rebuilds from `selfhost/project`
with the actual fs and os packages. Without a standard library directory the
minimal bootstrap reader remains available. Generic functions and classes
are specialized by their inferred type arguments in the C11 subset.
With local wang-cache and wang-guava checkouts add `-WithLibraries` to the
gate to verify their tests and a combined application. Add
`-WithProtocolLibraries` for the independent MySQL and Redis test suites. No Git fetch or hooks.
Pass `--package name file.wang` after `c` or `ir` to link an explicit source package.
For every conformance suite, add `-Conformance` to the compiler gate. The
gate compares each C file with the seed output and runs the linked result,
checking actual per-file counts against the VM. JSON, ordered objects, queues,
numeric functions, SHA-1/SHA-256 and Base64 are selected by reachable calls;
on Unix link generated math code with `-lm` and threaded RPC with `-pthread`.
The standalone TCP/UDP tests use real loopback sockets. Frame-only programs
omit the socket and worker runtime.
Use `test-c` or `test-ir` for entry-file tests instead of main. The gate checks
the unmodified binary, stopwatch, cli, cron, datetime, server and sync packages, including
their generated test vectors and a package mutation that must fail the
corresponding assertion. The compiler supports typed nested arrays, including
contextual literals and shared writes. The lexer itself indexes the scalar
array returned by `Split("")`. These compiler features are not claims about
the separate subset interpreter or the full Rust CLI.

Named tasks use system threads. Channels and cancellation tokens retain
identity; typed arrays are copied across thread boundaries. The generated
sync runtime selects primitive families by reachability. Link with
`-pthread` on POSIX. See the [compiler limits](../docs/selfhost-compiler.md).

The separate interpreter entry `Main.wang` has 17 golden cases and a
meta-interpretation check (case10). Full contract:
[`docs/selfhost.md`](../docs/selfhost.md).

## What it implements

- `Lexer.wang` — integers, string literals (subset escapes), identifiers,
  `+ - * / % ( ) { } = ; , < > <= >= == != ! : . ->`, `//` comments; explicit error
  on unsupported characters.
- `Parser.wang` — `let`/`var` (optional type annotation), `return`, `if`/`else`,
  bounded `while`, typed `fn` params/return, `struct` definitions, `new` literals,
  field access, `list.new()/map.new()` and method calls, strings, comparisons,
  precedence, parentheses → `Node` tree with flat RPN expressions.
- `Eval.wang` — pure `(program, env) -> value` evaluation over a tagged `Value`
  (int64/string/list/map/struct); only local `Map`/`List`, step budget (100,000
  default), call depth cap 8, no globals, no clock, no randomness. Public
  `eval_program` still returns `int64`; `Flow` adds `val: Value`.
- `Modules.wang` — explicit-path source merge and `use "relative.wang";`
  text-level includes (depth cap 8). Not Wang's real import semantics.
- `Main.wang` — `os.args()` → load/merge → parse → eval → one result line.
- `front/Graph.wang` — separate AST-based file graph with per-module aliases,
  cycle checks and dependency-first order. The separate evaluator does not load named packages; the compiler resolves linked and project packages.
  See [graph verification](../docs/selfhost-parse-bootstrap.md#31-自举前端文件图).

Simple `var` assignments, integer compound assignments (including `%=`), unary `-`/`!` and loop-local `break`/`continue` are executable. The gate also verifies invalid control flow, immutable assignment, remainder by zero, and 17 self-parse summaries.

Values: early `return` value, else last executed bare expression; `let`-only
programs produce `0`. Strings concat with `+`, compare with `==`/`!=`, and are
truthy when non-empty. List/map containers are reference values mutated in place.
Details and boundaries: [`../docs/selfhost-grammar.md`](../docs/selfhost-grammar.md). Conditions: `0` false, nonzero true. Functions see only
their parameters; top-level `fn`s are hoisted; no recursion/closures.

## Run

From the Wang repository root (`target/debug/wang.exe` required):

```powershell
$w = ".\target\debug\wang.exe"
& $w check selfhost\Main.wang
& $w run selfhost\Main.wang -- selfhost\cases\case7_func\Input.wang   # 14
& $w run selfhost\Main.wang -- selfhost\cases\case9_module\Input.wang # 21
pwsh -NoProfile -File ".\selfhost\runner.ps1"
```

Direct `& .\selfhost\runner.ps1` is blocked by this machine's execution
policy; use `-ExecutionPolicy Bypass`.

Fixed-point / collector / logging gates (all read-only except temp files):

```powershell
pwsh -NoProfile -File ".\selfhost\gates\stage_fixedpoint.ps1"
pwsh -NoProfile -File ".\selfhost\gates\compile.ps1"
pwsh -NoProfile -File ".\selfhost\gates\collector_logging.ps1"
```

`stage_fixedpoint.ps1` builds native AOT of `Main.wang` and asserts, for every
golden case, `stage1 (Rust-hosted) == stage2 (native AOT) == host == expected`,
then re-runs the meta case for stage-3 identity. `collector_logging.ps1` runs a
real pinned-clock logging fixture in both backends and byte-compares SHA256,
plus repeated `MemoryModel.wang` runs.

## Golden corpus

Each `selfhost/cases/<name>/` has `Input.wang` (subset), `Host.wang`
(equivalent full Wang program), `expected.txt`. `runner.ps1` requires
`selfhost == host == expected` and exit 0 on both sides.

| Case | Feature | Result |
|---|---|---|
| case1_arith | arithmetic | 7 |
| case2_let | let variables | 5 |
| case3_nested | parentheses | 18 |
| case4_div | division | 6 |
| case5_ifelse | if/else + comparisons | 14 |
| case6_while | bounded while | 10 |
| case7_func | fn + call + return | 14 |
| case8_nested_call | nested calls (depth 2) | 25 |
| case9_module | `use` text include | 21 |
| case10_meta_interp | stage-3 meta-interpreter (decodes a core-instruction tape) | 14 |
| case11_string | strings: concat/compare/function arg | 2 |
| case12_var_typed | `var` + type annotations | 12 |
| case13_struct | `struct` + fields | 7 |
| case14_list | `list.new/push/get/len` | 12 |
| case15_map | `map.new/set/get/has` | 16 |
| case16_combined | struct with list/map + typed fn | 12 |

Step-budget overflow, merge purity and comparison operators are covered by
in-memory tests instead (a non-terminating host program cannot be a golden).

## Test suites

```powershell
& $w test tests\SelfhostGate.test.wang -j 1
& $w test tests\SelfhostGate.test.wang -j 1 --native
& $w test tests\SelfhostExtended.test.wang -j 1
& $w test tests\SelfhostExtended.test.wang -j 1 --native
& $w test tests\SelfhostGrammar.test.wang -j 1
& $w test tests\SelfhostGrammar.test.wang -j 1 --native
```

Result: 4 + 8 + 8 tests PASS in both interpreter and native (2026-12-11).

## Acceptance gates

```powershell
pwsh -NoProfile -File ".\selfhost\gates\zero_gc.ps1"
pwsh -NoProfile -File ".\selfhost\gates\prune_modules.ps1"
pwsh -NoProfile -File ".\selfhost\gates\collector_logging.ps1"
```

All three PASS as of 2026-12-11. Details, including unverified items, in
`selfhost/gates/README.md` and `selfhost/gates/collector_logging.md`.

## Remaining gaps

The evaluator uses explicit-path merges and text includes. The compiler resolves
local files and supports classes, methods, typed lists and string-key maps.
It does not provide general package linking, user-defined generics, a full
standard library or a replacement for the Rust CLI.
