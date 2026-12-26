## ADDED Requirements

### Requirement: Exact WBC load-time safepoint and program table verification
Before installing a WBC library, the loader MUST require the stackmap PC set to exactly match all safepoint instructions plus exception handler entry/cleanup PCs, rejecting missing, extra, duplicate or non-safepoint entries and undefined catch types. Program exception and async resume tables MUST reference real method code bounds, valid catch types and in-frame registers.

#### Scenario: Empty or stale stackmap cannot install
- **WHEN** a method contains a cross-boundary call or handler entry but its stackmap omits that PC (including an empty map)
- **THEN** library installation MUST fail with a `BadImage` diagnostic before activation.
