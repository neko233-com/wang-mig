# Historical selfhost research gates

> **Not a product acceptance checklist.** The [current plan](../../PLAN.md)
> uses the Rust compiler and VM, with Cranelift for native code. The
> [selfhost prototype](../../docs/implementation-policy.md) emits C11 for its
> own experiments. It is not a replacement for the retired C++ exporter.
> The [hosted Linux script](../../scripts/verify-hosted-linux.ps1) still calls
> this experiment in `-Full` mode. That coupling does not make self-hosting a
> language requirement. The script still requests `g++`; its research
> compiler step calls `gcc -std=c11` on Linux. This is a source observation,
> not a clean-environment dependency test.

The additions below were written but **not run** when recorded. Commands
and results on this page describe that research snapshot only.

The compiler gate (not the historical zero-global interpreter gate) also covers
explicit interfaces, dispatch through a list and across modules, typed mocks,
module initialization and test isolation, scientific notation and uint64 display,
original math and logging suites, and a pinned-clock structured logger. The latter
compares both raw console streams, not just exit codes. Only the Linux-only case
in the mixed native-log suite may be skipped on non-Linux hosts.

All gates are local PowerShell; no `crates/` edits, no git writes.
Run from the Wang repo root with `target/debug/wang.exe` present.

```powershell
$w = ".\target\debug\wang.exe"
pwsh -NoProfile -File ./selfhost/gates/stage_fixedpoint.ps1 -WangBin $w
pwsh -NoProfile -File ./selfhost/gates/compile.ps1 -WangBin $w

pwsh -NoProfile -File ".\selfhost\gates\zero_gc.ps1"
pwsh -NoProfile -File ".\selfhost\gates\prune_modules.ps1"
pwsh -NoProfile -File ".\selfhost\gates\collector_logging.ps1"
```

Compiler generations run with a source-only working directory, no tools on
PATH and explicit --stdlib input. Only the generated child-process fixtures
receive a restricted PATH for pwsh on Windows and printf/cat on Linux. The
gate also checks typed map keys, read-only views, generic specialization,
file permissions, stream positioning and absence of unreachable host code.

The parallel fixture checks array snapshots, cancellation on a full and
an empty channel, non-consuming selection, and zero versus no value.
The gate also compiles sync.wang and its atomic vectors, checks that
atom-only tests omit task launchers, and compares TrySend and predicate
arguments. The historical comparison included a C++ path; only the VM and
Cranelift paths are current product backends.

The offline project gate always compares manifest and file builds of the compiler
and verifies scoped imports, module profiles and diagnostics. To include the
independent cache and guava checkouts, pass `-WithLibraries` to `compile.ps1`
or use `-Full -Libraries 'wang-cache,wang-guava'` with the Linux verification
script. For MySQL and Redis use `-WithProtocolLibraries`, or include both
`wang-mysql,wang-redis` in the Linux list. These checks use offline tests,
not a database daemon. Neither gate fetches missing library worktrees.

For the complete conformance tree add `-Conformance` to either invocation (use
`-Full` on Linux). The gate discovers `tests/conformance/**/*.test.wang`,
checks the generated runner IDs, order and target uniqueness against the original
source, compiles with the native seed and generation 3, compares C
bytes, then links and executes generation 3 output. These large suites use
`/Od` or `-O0`; compiler rebuilds and focused fixtures remain optimized.
The digest fragments in `selfhost/back/Codec.wang` must match the C runtime
in `crates/wang-aot/src/runtime_types.c`; the gate rejects stale fragments.

The compiler gate needs a VS developer pwsh 7.5+ on Windows. It calls `rebuild.ps1` for three compiler generations, builds the subset interpreter and parser with generation 3, compares real standard-library tests with the host, and mutates isolated compiler and package sources to rule out replay. See [results and limits](../../docs/selfhost-compiler.md). The interpreter and self-parse checks are separate.

| Gate | Script | What it proves | Status (2026-12-11) |
|---|---|---|---|
| 0-GC / no global var | `zero_gc.ps1` | No top-level `var`/`let` in `selfhost/*.wang`; check + both test suites green; AOT build of the interpreter; native x3 + interpreter stdout agree on 6 goldens | PASS |
| Reachability prune | `prune_modules.ps1` | Referenced module kept (2 modules), pruned/unreferenced absent (1 module), reference to pruned module is a compile error, `--profile` denial gives `E_MODULE_DENIED` | PASS; symbol-level artifact proof **未验证** |
| Collector split / logging | `collector_logging.ps1` | Legacy collector symbols absent; Rc + weak-slot model; `MemoryModel.wang` runs; log suite green on interpreter and native | PASS at the recorded revision; long-term ownership/arena + structured-field key order **未验证** |

`collector_logging.md` in this directory records the read-only source survey
and the exact gaps. `docs/selfhost.md` records the language subset boundary
and the full command/result matrix.
