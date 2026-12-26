# stdlib-uri — uri [implemented]

## Purpose

Define the uri package, its data boundaries and failure behavior. Verified by `crates/wang-core/stdlib/tests/Uri.test.wang` in VM and native modes.

## Requirements

### Requirement: Escaped segments and form pairs

The built-in Wang package uri MUST percent-encode UTF-8 octets. Components leave only ASCII letters, digits and `-._~` unescaped; forms use ASCII letters, digits and `*-._` and encode spaces as `+`. Decoding MUST reject malformed escapes and invalid UTF-8 without partial data. Forms MUST split raw delimiters before decoding, preserve pair order, duplicates and missing equals, ignore empty segments and enforce the supplied pair limit.

#### Scenario: Repeated keys and escaped separators
- **WHEN** parsing x=a%26b&x=+&flag
- **THEN** the values are a&b, one space and an empty string, and flag has no equals sign

#### Scenario: Late invalid value
- **WHEN** a valid field precedes a percent-encoded surrogate
- **THEN** the result reports invalid_utf8 and contains no pairs

### Requirement: HTTP references and resolution

uri MUST parse ASCII HTTP(S) URLs and relative references without I/O, preserving raw escapes, explicit empty queries and fragments, host spelling and explicit port. Allow only DNS-style names, IPv4 or bracketed IPv6 with optional decimal port 0..65535. Reject credentials, backslashes, controls, malformed escapes and unsupported schemes. Resolution against an absolute base MUST handle network paths, merging, literal dot segments and repeated slashes.

#### Scenario: Base query and fragment inheritance
- **WHEN** resolving a relative reference against an absolute base
- **THEN** inherit the base query only for an empty path without a query marker, and never inherit the fragment

#### Scenario: Encoded slash and empty query
- **WHEN** resolving ../x%2Fy? against https://example.test/a/b/c?q=1#old
- **THEN** the result is https://example.test/a/x%2Fy? without a fragment

#### Scenario: Invalid authority
- **WHEN** the authority has an invalid IPv6 literal or port 65536
- **THEN** parsing returns a failure without a usable address

### Requirement: Package isolation

The uri and utf8 packages MUST be embedded as Wang source, with uri importing utf8. They MUST NOT require socket or filesystem permissions, replace an external package or be loaded by an unrelated application.

#### Scenario: Denied dependency
- **WHEN** an application permits uri but denies utf8
- **THEN** checking the import fails with E_MODULE_DENIED naming utf8

### Requirement: Bounded URI component materialization

The URI decoder MUST check complete percent escape syntax within the selected component before allocating one exact-size decoded byte buffer and MUST validate UTF-8 before returning immutable text. A malformed escape takes precedence over invalid UTF-8 in that component. Forms retain pair-budget, key-before-value and input-order checks and return no pairs on failure.

#### Scenario: Separators never complete an escape

- **WHEN** a form value ends with an incomplete escape before a raw pair separator
- **THEN** decoding reports `bad_escape` and returns no pairs

#### Scenario: Mixed UTF-8 and escaped bytes

- **WHEN** a component contains raw Unicode text, escaped NUL or BOM, a percent-encoded plus and a percent-encoded percent
- **THEN** it preserves the decoded bytes as immutable text, does not consume adjacent components and does not decode any escape twice

#### Scenario: Component syntax before its decoded UTF-8

- **WHEN** one component contains both an invalid decoded UTF-8 octet and a malformed escape
- **THEN** it reports `bad_escape` and returns no partially decoded text
