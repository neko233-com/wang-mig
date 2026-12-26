# stdlib-utf8 — utf8 [implemented]

## Purpose

Define the utf8 package, its data boundaries and failure behavior. Verified by `crates/wang-core/stdlib/tests/Utf8.test.wang` in VM and native modes.

## Requirements

### Requirement: Strict UTF-8 scalar boundaries

The Wang package utf8 MUST validate bytes before text conversion. It SHALL count Unicode scalars, reject isolated continuation bytes, overlong forms, surrogates, incomplete sequences and values above U+10FFFF, and locate the first invalid sequence by its starting byte. Zero bytes and noncharacters are valid scalars.

#### Scenario: Invalid suffix
- **WHEN** an ASCII prefix of length three is followed by an incomplete four-byte sequence
- **THEN** the first error is at byte 3, count returns -1, and validation does not throw

### Requirement: Scalar codec and incremental validation

The package MUST encode a single valid scalar and read one at a byte offset. Chunk validation MUST preserve pending continuation constraints, count only complete scalars and report a sticky first failure with an absolute byte offset. Finishing a partial sequence fails; successful finish is idempotent and prevents further input.

#### Scenario: Restricted second byte across chunks
- **WHEN** a chunk ending with ED is followed by A0 80
- **THEN** validation fails at the position of ED even though all continuation bytes have the right high bits

### Requirement: Caller-owned UTF-8 scalar writes

Wang utf8.put_scalar(data, offset, point) MUST write a valid scalar without creating a new output buffer and return its byte width. Invalid offsets, insufficient space or non-scalars MUST return zero with no mutation. Bounds checks MUST handle all int32 inputs without overflow.

#### Scenario: Checked writes
- **WHEN** U+10FFFF is written to a three-byte tail and then to a four-byte tail
- **THEN** the short write returns zero without mutation and the exact write emits F4 8F BF BF without changing earlier bytes

### Requirement: Window-bounded UTF-8 scalar reads

Wang utf8.read_window(data, offset, length) MUST decode only the first scalar in the declared byte window. Invalid or empty windows, malformed or truncated input MUST return point -1 and size 0. The reader MUST NOT read outside the window or overflow on int32 arguments.

#### Scenario: Continuation in the next field
- **WHEN** the window includes F4 8F BF but the next BF is outside it
- **THEN** the reader returns point -1 and size 0 even though the adjacent byte would complete U+10FFFF

### Requirement: Incremental UTF-8 validation of byte windows

Validator.feed_window(chunk, offset, length) MUST validate only the selected bytes without retaining input, preserve partial sequences, and report sticky failures at logical stream offsets. Invalid int32 windows MUST return false without advancing or poisoning the stream. An open, nonfailed stream SHALL accept empty windows including at buffer end. Closed or failed streams SHALL refuse all input.

#### Scenario: Retry a caller error during an incomplete sequence
- **WHEN** a valid window ends during a scalar, an invalid window is attempted and the remaining bytes are fed in a valid window
- **THEN** the caller error consumes nothing and the scalar completes once, independent of surrounding guard bytes

#### Scenario: Sticky logical error in noncontiguous windows
- **WHEN** the stream receives 61 ED and then A0 80 from nonzero offsets in separate buffers
- **THEN** validation fails at logical byte 1 with one completed scalar and further feeds cannot move the error

### Requirement: Explicit byte field transcoding

Pure Wang utf8 MUST expose `to_utf16_le`, `to_utf16_be`, `from_utf16_le`, `from_utf16_be` with `(data: bytes, offset: int32, length: int32, max_bytes: int32) -> Transcoded`. The other encoding is UTF-8. Each selected field starts on any byte, without reading past its end. Preserve every scalar, including NUL, U+FEFF and noncharacters. No signature handling, order inference, normalization, substitution or termination.

#### Scenario: Paired units at odd byte offsets
- **WHEN** decoding the eight bytes `41 00 36 83 3C D8 75 DF` at byte 1 of a larger LE buffer
- **THEN** output is `41 E8 8C B6 F0 9F 8D B5`, which converts to BE `00 41 83 36 D8 3C DF 75`

### Requirement: Strict conversion failure positions

