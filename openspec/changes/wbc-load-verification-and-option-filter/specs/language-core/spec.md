## ADDED Requirements

### Requirement: Option.Filter scalar predicate combinator
Checked scalar `Option<P>` values MUST support `Option.Filter(value, predicate)` with a named synchronous predicate taking the scalar payload and returning `bool`. `Some` MUST invoke the predicate once and preserve the original `Some(payload)` when true or return `None` when false; `None` MUST NOT invoke the predicate. Invalid operand/callback signatures MUST be rejected at check time and VM/WBC/native AOT results MUST agree without heap wrapping.

#### Scenario: Filter short-circuits on None and rejects non-bool predicates
- **WHEN** `Option.Filter` receives `None`
- **THEN** the callback is not invoked and `None` is returned.
- **WHEN** the callback does not return `bool`
- **THEN** checking fails with a diagnostic naming the callback requirement.
