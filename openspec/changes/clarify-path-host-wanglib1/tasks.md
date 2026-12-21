## 1. Implementation

- [x] Detect `WANGLIB\x02` in the source archive reader and explain the `--format 1` path-host boundary.
- [x] Keep typed-cold JSON packets on their existing parser by body shape.
- [x] Add focused unit coverage for hybrid rejection and JSON-body detection.

## 2. Documentation

- [x] Update mobile handbook, bridge README and bilingual root README commands.

## 3. Verification

- [x] Run focused `wang-core` tests and rebuild/run a format-2 CLI archive.
- [x] Add and pass the `wang_host_run` C ABI rejection test.
- [x] Build `wang-host` for `aarch64-apple-ios-sim` with Xcode developer dir.
