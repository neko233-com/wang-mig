# Collector split / logging — historical survey (2026-12-11)

> **Historical evidence, not current backend coverage.** References below to
> wang2cpp describe the retired tool, not a comparison to run today. See
> [the retirement contract](../../openspec/specs/native-source-export-retirement/spec.md)
> and [the current plan](../../PLAN.md) for VM and Cranelift acceptance.

This read-only survey did not modify `crates/`. Commands, measured outputs,
gaps and status labels below are from the recorded revision, not new results.

## 1. Collector split (GC)

**At the time of the survey: collector removed, not "split into a new component".**

`openspec/specs/gc-memory/spec.md`:

- R3-cycle-collect `[removed]` — trial-deletion collector removed on all three
  backends (interpreter / native AOT / wang2cpp). `collect_cycles`, `Live` edge
  analysis, root marking and container `clear()` unlink paths are gone.
- R5-collector-api `[removed]` — `gc.collect` and the allocation-threshold
  sweep (`ALLOCATED` + `GC_THRESHOLD = 4096`) are gone; check rejects
  `gc.collect()` as an unknown namespace, no silent no-op.
- R2-refcount `[implemented]` — `Rc<RefCell<...>>` containers; `value.rs`
  keeps only a passive `HEAP` weak-slot registry for `wang analysis`, which
  does not traverse edges or reclaim anything.
- R7-ownership-roadmap `[planned]` — value types / ownership / arenas are the
  long-term direction; cycles are leak-by-design until then.

Reproducible:

```powershell
$w = ".\target\debug\wang.exe"

# No legacy collector symbol survives anywhere under crates/.
rg -n "collect_cycles|w_gc_collect|WHeapRegistry|w_track_array|w_track_object|gc\.collect|ALLOCATED|GC_THRESHOLD" crates
# -> 0 matches (exit 1), verified 2026-12-11

# Current value model.
rg -n "Rc<RefCell<Vec<Value>>>|Weak" crates\wang-core\src\value.rs
# -> container variants + Weak diagnostic slots

# Behaviour smoke (no collection occurs; output is the reachable-field count).
& $w run examples/MemoryModel.wang
# reachable children=1
# plain len=2
```

`selfhost/gates/collector_logging.ps1` reruns all of the above and prints
`PASS (current state only)`.

**Gaps / 未验证:**

- Cycle reclamation: none; cycles leak for process lifetime by design. No
  benchmark for peak heap / 100k allocations (`R6` `[partial]`).
- Ownership / arena (`ownership-memory` S1/S2/S3, `gc-free-mode` N1-N7):
  `[planned]`; `--gc=off`, `arena { }`, zero-implicit-alloc checks do not exist.
- The only partial owner-side check is `wang check --ownership` (`E_MOVE_USE`,
  v0 `[implemented]` per `gc-free-mode` N8); not run here as a gate claim.

## 2. Logging

Sources: `openspec/specs/logging/spec.md`, `docs/logging.md`,
`crates/wang-core/src/logging.rs`, `crates/wang-aot/src/log_runtime.c`,
`scripts/log-parity.ps1`, `crates/wang-core/stdlib/tests/Log.test.wang`.

Reproducible and observed 2026-12-11:

```powershell
$w = ".\target\debug\wang.exe"
& $w test crates\wang-core\stdlib\tests\Log.test.wang -j 1
# result: 5 passed, 0 skipped, 0 failed, 5 total
& $w test crates\wang-core\stdlib\tests\Log.test.wang -j 1 --native
# native: 5 passed, 0 failed, 0 unsupported, 1 file(s)
```

The historical spec described interpreter / wang2cpp / Cranelift native support for:
five levels with gating, `{}` placeholders + count check, pattern/json formats
with fixed field order, console / file / rolling appender, injected clock and
byte-identical double runs.

**Gaps:**

- `info_fields` / `event` key order: `[partial]`. Interpreter `serde_json::Map`
  and wang2cpp `std::map` sort keys at parse time; insertion order is lost.
  Fixing needs a separate ordered-json data model, not a logging-only flag.
- Native `info_fields` / `event`: `[planned]`. `wang_log_record` in
  `crates/wang-aot/src/log_runtime.c` takes level, template and five string
  slots only — no fields object handle, so codegen reports unsupported.
- `stack` / `code` / `span` fields: reserved, not collected.
- Runtime error text with `<path>:<line>:<col>`: not unified across backends.

Evidence command for the native binding shape:

```powershell
rg -n "wang_log_record" crates\wang-aot\src\log_runtime.c
# void wang_log_record(ls_i64 level, WangStrL *tmpl, WangStrL *a0, ...);
```

Actual acceptance commands were added to `collector_logging.ps1` on
2026-12-11: a pinned-clock json logging fixture (`selfhost/gates/fixtures/log_accept.wang`) is run twice under the interpreter and once as a native AOT binary; all three produce SHA256
`8851CC65D907853EA9392B9AD142A2858A42B79ADBDBE6DB35D93E7FA08598F7`.
Repeated `wang run examples/MemoryModel.wang` prints the same `reachable children=1`
line. No runnable command exists for the missing key-order / native-fields
features; they are recorded as `[partial]` / `[planned]`, not as PASS.
