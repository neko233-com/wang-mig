## Why

Statically linked glibc AOT executables (`-static`) crash with SIGSEGV as soon as runtime code calls `dlopen` (e.g. `wang-gui` loading `libX11`/`libGL`, or `wang-fetch` `Transport.wang` resolving `libcurl`/`libc.so.6` via `Ptr.Resolve`): glibc's dynamic loader maps a second dynamic libc into the process and duplicates malloc/TLS/stdio state. Static glibc must never mix with `dlopen`.

## What Changes

- Keep Linux linking `-static` by default, and always `-static` for musl targets.
- For non-musl (glibc) Linux targets, omit `-static` when linking plugins, an appended host, or a user object referencing `wang_ptr_resolve`/`wang_ffi_resolve` (`program_needs_dynamic_linux`).
- Keep `-no-pie -Wl,--gc-sections -lm -ldl -lpthread` in both modes, on both native `link_hosted_posix` and `cross_link`.

## Capabilities

### Added Capabilities

- ffi-dllimport: glibc Linux dlopen-safe link-mode selection.

## Impact

Affects only Linux native AOT and Linux cross-linker flag selection for glibc targets that perform dynamic loading. Pure CLI and musl targets remain byte-compatible static links. Windows, macOS, Android and Wasm link paths are unchanged. No ABI or language syntax changes.
