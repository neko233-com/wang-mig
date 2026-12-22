## ADDED Requirements

### Requirement: R22 desktop admission for R21 bounded byte reads

The existing R21 reader SHALL accept ordinary local files in the desktop Windows, macOS and Linux VM and native backends, subject to capability, sandbox, host and length checks. It SHALL keep the signature, byte budget, result layout and all-or-nothing semantics of R21.

#### Scenario: A normal bounded read
- **WHEN** a regular file ends at an allowed budget between 0 and 1048576 inclusive
- **THEN** bytes including 00 and FF SHALL round trip and no read SHALL consume more than the limit plus one byte.

#### Scenario: Bad files or limits
- **WHEN** a file exceeds the budget, the budget is invalid, the file is a directory, a link or a special file, or a required capability is absent
- **THEN** the reader SHALL reject the request with no partial data. It SHALL NOT wait on a FIFO for a peer.

#### Scenario: A POSIX path contains an alias
- **WHEN** a component below the sandbox root is a symbolic link to a directory or to a regular file
- **THEN** admission SHALL reject it even when the target is inside the sandbox
- **AND** a successful read SHALL obtain its bytes from the same regular file handle that was checked

#### Scenario: Native Windows long directory
- **WHEN** a local absolute or sandbox-relative file would exceed a 1024-byte UTF-8 scratch buffer but fits the supported Unicode path range and directory segment limits
- **THEN** the native bounded reader SHALL use the checked local Windows path without truncation, preserving sandbox and device checks.

#### Scenario: Unsupported host
- **WHEN** the backend lacks the required file or capability primitives
- **THEN** it SHALL explicitly reject the request or build.
