## ADDED Requirements

### Requirement: Pinned HTTP Git download
A native Wang program SHALL support fetching a named library from an HTTP or HTTPS Git endpoint without invoking the Git executable. It SHALL check an independently supplied commit ID and reject mismatches before publishing.

#### Scenario: Mirror provides an equivalent package
- **WHEN** the mirror advertises the exact expected ref and supplies the pinned commit and tree
- **THEN** the consumer can use the validated content with the original repository identity

#### Scenario: Mismatch or invalid archive
- **WHEN** a pin, packet, object, tree or size limit fails
- **THEN** no replacement is published and no downloaded code executes

### Requirement: Clean package
The tool SHALL separate development tests and sample assets from the runtime package and reject unsafe filesystem entries.

#### Scenario: Development repository
- **WHEN** an ordinary package contains separate tests
- **THEN** the runtime view omits those tests and includes the production entry

#### Scenario: Mixed content
- **WHEN** a reachable module imports tests or includes an inline test, or the manifest requires external dependencies
- **THEN** projection fails without creating a usable destination

#### Scenario: Legal notices
- **WHEN** the selected package includes supported root LICENSE and NOTICE files
- **THEN** their exact bytes survive projection and offline verification

### Requirement: Atomic multi-package installation
The client SHALL validate requests before starting workers, cap concurrency at the selected limit of one through four and preserve input order even when reusing a slot. Publication SHALL require all unique slots to succeed.

#### Scenario: Duplicate references
- **WHEN** the request sequence is A, B, A and the first and third complete identities match
- **THEN** the result maps the three entries to slots 0, 1, 0 after two repository fetches

#### Scenario: Interrupted response
- **WHEN** one worker receives an error or a truncated response
- **THEN** all started workers finish before staging cleanup and the previously installed directory remains unchanged

### Requirement: Offline consumption
A matching existing installation SHALL be revalidated locally without a Git executable or transport initialization. A missing, inconsistent or changed installation SHALL fail verification without acquiring replacement bytes.

#### Scenario: Verified cache hit
- **WHEN** a consumer repeats the matching batch or calls verify with its lock and destination
- **THEN** the package inventory and receipts validate without additional network requests

#### Scenario: Unexpected installed file
- **WHEN** a stored package includes an extra file or a modified production module
- **THEN** verification rejects that installation without running the changed source

#### Scenario: Local metadata exceeds the read budget
- **WHEN** a supplied queue or existing index exceeds 262,144 bytes, is not a regular file or contains invalid UTF-8
- **THEN** the client SHALL reject the document before dispatching any worker
- **AND** a document exactly at the limit can proceed to schema checks

### Requirement: Standalone native entry
The build host SHALL expose an executable for inspect, fetch, batch and verify independently of any engine project. A prebuilt installation SHALL require a trusted digest and SHALL leave a different existing executable untouched.

#### Scenario: Offline binary copy
- **WHEN** the operator selects a prebuilt binary with its matching trusted digest and a fresh output directory
- **THEN** the resulting directory contains only the native executable

#### Scenario: Damaged build cache
- **WHEN** the cached executable digest differs from its build receipt
- **THEN** the host checks ownership and rebuilds before returning a usable executable

#### Scenario: Compiler selection
- **WHEN** a source build has no explicit compiler and no WANG_EXE
- **THEN** the host SHALL require the checkout Release without searching PATH
- **AND** the selected compiler's digest identifies its embedded zlib implementation
