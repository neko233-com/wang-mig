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
| `app` | native executable (`build`) | Cranelift; GUI subsystem for Windows x64 MSVC/GNU (native or cross host) | Applications |
| `lib` | `.wanglib` (`wanglib/1` WBC container, `WANGWBC1`, runtime `wbc/1`) | Checked WBC lowering (`hybrid::build_lib2`) + archive target `server` / `android` / `ios`; `android`/`ios` require complete WBC lowering | Business-code hot update |

`wang build-bin` accepts `--mode server|app` and records it in
`wang.pack.json`. It has two backends, selected by `--backend native|vm`
(default `native`):

- **native** — Cranelift AOT object + native link (`target: "bin-aot"`).
  Windows x64 (`x86_64-pc-windows-msvc` / `x86_64-pc-windows-gnu`) can use the
  in-tree PE linker from any host (macOS/Linux/Windows), with embedded
  freestanding Win64 COFF runtime objects. Other targets need a suitable toolchain.
  Cross builds require `--no-plugins`.
- **vm** — current `wang` runtime + embedded complete `WANGWBC1` executable image
  bundle (`target: "bin"`). Zero native toolchain; the program runs on the WBC
  runtime, and builds with unresolved WBC lowering fail (`E_WBC_INCOMPLETE`).

`wang build` and `wang build --target native` force Cranelift for applications.
Use `--no-plugins` to omit the plugin bootstrap. A bundled host alone is not
evidence of working hot reload. `wang build --mode lib` writes a `.wanglib`.

On Windows x64 MSVC (and the cross-host Win64 GNU/MSVC PE path), explicit `--mode app` selects the GUI PE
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
`"target"` such as `"wanglib-server"`. When `--target` names a native target,
the sidecar also records `native_target` (canonical triple) and
`target_layout: "wanglib/1-little-endian-target-neutral"`. The manifest is
metadata only; it does not change runtime behavior.

Cross-host Windows packaging (macOS or Linux host, no Windows SDK):

```bash
wang build-bin examples/Hello.wang --target windows --no-plugins -o build/win
wang build-bin examples/Hello.wang --target x86_64-pc-windows-gnu --no-plugins -o build/win-gnu
wang build examples/Hello.wang --target windows --mode app --no-plugins -o build/win-app
wang build examples/Hello.wang --mode lib --target windows -o build/win-lib
scripts/package-windows-cross.sh examples/Hello.wang build/windows-cross [windows-gnu]
```

`scripts/package-windows-cross.sh` emits a BlackEngine consumer bundle:
`bin/*.exe|obj|whm|wang.pack.json`, `wanglib/*.wanglib` + sidecar,
`windows-cross.json`, and sorted `SHA256SUMS`. `build-bin`/`build --target`
accept `windows` / `windows-gnu` or the full triples; the removed `--format`
selection is rejected. Structural verification lives in
`crates/wang-cli/tests/cross_windows.rs` (both macOS and Linux hosts).

## Current boundaries

When `--backend vm --runtime` reuses a Wang bundle, the writer replaces all contiguous WANGBIN payloads at its end instead of carrying earlier source along. It preserves plain runtime bytes and rejects malformed recognized trailers before staging. This uses trailer framing only, not a signature or executable check; it does not trim the VM or scan past unrelated trailing data.

VM bundles use an exclusively created staging file in the destination directory. Concurrent builds of `app.exe` and `app.bin` do not share a temporary path. A failed replacement leaves the previous destination intact.

- `server` and `app` produce the same executable shape with different mode
  metadata. Selecting `app` does not link a native window or GPU host.
- `lib` is a `WANGWBC1` WBC container (bytecode, metadata, stackmaps, optional
  program section, optional section 9 required capabilities, optional section 10
  build-profile policy snapshot) executed by the WBC runtime. It is not a native static
  library and not a source archive; `build-lib` does not emit the optional
  diagnostic source section. Legacy `WANGLIB\x01/\x02` and `--format` are
  rejected.
- The vm bundle embeds the whole `wang` runtime beside the `.wanglib` payload,
  so its size tracks the runtime binary; it needs no compiler, linker or
  sibling runtime file at build or run time.
- Native executables are not embeddable source files. See the [BlackEngine migration note](aot.md#consumers).
- Cross-compilation follows [`cross-compilation.md`](cross-compilation.md):
  Win64 MSVC/GNU binaries and `.wanglib`/BlackEngine bundles can be produced
  from macOS/Linux hosts without a target toolchain: structural checks pass on
  both hosts, and the cross PEs, Windows junction test, Windows-only hosted
  tests and `install.ps1` install/rollback were executed on real Windows
  machines. `wanglib/1` module/export paths are root-relative `/` logical
  paths, so the same source produces byte-identical `Hello.wanglib` on macOS and Linux
  (golden SHA256 `2fbb6fe697a18f8c9d151df06f24af2f81194b202f7c984c6f58ddf6b89b1b91`). Wine/Kiri were not run. Other
  native targets still need the target toolchain. Packaging is self-contained
  by default; Linux binaries never depend on the target machine glibc or other
  system libraries. Musl is the internal implementation detail of the default
  Linux target, not a Wang language requirement or user-facing variant; use
  `--target linux` / `--target linux-arm64`.
