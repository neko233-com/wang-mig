## Why

The existing R21 byte reader rejects native Darwin and Linux builds. Its Win64 path still shares a 1024-byte buffer. Importers and dependency clients need predictable limits on the data they hold, independent of the length of the project directory.

## What Changes

- Extend the existing capability-checked reader to the POSIX desktop VM and existing native desktop targets.
- Prepare modern local Windows paths for bounded reads as UTF-16 with a checked native length. Avoid growing unrelated stack arrays.
- Keep the public Wang result, input types, effect and error kinds. Reuse the existing syscall and runtime. No compiler replacement or toolchain release.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stdlib-fs` gains the desktop requirements below.

## Impact

VM held-file admission, compiler platform gates, platform file glue and focused Wang fixtures. No new library, public layout, package schema or native dependency.
