## Scope and verification

- [x] Register scalar Option combinator checking for predicates/fallback and named callback Map/AndThen/OrElse, including rejection tests.
- [x] Lower Option combinators through shared register IR and implement VM, WBC and AOT paths without heap wrappers.
- [x] Return unified package-scoped `schemas` with stable `wsch1:`/`wfld1:` from `wang stable-symbols --json`, preserving existing symbol output.
- [x] Test cross-version/rename/reorder namespace-scoped schema and field IDs, including tombstone field stability.
- [x] Embed validated persistent schema/field metadata in optional WBC section 13 when a readable package stable_id exists; roundtrip and malformed-entry rejection tested.
- [x] Run VM/native/WBC regression suites and sync docs/capability summaries; Kiri Stable on `1bed9f49` passed 56875/2 skipped/native 56875.
