# close-stdlib-partial verification

Date: 2026-12-26. Evidence scope: macOS arm64 local + Linux Kiri pending for final commit.

## Implemented and tested

- `fs` POSIX cross-process lock: `crates/wang-cli/tests/fs_cross_process_lock.rs` (VM 2 tests passed locally; native branch enabled on Linux/Windows cfg).
- `fs` host VFS bridge: `crates/wang-core/tests/host_vfs_bridge.rs` → 1 passed.
- `fs`/`io`/`os`/`server` VM+native package tests:
  - Fs 22 VM / 22 native
  - Io 12 VM / 12 native
  - Os 12 VM / 12 native
  - Server 10 VM / 10 native
- [x] Full stdlib cohort: VM 4326 passed/1 skipped; native 4326 passed/0 unsupported.
- [x] Fast-check Batch: 6 passed (`build/fast-check/20261226-180625.log`).
- [x] Kiri Stable on `6bca31be`: VM serial/parallel 56871 passed, 2 skipped; native 56871 passed, 0 failed, 0 unsupported; matched true.
- Format/readme/capability gates: `wang format . --check` 1174 files 0 formatted; `check-readmes.ps1` 14 editions/182 switches; `check-capability-docs.ps1` passed.
- Catalog: `libraries/libraries.json` builtin packages 34 implemented / 0 partial.

## Release result

- `v1.0.2` published 2026-12-26: Release workflow `51935460200` success (all six platform build jobs + editors/packages + draft release); 15 assets; SHA256SUMS 14/14 OK; macOS arm64 and Kiri Linux x86_64 assets executed `wang version` = 1.0.2 and `examples/Hello.wang` = `hello wang, total = 10`.

## Residual scope (not partial package status)

- Full browser JS/Unity VFS adapter implementation remains an engine-side integration using the documented `native`/`bridged`/`masked` matrix and Rust `Host::sys_fs_bridge` hook; unbridged Web targets must mask or return explicit `Unsupported`.
