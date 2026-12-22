## Why

A fresh development host must be able to download a pinned Wang library from HTTP(S) Git without installing the Git command line. A text-only HTTP result corrupts pack bytes.

## What Changes

Add a standalone native Wang client for bounded, read-only Smart HTTP, local integrity checks and clean source materialization. Provide a standard-library zlib prefix decoder shared with the strict single-stream implementation. Keep compiler source and Wang packages separate from the consuming engine.

## Capabilities

### New Capabilities
- `wang-fetch` provides a no-Git source acquisition option.

### Modified Capabilities
- `stdlib-zlib` supports an explicitly bounded prefix.

## Impact

Wang CLI tool sources, independent build host and focused tests. No changes to the meaning of existing named Git cache directories or the default interpreter.
