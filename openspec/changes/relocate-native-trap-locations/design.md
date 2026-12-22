## Decision

Derive each label once from its checked source and package root using lexical path components. Do not consult the filesystem at lowering time. Normal modules keep their nested path, dependencies receive their checked module number. Paths outside the declared root receive a numbered basename, never a relative escape. Render separators as `/`. A root at a filesystem volume boundary is not an acceptable project prefix.

## Compatibility and cost

This refines native execution of R14. Command-line source diagnostics remain anchored to the true source. Consumers that used native absolute paths should resolve relative labels against the package source instead. Work scales with checked module paths once per compilation. A new native cache key excludes objects containing the former strings. Existing external symbol and debugger contracts are independent.
