# stdlib-baseenc — canonical Base-N encodings [implemented]

## Purpose

Define strict, reversible conversion between bytes and ASCII text in the baseenc package. Verified by `crates/wang-core/stdlib/tests/BaseEnc.test.wang` in VM and native modes.

## Requirements

### Requirement: Canonical Base32 and Base64 on bytes

The optional Wang package `baseenc` MUST expose standard Base64, URL-safe Base64, Base32 and extended-hex Base32 as separate codecs. The padding policy MUST be chosen explicitly. The encoders SHALL preserve arbitrary bytes including zero and invalid UTF-8. Encoded data MUST be ASCII with no line wrapping.

#### Scenario: Binary data crosses text channels

- **WHEN** encoding octets FB FF with unpadded Base64URL and padded Base32
- **THEN** the outputs are `-_8` and `7P7Q====`; decoding restores both original octets

#### Scenario: Strict alphabet and shape

- **WHEN** decoding a foreign alphabet, lowercase Base32, whitespace, interior padding, redundant or missing padding, an impossible digit count or nonzero unused bits
- **THEN** reject the spelling without returning any partial bytes; the code and zero-based absolute byte offset identify the failure

### Requirement: Bounded conversion and isolation

The package MUST validate each (offset, length) byte window without wrapping, measure encoded length with checked narrowing, and check the caller's decoded byte limit before allocating the output. Inputs MUST remain unchanged. Neither the text-only Crypto API nor database, filesystem or transport packages may be required.

#### Scenario: Oversized message

- **WHEN** the selected window would decode to more bytes than the provided limit
- **THEN** decoding fails with `limit_exceeded`, returning an empty buffer, not a shortened message

#### Scenario: Distribution and policy

- **WHEN** an app imports only `baseenc` through an alias
- **THEN** package authorization uses its original name during check/lowering, and the source VM, WBC archive runtime and Cranelift consume the same checked Wang source. The WBC container records required capabilities in section 9 (including the package root) and an optional build profile policy snapshot in section 10 (`Lib2Image.policy`), enforced by VM/Embed before install; `wang-host` path C ABI `with_modules` entries and the C session ABI `wang_host_session_create_with_modules` enforce a module allow-list before install; profile-name diagnostics are recorded in section 11 and used for `module <X> not allowed by profile <Y>`; the static path list is recorded in section 12 and prechecked by host/embed policies.
