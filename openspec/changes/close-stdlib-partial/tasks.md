## 1. Contract and implementation

- [x] 1.1 Add platform capability matrix (`docs/platform-capabilities.md`) with native/bridged/masked modes for Web/engine targets.
- [x] 1.2 `fs`: POSIX `flock` lease in VM and AOT; `Host::sys_fs_bridge` host VFS hook; cross-process and bridge tests.
- [x] 1.3 `io`: reject unimplemented `rw` mode; document ordered gather/scatter, synchronous `async_*`, polling watch; keep VM/native tests.
- [x] 1.4 `os`: document host/environment locale contract; keep VM/native tests.
- [x] 1.5 `server`: finalize threaded contract, remove planned cluster/readiness claims from package contract; platform mask/bridge for Web.
- [x] 1.6 `libraries/libraries.json`: 34/34 builtin packages `implemented`; update docs/specs/ledger.

## 2. Verification

- [x] 2.1 `wang format . --check` → 1174 files, 0 formatted.
- [x] 2.2 `fast-check.ps1 -Paths '...'` → 8 passed (format, cargo check, wang-core lib, wang-aot lib/assets, host_vfs_bridge, fs_cross_process_lock, stdlib VM).
- [x] 2.3 `wang test crates/wang-core/stdlib/tests --strict -q -j 4` → 4326 passed, 1 skipped, 0 failed.
- [x] 2.4 same `--native` → 4326 passed, 0 failed, 0 unsupported (67 files).
- [x] 2.5 Fs/Io/Os/Server VM+native each 22/22, 12/12, 12/12, 10/10; `check-readmes` & `check-capability-docs` pass.
- [x] 2.6 `fast-check -Batch` on final commit → 6 passed (`build/fast-check/20261226-180625.log`); Kiri Stable on `6bca31be` → VM 56871/2 skipped, native 56871/0 unsupported.
- [x] 2.7 Release workflow v1.0.2 six-target assets and publish → workflow `51935460200` success; 15 assets published; SHA256SUMS 14/14 OK; mac arm64/Kiri linux x64 asset run passed.