## Why

The default `wang build-lib` output is now the binary `wanglib/2` hybrid container, but the path-based `wang-host` ABI and mobile bridges still install full programs through the checked `wanglib/1` source archive. Feeding format 2 to iOS/Android hosts produced a low-level JSON/magic failure.

Complete WBC lowering for ordinary application entries (strings, objects, collections, JSON/YAML and host APIs) is still unfinished, so silently treating `wanglib/2` as a runnable mobile app would be incorrect.

## What Changes

- Return an actionable error when the source-archive opener receives `WANGLIB\x02`.
- Distinguish binary hybrid bytes from the historical typed-cold JSON packet that reused the same prefix.
- Document `--format 1` for current Android/iOS path-host packaging.
- Add focused dispatch tests.

## Capabilities

### Modified Capabilities

- `mobile-hot-update`: clarify the current ABI 1 archive format boundary.

## Impact

`wang-core` archive opening, mobile documentation and tests. No C ABI signature, mobile bridge API, or `wanglib/2` container wire change.
