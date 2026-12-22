# Checked source deadline tasks on Windows x64

The fresh, non-watching Windows x64 MSVC source command can admit one bounded int32 worker: a sole immutable int32 parameter is passed to Task.AfterMs, the worker immediately waits for its exact local timer through method Join, asserts the readiness and returns that same parameter. This is not a general typed continuation. The directly named global-free main in one import-free file must launch the named worker once, immediately await the same immutable binding, and only return or print the int32 result. A directly named source inherits its enclosing package's effective default module ceiling. Directory invocation, named profiles, hosted/attached executors, reload, archives, and native build cannot use this source authority.

The stock source route runs the checked worker through one owned scheduler. While its timer is pending the worker is free. A committed candidate is still private until the ledger and the original Windows timer/worker resources are physically retired. A negative delay fails without registering a timer. The root starts an independent two-second monotonic observation budget at its checked await; a result cannot bind if observation or retirement misses that budget. After failure, a distinct two-second cleanup budget attempts cancellation and retirement of those same resources. These are bounded waits, not OS scheduling, preemption, or four-second wall-time guarantees. If physical cleanup cannot be proved, the executable reports the original failure and a separate cleanup diagnostic, then terminates while retaining custody. It does not return a value, run the continuation, or offer a reusable VM.

The timer's valid input range remains 0–60,000 ms. A valid 60,000 ms timer in this particular stock root is cancelled by the earlier observation deadline; the stock failure path does not wait 60 seconds for ordinary timer completion. The bounded fixture checks timeout and no output before the 45-second test-process ceiling, without a forced timeout flag, clock modification, or injected test budget. This does not redefine general Task.AfterMs, synchronous Join, SleepMs, or configured waits in other executors. The existing no-plugin native private fixtures and measured alternate role objects do not establish stock native support.

## Removed cold archive format

The legacy `WANGLIB\x02` cold typed-archive deployment frame has been removed
together with the old `WANGLIB\x01` source archive. The checked typed deadline
source route above remains source-only on Windows x64 MSVC; `build-lib` now
emits only `WANGWBC1` / `wanglib/1` WBC containers and does not carry the
typed cold root grant. A source change must pass the full checked source
preflight as a new program. There is no archive fallback for typed cold roots.
