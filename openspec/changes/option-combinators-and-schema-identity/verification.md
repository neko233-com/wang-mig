# Verification

- `cargo test -p wang-core --test option_combinators --offline`: 2 passed (VM execution + all callback/operand rejections).
- `cargo test -p wang-cli --test wbc_option_combinators --offline`: 1 passed (VM ↔ WBC archive exact output).
- `cargo test -p wang-cli --test stable_symbols --offline`: 5 passed (schema/field identity stability plus existing provenance tests).
- `cargo run --quiet -p wang-cli -- test tests/OptionCombinators.test.wang`: VM 4 passed.
- `cargo run --quiet -p wang-cli -- test tests/OptionCombinators.test.wang --strict --native`: native 4 passed, 0 failed, 0 unsupported.
- `cargo run --quiet -p wang-cli -- build-bin tests/OptionCombinators.test.wang --no-plugins -o ...`: native binary runs and prints `option combinators passed`.
- `cargo test -p wang-core --test wbc_schema_identity --offline`: 2 passed (WBC section 13 matches `stable-symbols` query IDs; unscoped build omits section).
- `cargo test -p wang-core --lib hybrid::container::tests::identity_section_roundtrips_and_rejects_invalid_entries --offline`: 1 passed (roundtrip plus invalid kind/field/order rejection).
- Scope: local macOS arm64; no Windows-only or Kiri gate claimed by this change. Owned Option payloads, anonymous closures and automatic migration chains remain out of scope.
