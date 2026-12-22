## ADDED Requirements

### Requirement: Desktop file operations on long local paths
The Windows native runtime SHALL use checked local Unicode paths for traversal, regular file streams, locks, publication, temporary children and cleanup. It SHALL reject oversized components or trees, prevent sandbox root deletion and never recurse into directory redirects.

#### Scenario: Deep project installation
- **WHEN** a local sandbox path exceeds 1024 UTF-8 bytes but meets the Unicode and component bounds
- **THEN** a complete walk, copy, rename and cleanup preserve the exact user paths
- **AND** the runtime does not truncate an entry or stop silently at depth 24

#### Scenario: Atomic replacement at the component limit
- **WHEN** an existing 255-unit leaf receives a valid atomic replacement
- **THEN** the desktop VM and Windows native path use a legal exclusive sibling without appending to that leaf
- **AND** a failed attempt never removes another sibling or replaces a prior valid file with partial data

#### Scenario: An explicit sandbox differs from the working directory
- **WHEN** Windows starts with an absolute WANG_SANDBOX pointing at a different directory
- **THEN** relative file and stream operations SHALL use the sandbox root and preserve text, empty files and modification metadata
- **AND** drive-relative and single-rooted inputs SHALL be rejected by path joining

#### Scenario: A relative directory link is permitted by the host
- **WHEN** the target is a directory relative to the link's parent
- **THEN** the host SHALL create a directory link preserving that relative target
- **AND** permission refusal SHALL be reported explicitly
