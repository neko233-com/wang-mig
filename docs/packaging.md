# Packaging profiles: server, app, lib

`wang build-lib main.wang` stores a bare entry and its sibling imports relative to the project root (the current directory without a manifest), not as machine-specific absolute paths.

Wang uses one command surface for three delivery shapes. The profile is
explicit, recorded in build metadata, and never guessed from the source.

```powershell
wang build . --mode server -o build/server
wang build . --mode app    -o build/app
wang build-lib .              -o build/app.wanglib
```

## Profiles

| Mode | Output | Compiler / archive settings | Intended use |
|---|---|---|---|
| `server` | native executable (`build`) | Cranelift, default mode | Headless workers and services |
| `app` | native executable (`build`) | Cranelift; GUI subsystem for native Windows x64 MSVC | Applications |
| `lib` | `.wanglib` (default format 2 = wanglib/2 hybrid AOT container; format 1 legacy source archive is deprecated) | Cranelift lowering + archive target `server` / `android` / `ios` | Business-code hot update |

`wang build-bin` accepts `--mode server|app` and records it in
`wang.pack.json`. It has two backends, selected by `--backend native|vm`
(default `native`):

- **native** — Cranelift AOT object + native link (`target: "bin-aot"`).
  Windows x64 can use the in-tree PE linker. Other targets need a suitable toolchain.
- **vm** — legacy runtime + embedded `.wanglib` payload bundle (`target: "bin"`).
  Zero toolchain; the program still runs on the interpreter.

`wang build` and `wang build --target native` force Cranelift for applications.
Use `--no-plugins` to omit the plugin bootstrap. A bundled host alone is not
evidence of working hot reload. `wang build --mode lib` writes a `.wanglib`.

On native Windows x64 MSVC, explicit `--mode app` selects the GUI PE
subsystem in both the in-tree linker and the explicit hosted MSVC linker.
Windows does not allocate a console automatically. Wang still calls
`main`; this does not create a window or supply a GUI runtime. Use a console
build or redirect standard output when you need terminal output. The default
`server` profile and native test executables keep the console subsystem.
VM bundles, Wasm, other targets and the native object cache are unchanged.

### Backend failure semantics

Native builds fail on any compiler, linker or configuration error. They never produce an interpreter bundle. Select `--backend vm` (or `--vm`) explicitly for VM packaging. `--runtime` only applies to an explicitly selected VM bundle. See [AOT error categories](aot-cranelift.md).

Every native or wasm build writes `wang.pack.json` next to the artifact:

```json
{
  "format": "wang-pack/1",
  "package": "hello",
  "mode": "server",
  "target": "bin-aot",
  "source_files": 1,
  "entry_module": 0
}
```

`source_files` counts checked Wang modules in the same graph as `entry_module`,
before native trimming. This includes embedded dependencies once, even when
imported more than once. Manifests and locks can change which sources are
selected but are not sources themselves. The count is not a watch list or a
measure of how many modules remain in the linked executable.

A `.wanglib` build writes `<name>.pack.json` with `"mode": "lib"` and a
`"target"` such as `"wanglib-server"`. The manifest is metadata only; it does
not change runtime behavior.

## Current boundaries

When `--backend vm --runtime` reuses a Wang bundle, the writer replaces all contiguous WANGBIN payloads at its end instead of carrying earlier source along. It preserves plain runtime bytes and rejects malformed recognized trailers before staging. This uses trailer framing only, not a signature or executable check; it does not trim the VM or scan past unrelated trailing data.

VM bundles use an exclusively created staging file in the destination directory. Concurrent builds of `app.exe` and `app.bin` do not share a temporary path. A failed replacement leaves the previous destination intact.

- `server` and `app` produce the same executable shape with different mode
  metadata. Selecting `app` does not link a native window or GPU host.
- `lib` is source-interpreted. It is not a native static library and cannot hide
  source from the archive.
- The vm bundle embeds the whole `wang` runtime beside the `.wanglib` payload,
  so its size tracks the runtime binary; it needs no compiler, linker or
  sibling runtime file at build or run time.
- Native executables are not embeddable source files. See the [BlackEngine migration note](aot.md#consumers).
- Cross-compilation still follows [`cross-compilation.md`](cross-compilation.md):
  packaging is native per platform and self-contained. Linux release binaries must not depend on the target machine glibc or other system libraries; static linking (for example through musl) is a packaging implementation detail, not a Wang language requirement.
