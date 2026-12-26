# Verification (candidate)

- `cargo test -p wang-core --lib hybrid::`: 170 passed (after stricter stackmap + program table validation).
- `cargo test -p wang-core --test option_combinators --offline`: 2 passed (including Filter rejection cases and VM execution).
- `cargo test -p wang-cli --test wbc_option_combinators --offline`: 1 passed (VM ↔ WBC archive exact output with 5 tests included).
- `cargo run --quiet -p wang-cli -- test tests/OptionCombinators.test.wang`: 6 passed.
- `cargo run --quiet -p wang-cli -- test tests/OptionCombinators.test.wang --strict --native`: 5 passed, 0 failed, 0 unsupported.
- `cargo run --quiet -p wang-cli -- build-bin tests/OptionCombinators.test.wang --no-plugins -o ...`: native binary prints `option combinators passed`.

- WBC CLI suite: dynamic_channel, examples_corpus, mock, net, ownership, sys_dominance, sys_server, view_generation, option_combinators all passed.

- `pwsh -NoProfile -File ./scripts/fast-check.ps1 -Batch`: 6/6 passed (`build/fast-check/20261226-204449.log`; stdlib 4326/1 skipped, tests 52429/3 skipped, examples 49/1 skipped).
- `RuntimeInfo.test.wang`: VM 2/2, `--native --strict` 2/2 after 1.0.4 version sync.

Kiri/final release evidence to be appended after gates.
