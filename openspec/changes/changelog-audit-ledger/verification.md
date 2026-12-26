# changelog-audit-ledger verification

Candidate: 1.0.2 on 2026-12-26. Only commands actually run are listed.

## Completed

- `cargo test -p wang-cli --test changelog --offline` → 4 passed, 0 failed.
- `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Paths '...'` → 10 passed, 0 failed (`build/fast-check/20261226-171700.log`), covering format, workspace check, `wang-core` lib tests, `wang-aot` lib/assets, changelog test, CLI unit tests, host/embed tests, and `tests` Wang suite.
- `pwsh -NoProfile -File ./scripts/check-readmes.ps1 -Wang ./target/debug/wang` → passed after syncing `docs/i18n/README-*.md` to `**1.0.2**`.
- `pwsh -NoProfile -File ./scripts/check-capability-docs.ps1 -Wang ./target/debug/wang` → `Wang foundation capability scopes match the docs.`
- `./target/debug/wang test tests/RuntimeInfo.test.wang --strict -q -j 2` → 2 passed.
- `./target/debug/wang test tests/RuntimeInfo.test.wang --native --strict -q -j 2` → 2 passed, 0 unsupported.
- `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Batch` → 6 passed, 0 failed (`build/fast-check/20261226-171829.log`); final candidate re-check after runtime-types pragma relocation recorded in ledger.
- OpenIDEA plugin sibling checkout `../wang-openidea` commit `29df9d8`: `cargo test` → 3 passed; `cargo build --release --target wasm32-wasip2` → `wang_openidea.wasm` (local only).
- `bash scripts/build-aot-runtime-cross.sh` → rebuilt only `runtime-types-x64-windows.obj`; moved MSVC `#pragma intrinsic` to file scope.

## Pending / Blocked

- Kiri Stable on 1.0.2 final commit: pending at time of writing; result to be recorded in `docs/change-records.md` §5.
- GitHub `v1.0.2` Release workflow (six platform assets, editors package) after push/tag.
- OpenIDEA registry PR needs GitHub login + publisher private key outside repository (see `docs/openidea-marketplace.md`).
- Wang-language-authored plugin WebAssembly is blocked on missing wasm32-wasip2/WIT component backend; not claimed complete.
