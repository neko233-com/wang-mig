# Verification

- `cargo test -p wang-core --test option_combinators --offline`: 2 passed (VM execution + all callback/operand rejections).
- `cargo test -p wang-cli --test wbc_option_combinators --offline`: 1 passed (VM ↔ WBC archive exact output).
- `cargo test -p wang-cli --test stable_symbols --offline`: 5 passed (schema/field identity stability plus existing provenance tests).
- `cargo run --quiet -p wang-cli -- test tests/OptionCombinators.test.wang`: VM 4 passed.
- `cargo run --quiet -p wang-cli -- test tests/OptionCombinators.test.wang --strict --native`: native 4 passed, 0 failed, 0 unsupported.
- `cargo run --quiet -p wang-cli -- build-bin tests/OptionCombinators.test.wang --no-plugins -o ...`: native binary runs and prints `option combinators passed`.
- `cargo test -p wang-core --test wbc_schema_identity --offline`: 2 passed (WBC section 13 matches `stable-symbols` query IDs; unscoped build omits section).
- `cargo test -p wang-core --lib hybrid::container::tests::identity_section_roundtrips_and_rejects_invalid_entries --offline`: 1 passed (roundtrip plus invalid kind/field/order rejection).
- `pwsh -NoProfile -File ./scripts/verify-kiri.ps1 -Scope Stable` on `1bed9f49`: VM serial/parallel `56875 passed, 2 skipped, 0 failed`; native `56875 passed, 0 failed, 0 unsupported`; `matched: true` (`build/local-ci/kiri/1bed9f4918f39b9119c87e495dc7c1679ebcc4b8/wang-kiri-ci-a653753089d348039ae30000e7ae3924/result.json`).
- Scope: local macOS arm64 + Kiri Linux x86_64; no Windows-only physical gate claimed by this change. Owned Option payloads, anonymous closures and automatic migration chains remain out of scope.

- Release `v1.0.3` published 2026-12-26: workflow `51944729907` success; 15 assets; SHA256SUMS 14/14 OK; macOS arm64 and Kiri Linux x64 assets executed `wang 1.0.3` and `Hello.wang`.
