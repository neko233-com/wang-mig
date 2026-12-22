## Context

The Wang library already owns BoundedByteRead. Ordinary unbounded binary or textual reads cannot preserve R21. VM and native need the same checked file admission semantics. A desktop compiler may also target non-desktop platforms.

## Goals / Non-Goals

Implement desktop regular-file reads, reject unsafe paths and special files, keep content work bounded. Do not change the global allocator, silently route to unbounded APIs or change the ABI. No access to network device paths, no system policy changes.

## Decisions

Reuse Sys.FsReadHexLimited (64). Preserve the existing capability gates and constrain the accepted root. Traverse directories using held POSIX descriptors and inspect a no-follow, nonblocking leaf before reading. Retain the Windows handle checks and explicitly size long local paths. Validate 0..1048576 before allocating content, discard every partial result on failure, keep a single extra EOF probe. The Wang wrapper owns decoded bytes. Preserve unsupported target diagnostics.

## Risks / Trade-offs

The VM admits Windows, macOS and Linux x86_64/aarch64. Unsupported POSIX flag layouts return `Unsupported`. The native compiler admits Win64 MSVC, Darwin/macOS and GNU or musl Linux desktop targets for this builtin. Passing a target check alone does not verify host filesystem behaviour. [Verification](verification.md) separates runtime results from link checks.

## File ownership

Under `crates/`, VM admission lives in `wang-core/src/builtins/limited_file_read.rs`. Native POSIX admission lives in `wang-aot/src/posix_fs.inc`. Windows path admission is in `wang-aot/src/runtime_types.c`, with target gating in `wang-aot/src/lib.rs`. The shared fixture is `wang-core/stdlib/tests/fs/BoundedPathProbe.wang`.
