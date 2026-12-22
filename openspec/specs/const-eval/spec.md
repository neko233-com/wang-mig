# Bounded constant evaluation

## Purpose

Enforce compile-time evaluation of a documented, effect-free checked scalar subset without executing Wang code in a runtime or silently falling back.

## Requirements

### Requirement: CE1-required-scalar-evaluation — Explicit checked scalar declarations

The checker MUST enforce a bare `@ConstEval` on an ordinary named, synchronous, non-generic zero-argument function returning bool or a fixed-width integer. It MUST inspect even unused declarations. The body MUST be one return expression evaluable in the shared checked scalar subset. Unsupported targets and annotation arguments MUST be rejected.

#### Scenario: No host or global execution
- **WHEN** a marked return or a checked helper depends on an extern/builtin, global, allocation, unsupported expression or statement
- **THEN** checking MUST reject the declaration without entering a VM, host, or fallback path

#### Scenario: Deterministic bounded refusal retains source span
- **WHEN** evaluation exceeds the shared limits of 128 visited expression nodes or 16 expression stack levels, or triggers a shared integer trap
- **THEN** checking MUST report the cause at the relevant source range, including the original module if the refusal occurs in an imported helper

### Requirement: CE2-shared-required-result — One checked result at both return paths

Successful evaluation MUST yield the checked scalar consumed by both the VM and Cranelift during the existing return instruction. Original source and dependencies remain available; ordinary control boundaries keep their meaning. Checks and WBC/lowering builds MUST recompute the declaration from checked source instead of loading a trusted cached result; the WBC container carries only the checked/lowered result, and legacy source archives are removed.

#### Scenario: The required call body needs no runtime helper
- **WHEN** a valid marked return calls an ordinary supported arithmetic helper with known arguments
- **THEN** its captured scalar MUST use the shared integer/boolean semantics and the helper MUST NOT run when that return executes on the VM or native backend

#### Scenario: No change to opportunistic folding
- **WHEN** an unmarked function uses the existing optional `@Pure` call folding
- **THEN** refusal MUST still retain its original runtime path
