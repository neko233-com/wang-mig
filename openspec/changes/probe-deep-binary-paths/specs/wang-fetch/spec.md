## ADDED Requirements

### Requirement: Verify a nested installation in place
The verifier SHALL check an existing package at its unmodified relative path including Chinese directory components.

#### Scenario: Deep package and a changed binary notice
- **WHEN** a materialized package contains a binary notice at a deep location
- **THEN** the verifier validates its byte count and hashes
- **AND** mismatched lengths and swapped file types are refused before reading the payload

#### Scenario: A small receipt or module is verified
- **WHEN** the declared regular file size is at most 1 MiB
- **THEN** the reader SHALL use that exact size as its held-file budget and reject any length mismatch
- **AND** larger accepted files remain subject to the separate package limits and pre-read and post-read size checks
