## ADDED Requirements

### Requirement: WBC image export, field and interface metadata validation
`WangImage::validate` MUST reject duplicate export names, duplicate field names within one type and interface handle references absent from the type table. WBC `PayloadExtract` MUST normalize narrow payload lanes so signed/unsigned widths agree with VM and native AOT.

#### Scenario: Duplicate export or dangling interface cannot load
- **WHEN** an image contains two exports with the same name, duplicate type field name, or a type interface handle not present in `types`
- **THEN** image validation returns a typed image error before installation.
