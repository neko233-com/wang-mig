# macOS arm64 local evidence

## Original path and package checks

Run focused Wang commands from a fresh temporary working directory, using
absolute input paths. The local process guard owns and removes the directory.
The installation tests create disposable packages under its `.wang-tmp`.

| Input | VM | Native |
| --- | --- | --- |
| `crates/wang-core/stdlib/tests/fs/DeepPaths.test.wang` | 363 characters, 501 UTF-8 bytes | 349 characters, 487 UTF-8 bytes |
| `tools/wang-fetch/tests/Verify.test.wang` | 6/6, notice path 352 characters and 472 bytes | 6/6, 338 characters and 458 bytes |
| `tools/wang-fetch/tests/Package.test.wang` | 3/3 | 3/3 |

Each entry passed `wang check <input> --ownership`, `wang test <input> --strict`
and `wang test <input> --strict --native`. The ordinary binary tests include
NUL, invalid UTF-8, empty data and exact comparison. Four temporary symlink
substitutions of a slot, receipt, file or directory were also refused.
The updated `Fs.wang` was imported by source path in the private copies of
DeepPaths and VirtualPath to test the change before rebuilding the compiler.
These 12 tests passed in both modes.

An alternating native comparison of the bundled filesystem module and this
source used 9,000 normalizations of the same 16-component Chinese path per
sample. After a warm-up pair, baseline times in ms were 101, 99, 98, 97,
100, 101. Source times were 76, 76, 77, 72, 81, 89. The source snapshots
each UTF-8 segment directly and skips the ASCII device-name scan for a
non-ASCII leading byte. This measures lexical path handling only.

## File admission

Before loading package contents the verifier validates declared path roles,
64 KiB manifests, 4 MiB modules, 32 MiB aggregate code and 16 MiB notices.
It checks every path kind and exact size before and after reading. Through
1 MiB, `Verify.FileHex` reads through `Sys.FsReadHexLimited`. Larger accepted
sources, receipts and notices use an ordinary byte read. Their size checks
require a private, stable installation. Queue and index files use a separate
256 KiB byte limit before UTF-8 decoding.

## Release follow-up

The earlier macOS VM `Unsupported` and native Win64-only build failure
were reproduced before extending the reader. On macOS 27.3, Apple M4,
the [desktop Release probe](../desktop-bounded-files/verification.md)
passed exact-fit, zero-limit and excess-data checks through 1 MiB in both
modes. [Document and Verify](../wang-fetch-smart-http/verification.md)
passed 1/1 and 6/6 in each mode on that compiler. The path normalization
timings above are from the earlier source comparison.

The Win64 checked path now uses `TSysLocalPath`. The PE was cross-linked.
Execution of [Windows deep paths](../preserve-desktop-file-operations/verification.md)
and Linux file admission remains open.
