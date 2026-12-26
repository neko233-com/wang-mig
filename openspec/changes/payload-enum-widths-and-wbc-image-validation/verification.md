# Verification (candidate)

- `cargo test -p wang-core --lib hybrid::image::tests --offline`: 7 passed (duplicate export/duplicate field/missing interface rejections).
- `cargo test -p wang-core --lib --offline`: 486 passed, 0 failed, 3 ignored.
- `target/debug/wang test tests/PayloadEnumWidths.test.wang`: 1 passed (VM).
- `target/debug/wang test tests/PayloadEnumWidths.test.wang --strict --native`: 1 passed, 0 failed, 0 unsupported.
- `cargo test -p wang-cli --test wbc_payload_enum_widths --offline`: 1 passed (VM ↔ WBC archive exact output).
- `build-bin tests/PayloadEnumWidths.test.wang --vm` and `--no-plugins` both print `payload enum widths passed`.

- `cargo test -p wang-core --test payload_enums --offline`: 5/5 including narrow range/unsupported type rejections.
- `cargo test -p wang-core --test typed_payload_lanes --offline`: 3/3 adapted to the widened closed lane set without relaxing declarations/nominal matching.
- `cargo test -p wang-cli --test wbc_payload_enum_widths --offline`: 1/1 (VM ↔ WBC archive exact output).

- `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Batch`: 6/6 passed (`build/fast-check/20261226-222344.log`; stdlib 4326/1 skipped, tests 52430/3 skipped, examples 49/1 skipped).
- `RuntimeInfo.test.wang`: VM 2/2, native 2/2; `check-capability-docs.ps1` and `check-readmes.ps1` passed.

- Kiri Stable on `9c17f21f`: VM serial/parallel `56878 passed, 2 skipped, 0 failed`; native `56878 passed, 0 failed, 0 unsupported`; `matched: true` (`build/local-ci/kiri/9c17f21fb00745c8672bd9e3549f8a83bf6f335f/wang-kiri-ci-47ccd07cc614458f8cf85a37d098c2d6/result.json`). Earlier `12edb7e4` run exposed a timing-dependent `main_count=1003` >16 bound in `wbc_ownership`, fixed in `9c17f21f` to cover all in-flight clones (1..=8009).

Final release evidence to be appended after publication.
