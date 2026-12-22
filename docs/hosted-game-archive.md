# Windows / desktop Rust host: WBC game archive ticks

The Wang host `HostedArchiveSession` lets a native Rust game loop open a
caller-trusted `WANGWBC1` (`.wanglib`, `wanglib/1`) WBC archive from bytes and
invoke a chosen public synchronous zero-argument int32 export once per step.
It does not need a Wang `main` function, spin a watcher, or restart the
application's loop.

Between steps, pass the exact new WBC bytes to `apply`. `Committed` means the
VM installed the validated WBC generation together with compatible `hot var`
state. `Unchanged` means the exact image is already installed. A rejection
leaves the existing VM generation usable; the caller can continue stepping it
or submit corrected bytes. Legacy `WANGLIB\x01` / `WANGLIB\x02` bytes are
rejected before installation. A Rust unwind is not a rejection receipt; if the
caller catches one during a VM operation, this session is no longer usable.

This is the ordinary, unsigned WBC route. The caller establishes trust in the
bytes. It makes no claims about download or durable replacement, version
pinning, signed protected archives, preempting tasks, unloading native DLLs, or
physical-device acceptance.

## Optional C session ABI

The optional [C ABI 1 session header](../examples/host/wang_host_session.h)
wraps this same Rust WBC owner with `StdHost`. The independent session-version
symbol and session functions do not change the path-based WBC host ABI or
mobile wrapper. Dynamic consumers must resolve the new symbols separately.
`wang_host_session_create_with_modules` accepts a module/capability allow-list
and enforces it (along with the archive's section 10 profile policy) on open
and on every later `apply`; the default `wang_host_session_create` remains
unrestricted. `HostedArchiveSession::open_with_modules` is the matching Rust
owner entry point.

A token is a nonreused number within one loaded host-library instance, not
a pointer. Use and explicitly drop it on its creating thread; tokens cannot
survive unloading or be reused with another DLL instance. The SDK does not
create a watcher or management thread;
ordinary Wang execution keeps its existing semantics. A same-token reentrant
call returns BUSY; a stale or other-thread token cannot open or free a VM.
The SDK caps slots per owner thread and input size per span, not total
sessions or VM memory across the process. It copies input before VM
admission and retains no foreign input pointer. No runtime objects or
callback interfaces cross this ABI. Result codes distinguish commits, exact
no-ops, Wang rejection and step errors; failed create/tick never write their
output. On unwind-enabled builds, a caught Rust panic inside a live
operation poisons the handle, not a rollback receipt. Caught payloads are
dropped outside the registry; if their destructor itself panics, the process
aborts rather than leaking the payload or allowing an unwind through C.
The shipping Release profile uses panic=abort, so these catchable-unwind
results do not apply there. Ordinary process-exit operations, aborts and
unsafe third-party native code are outside this guarantee.

The C smoke source under `wang-host/tests/fixtures` is an authored consumer,
not a physical-device result. The SDK adds no protection, download or durable
replacement policy, worker preemption, or DLL unload authority.
