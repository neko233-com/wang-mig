## Why

Package verification must preserve long relative paths and binary content.
Bounded reads and ordinary filesystem wrappers have distinct contracts.
They need separate executable evidence on each desktop backend.

## What Changes

- Exercise deep Chinese paths with regular files, empty files and arbitrary bytes.
- Verify that WangFetch rejects a size mismatch before reading the payload.
- Check the bounded byte API and record unsupported hosts explicitly.

## Capabilities

### Modified Capabilities

- `stdlib-fs` and `wang-fetch` gain focused interoperability scenarios.

## Impact

The tests use isolated directories. No path grant, compiler backend, system
setting, path quota or existing sandbox restriction is changed.
