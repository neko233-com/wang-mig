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

- Kiri Stable on `77c0adf8`: VM serial/parallel `56877 passed, 2 skipped, 0 failed`; native `56877 passed, 0 failed, 0 unsupported`; `matched: true` (`build/local-ci/kiri/77c0adf8f45150ec37d1a0c09a5b5c84a46dc3c8/wang-kiri-ci-c37723d6073a4d46bf2cf1c1598e540f/result.json`).

- Release `v1.0.4` published 2026-12-26: workflow `51953233589` success; 15 assets; SHA256SUMS 14/14 OK; macOS arm64 and Kiri Linux x64 assets executed `wang 1.0.4` and `Hello.wang`.
