## Context

Use generated portable components in an owned temporary directory. Count
UTF-8 bytes separately from Unicode characters. Do not use caller-supplied
device prefixes, native FFI or external read tools.

## Decisions

Keep the one-handle binary contract from `add-bounded-file-read` unchanged.
An ordinary whole-file read of known test bytes only demonstrates a round trip.
The package verifier must reject out-of-range sizes before requesting content.
Both file paths recheck size and type after the read. The verifier uses the
held-file limit for at most 1 MiB and an ordinary read for larger accepted
files. No stat-based check can enforce that larger limit during concurrent replacement.

## Risks

Native and interpreted path ceilings differ. A test on macOS cannot confirm
Win32 filesystem behavior. Separate unsupported-native probes from the portable
test group so unsupported targets never count as a passing bounded read.
