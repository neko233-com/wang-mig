## Why

The number scanner in `jsonwire` calls an instance method inside a loop condition. The scalar register verifier cannot lower that guard. Even a small program importing the scanner then has a missing WBC method.

## What Changes

- Keep the next byte in a local, as in the scanner's whitespace loop. Keep existing number grammar, budgets and diagnostic offsets.
- Exercise the scanner at bounded input ends, before separators and on invalid fractional and exponent syntax.

## Capabilities

### New Capabilities

- `stdlib-jsonwire-wbc` checks bounded numeric scanning in WBC.

## Impact

Only `crates/wang-core/stdlib/JsonWire.wang`, its existing `tests/JsonWire.test.wang` and this change. Consumers of the embedded source need a compiler built after this change. No syntax, ABI, public API, verifier or dependency changes.
