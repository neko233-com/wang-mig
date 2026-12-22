## ADDED Requirements

### Requirement: Deep path binary round trips
The filesystem SHALL preserve the exact sequence of ordinary path segments and binary payload bytes for sandboxed paths admitted by the target.

#### Scenario: Deep directory with Chinese names
- **WHEN** an owned, nested relative name is between 300 and 600 characters and each component is valid
- **THEN** the test records whether that host can create and read the file by its original full name
- **AND** an empty file stays empty and a nonempty file preserves NUL and non-UTF-8 octets

#### Scenario: Bounded read capabilities
- **WHEN** a host implements the bounded byte-read primitive
- **THEN** an exact fit succeeds, an over-limit file exposes no bytes and an empty file fits a zero-byte budget
- **AND** unsupported VM and AOT targets are reported separately from the ordinary file result
