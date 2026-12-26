# Design

- `PayloadLane` adds `Int8`, `Int16`, `UInt8`, `UInt16` mapping to existing `SumPayload` widths and 32-bit low word lane mask; tag remains high-word ordinal.
- Register IR verifier validates lane tag mask/extract mask for widths 1/8/16/32; constructor lowering derives expected kind from `lane.ty()` rather than a hardcoded three-case match.
- WBC lowerer normalizes narrow signed/unsigned `PayloadExtract` output with existing `WrapI32`/`WrapI64` helpers; AOT pattern already normalizes via `normalize_number`.
- Image validator checks unique export names, unique field names per type and that every `interfaces` handle exists in the type table.
