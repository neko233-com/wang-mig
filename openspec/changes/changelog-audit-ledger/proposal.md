## Why

The engine and applications now depend on Wang stability. Changes must be traceable from user-readable release notes to complete reforms, compatibility/migration rules, audit evidence, and reproducible verification. Humans need readable release notes; agents need one stable machine-readable surface. The OpenIDEA plugin is maintained in its own repository and linked back through a submodule; marketplace listing and the long-term goal of authoring plugin WebAssembly in Wang must be recorded honestly.

## What Changes

- Add `CHANGELOG.md` as the user-readable release history and `docs/change-records.md` as the complete change/reform/audit ledger.
- Add native read-only `wang changelog [--version VERSION] [--all] [--json]` returning readable text or one `wang-changelog/1` JSON document embedded from `CHANGELOG.md`.
- Require synchronized changelog/ledger/spec/docs/tests updates in `AGENTS.md` and `docs/developer-gates.md`.
- Document OpenIDEA plugin ownership, local build, signed `.oiplugin` release and `l0ng-ai/openidea-plugins` registry PR steps, including current GitHub login blocker and the human/private-key boundary.
- Record the `[blocked]` goal of compiling OpenIDEA plugin WebAssembly directly from Wang; current Wasm component remains Rust SDK glue sharing `wang-core`.
- Update version metadata/docs to `1.0.2` and fix the two `v1.0.1` release blockers (wasm32 net cfg and MSVC `#pragma intrinsic` inside a function), plus serialize the Git isolation env test.

## Capabilities

### Modified Capabilities

- `tooling-lsp`: CLI reference and editor plugin governance (R1, R6).
- `local-development`: changelog/ledger synchronized with local verification evidence.

## Impact

CLI adds one read-only command and embeds `CHANGELOG.md`. Existing language semantics, ABI, archive formats, and VM/native/WBC behavior are unchanged except version constants/asset refresh and the wasm32 gating fix. No credentials or private keys are stored.
