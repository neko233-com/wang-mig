## MODIFIED Requirements

### Requirement: R2-cabi-exports — C ABI 导出函数与退出码 [implemented]

The runtime MUST export `wang_alloc`, `wang_free`, `wang_run`, `wang_run_bundle`, `wang_abi_version`, and the ABI v2 persistent-session functions described by R2-persistent-session.

#### Scenario: R2-cabi-exports 场景
- **GIVEN** the host writes a valid bundle through `wang_alloc`
- **WHEN** it calls `wang_run_bundle`
- **THEN** a successful bundle returns `0`, while an invalid bundle returns the documented error code and reports its diagnostic through the host callback

## ADDED Requirements

### Requirement: R2-persistent-session — Persistent bundle session
ABI v2 MUST export `wang_load_bundle(ptr, len)`, `wang_run_loaded()`, and `wang_unload()`, and `wang_abi_version()` MUST return `2`. A failed load MUST retain the active VM. `wang_run_bundle` MUST remain one-shot and cold-loaded.

#### Scenario: Persistent project frames
- **GIVEN** a valid project bundle is loaded with `wang_load_bundle`
- **WHEN** the host invokes `wang_run_loaded` repeatedly
- **THEN** each entry call observes Wang global state written by earlier calls in the same Wasm instance

#### Scenario: Failed load preserves active project
- **GIVEN** a valid bundle is loaded and has already run
- **WHEN** the host attempts to load a malformed bundle or passes a null bundle pointer
- **THEN** the call reports the existing error code and the active project remains runnable with its prior state

#### Scenario: Reload and unload boundaries
- **GIVEN** a project bundle has run and changed a Wang global
- **WHEN** another valid bundle is loaded or `wang_unload` is called
- **THEN** a valid reload starts from cold project state, while an unloaded VM rejects `wang_run_loaded` until another successful load

#### Scenario: One-shot compatibility
- **GIVEN** a valid project bundle
- **WHEN** the host invokes `wang_run_bundle` more than once
- **THEN** each invocation cold-loads the project and does not inherit globals from the previous one-shot invocation
