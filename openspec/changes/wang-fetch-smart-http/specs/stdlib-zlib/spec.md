## ADDED Requirements

### Requirement: Bounded stream prefix
The Wang decoder SHALL allow a caller to bound and decode the first zlib member, returning the consumed compressed length without changing strict whole-window decoding.

#### Scenario: A following object
- **WHEN** an input contains a complete member followed by another object
- **THEN** prefix decoding validates the first checksum and reports its boundary
- **AND** strict whole-window decoding continues to reject trailing data
