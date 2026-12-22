## Why

A desktop project that passes a bounded read still fails during inventory, publication or cleanup on Windows. An atomic save also fails at the maximum valid leaf length on hosts that append a suffix to the destination.

## What Changes

- Pass validated Unicode local paths through the existing Windows file primitives.
- Retire the separate narrow recursive remover and report incomplete tree operations.
- Use bounded sibling names for long atomic targets, with exclusive creation.

## Capabilities

### Modified Capabilities

- `stdlib-fs`, ordinary project operations on deep, verified local paths.

## Impact

Only the existing filesystem glue, VM staging helper and small Wang probes. No machine-level changes, new syscalls, private artifacts or ABI change.
