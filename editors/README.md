# Wang editor integrations

The Wang distribution builds these four pinned Git submodules. Rider is the primary desktop target. Clone with `--recurse-submodules` or run `git submodule update --init --recursive`.

| Source | Output | Features |
|---|---|---|
| [Rider / IntelliJ IDEA](jetbrains/) | ZIP | TextMate, format, definition, usages, rename via Tools |
| [VS Code](vscode/) | VSIX | TextMate, format, definition, references, hover, outline, rename |
| [OpenIDEA](openidea/) | .oiplugin | Language definition, highlighting, format, definition, hover, occurrences, rename, parser diagnostics |
| [TypeScript](typescript/) | .tgz | Browser and Node ESM API with Wasm, declarations and source-range edits |

Navigation is single-document. Rename is restricted to parameters, loop variables and local bindings. No LSP or cross-file refactoring. See the [setup, tests and update guide](../docs/editor-plugins.md). Marketplace listing/signing steps and the Wang-authored WebAssembly target are documented in [OpenIDEA marketplace](../docs/openidea-marketplace.md); the signed/listed stage needs GitHub login and a publisher key that are not stored in this repository.

```powershell
pwsh -NoProfile -File ./editors/build.ps1 -IdeHome "D:\IDE\Rider"
```

Run at the Wang root with PowerShell 7.4+, JDK 25+, Node 22+, Rust stable and the wasm32-wasip2 and wasm32-unknown-unknown targets. Build products are in `build/editors/<version>/`. Automated builds do not publish extensions.