MUST reject invalid windows first (`invalid_window`), then negative budgets (`invalid_limit`), malformed source (`invalid_utf8` or `invalid_utf16`), then excess output (`byte_limit`). Follow existing UTF-8 rules. Reject incomplete UTF-16 units and unpaired surrogates. For malformed data, at is the first invalid sequence's absolute zero-based byte start (the high surrogate for a bad pair); otherwise −1.

#### Scenario: Do not borrow a following code unit
- **WHEN** the LE window at byte 1 contains only `41 00 36 83 3C D8`, with the low surrogate still present after the window and a zero output budget
- **THEN** reject as invalid_utf16 at absolute byte 5, not as byte_limit, and return no data

### Requirement: All-or-nothing conversion budget

`Transcoded { ok: bool, code: string, at: int32, data: bytes }` MUST return independent bytes and empty code on success; otherwise ok=false with empty data. Check the entire field and exact output length without overflow before allocating the payload. Do not mutate or retain input, create intermediate strings or allocate per-scalar objects. Keep source stable. A second-pass inconsistency returns input_changed; concurrent edits are unsupported.

#### Scenario: Literal signature and zero
- **WHEN** encoding UTF-8 `EF BB BF 00 41` to UTF-16BE with five and then six output bytes allowed
- **THEN** the first call fails with byte_limit, the second returns `FE FF 00 00 00 41`, and decoding restores the exact original bytes

#### Scenario: Empty field
- **WHEN** converting zero bytes at the end of the input with budget zero
- **THEN** return ok=true, empty data, empty code and at=−1

### Requirement: Strict text from incremental byte windows

Pure Wang `utf8.decoder()` MUST create a fresh Decoder. Its `feed_window(data: bytes, offset: int32, length: int32, max_chunk_bytes: int32)` and `finish()` return Decoded with ok: bool, code: string, at: int64 and text: string. Success means true, empty code, at −1 and only complete scalars, possibly no text. Validate the full selected input before delivery. Preserve NUL and BOM. Copy at most three unfinished bytes between calls; never retain input.

#### Scenario: Reused buffers spanning a scalar
- **WHEN** the decoder accepts 41 F0 9F 8D from a window, the caller rewrites the buffer, then feeds B5 from a different one-byte window
- **THEN** the first result is A and the second is U+1F375, even with a one-byte second input budget

#### Scenario: Byte stream reaches a CSV reader
- **WHEN** a valid BOM-prefixed CSV byte stream is cut inside a scalar, a quoted field or CRLF
- **THEN** passing only successful text to the existing CSV reader yields the same fields and ordering as the intact input

### Requirement: Decoder admission and retry

An open decoder MUST reject invalid windows, negative budgets, lengths exceeding the supplied byte budget, and logical input positions beyond int64, in that order, with invalid_window, invalid_limit, chunk_too_long or stream_too_long. After UTF-8 validation, reject complete output exceeding int32 bytes with output_too_large. These failures return false, empty text, at −1 and consume nothing. The budget counts only the new input, never the saved suffix.

#### Scenario: Empty and refused chunks do not consume a suffix
- **WHEN** a valid lead byte is followed by an empty window, a refused window and then the correct continuation
- **THEN** the empty call succeeds without text, the refusal has no text and the final scalar appears once on retry

### Requirement: Decoder error position and lifecycle

Malformed bytes or an incomplete sequence at finish MUST fail permanently with false, invalid_utf8, empty text and the zero-based logical stream byte offset of the first bad sequence's lead. All later calls return that error. No valid prefix of the rejected call is delivered; earlier deliveries stand. Successful finish MUST return empty success repeatedly; subsequent input, even empty or invalid, returns false, finished, at −1 and empty text without reopening.

#### Scenario: Later invalid sequence in the same call
- **WHEN** 41 E8 is followed by 8C B6 42 ED A0 80
- **THEN** the first call delivers A and the second reports invalid_utf8 at 5 without returning any text

#### Scenario: Truncated final scalar
- **WHEN** after delivering 61 the decoder accepts F0 9F and the caller finishes
- **THEN** the failure remains at byte 1 on repeated finish and feed calls
