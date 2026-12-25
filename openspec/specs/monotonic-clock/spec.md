# monotonic-clock

## Purpose

Documents the existing checked monotonic microsecond clock and its default Windows x64 and hosted AOT boundaries. No absolute time or determinism guarantee is provided.

## Requirements

### Requirement: Process-local monotonic microsecond readings

`Time.NowUs()` MUST return nondecreasing elapsed microseconds from a process-local baseline established on first read on native VM, WBC archive runtime, default self-linked Windows x64 MSVC and hosted AOT (macOS/Linux/Windows). Implementations MUST publish one epoch safely across concurrent first callers. It MUST NOT replace wall time, change timer policy, or treat this observation as deterministic.

#### Scenario: Ordinary clock calls execute on the default PE and hosted AOT

- **WHEN** a checked ordinary Wang program reads the clock repeatedly before and after a sleep
- **THEN** the source VM, WBC archive runtime, fresh default Windows x64 PE and hosted native binaries report nondecreasing readings and an advance after sleep.

### Requirement: Private and allocation-free Windows clock

The Windows clock read MUST NOT cause a Wang arena allocation. A PE that does not need this implementation MUST NOT retain its two clock imports. Hosted AOT targets use an OS monotonic source (`CLOCK_MONOTONIC` on POSIX, QPC on Windows) with an atomic first-read epoch; AOT targets without a monotonic runtime implementation MUST fail explicitly at lowering.

#### Scenario: Private clock imports and policy

- **WHEN** default Windows images are built with and without a reachable call
- **THEN** only the image using the clock retains the two clock imports, the clock-only run incurs no instrumented Wang arena allocation, and an unproved deterministic clock read is refused.
- **AND** hosted AOT programs on macOS/Linux/Windows build, run and advance without requiring the default Windows self-linker.

### Requirement: Bounded conversion from counter ticks

The default Windows clock MUST convert elapsed ticks by integer floor without overflow and saturate rather than wrap at the signed 64-bit limit.

#### Scenario: Integer conversion edges

- **WHEN** elapsed ticks include submicrosecond values, wide remainders or values past the signed microsecond limit
- **THEN** the conversion floors representable values and saturates excess without integer wrap.
