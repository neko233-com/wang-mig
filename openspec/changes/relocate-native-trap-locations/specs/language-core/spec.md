## ADDED Requirements

### Requirement: Relocatable native diagnostic locations
The native compiler SHALL use project-relative labels or scoped file names for compiler-generated trap strings and runtime failure locations. It SHALL preserve stable error codes and source line numbers and MUST NOT change program strings or source identities.

#### Scenario: A nested module in a moved project
- **WHEN** an arithmetic trap is lowered in a source file beneath a non-root package directory
- **THEN** the executable carries its relative path with the same line number and no absolute package prefix

#### Scenario: External module or invalid relative path
- **WHEN** a path lies outside the package, crosses a parent component or has an unusable root
- **THEN** the native label only exposes a scoped leaf name and contains no traversal, drive, user or checkout prefix
