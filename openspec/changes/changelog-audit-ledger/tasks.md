## 1. Design

- [x] 1.1 Keep `CHANGELOG.md` as the single source for both human text and `wang changelog --json`; parse release headings `## [version] - date`, `### sections`, and bullets at build time.
- [x] 1.2 Record release/tag status, reforms, compatibility/migration, audits and commands in `docs/change-records.md`; link instead of duplicating evidence.
- [x] 1.3 Keep OpenIDEA plugin authoring/build in independent repo `neko233-com/wang-openidea` with main-repo submodule gitlink; document marketplace account/key boundary and blocked Wang-authored Wasm goal.

## 2. Implementation

- [x] 2.1 Add `crates/wang-cli/src/changelog.rs` and `wang changelog` CLI subcommand; add `crates/wang-cli/tests/changelog.rs`.
- [x] 2.2 Add `CHANGELOG.md`, `docs/change-records.md`, `docs/openidea-marketplace.md`; update README/README-cn/i18n/docs/install/language reference/query diagnostics/editor docs/AGENTS/PLAN/spec.
- [x] 2.3 Version `1.0.2` sync; fix wasm32 NetRegistry gating and MSVC `#pragma intrinsic` placement; refresh runtime-types object; serialize Git isolation env test.
- [x] 2.4 OpenIDEA plugin repo: add diagnostics provider with UTF-16 ranges, tests, README, plugin manifest kinds; push `29df9d8`; update main gitlink.

## 3. Verification

- [x] 3.1 `cargo test -p wang-cli --test changelog --offline` → 4 passed.
- [x] 3.2 targeted fast-check 10 passed; `check-readmes.ps1 -Wang` and `check-capability-docs.ps1 -Wang` pass; `RuntimeInfo.test.wang` VM/native 2 passed each.
- [x] 3.3 OpenIDEA plugin `cargo test` 3 passed; `cargo build --release --target wasm32-wasip2` produces `wang_openidea.wasm`.
- [ ] 3.4 Kiri Stable + Release workflow on `1.0.2` passed and evidence recorded.
- [ ] 3.5 OpenIDEA marketplace signed package/PR executed (blocked on GitHub login and publisher private key).
- [ ] 3.6 OpenIDEA plugin WebAssembly authored/compiled directly in Wang (blocked on wasm32-wasip2/WIT component backend).
