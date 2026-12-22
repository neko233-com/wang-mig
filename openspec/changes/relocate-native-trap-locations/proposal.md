## Why

A native package copied to another user carried the developer's absolute source paths in numeric traps and runtime failure locations. An editor build exposed 13,059 matching printable strings. The same diagnostics should be usable from a clean checkout.

## What Changes

Keep the existing code, message and one-based line. Render a package-relative source label for native execution. Preserve compiler and VM diagnostics, exception semantics and authored strings.

## Impact

Only Wang AOT's embedded diagnostic labels change. File access, loading, module identity, native plugin contracts and WBC do not use these labels.
