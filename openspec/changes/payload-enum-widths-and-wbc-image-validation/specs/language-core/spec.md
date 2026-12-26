## ADDED Requirements

### Requirement: Narrow scalar payload enum widths
Named payload enum cases MUST accept `int8`, `int16`, `int32`, `uint8`, `uint16`, `uint32` and `bool` payloads (one scalar per case), rejecting unsupported types and out-of-range literals at check time. Pattern bindings MUST restore the exact declared signedness/width; VM, WBC and native AOT results MUST agree.

#### Scenario: Narrow signed and unsigned roundtrip
- **WHEN** `EnumBits.Signed8(-128)`, `EnumBits.Signed16(-32768)`, `EnumBits.Unsigned8(255)` and `EnumBits.Unsigned16(65535)` are constructed and matched
- **THEN** VM, WBC and native AOT produce `-128`, `-32768`, `255`, `65535` without loss.

#### Scenario: Out-of-range and unsupported payloads
- **WHEN** a case uses `int64`/`float64`/`string`, or a narrow integer literal is outside its range
- **THEN** checking rejects the declaration or constructor.
