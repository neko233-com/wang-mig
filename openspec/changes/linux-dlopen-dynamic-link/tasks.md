## 1. Implementation and verification

- [x] 1.1 Implement `program_needs_dynamic_linux` and `dynamic_linux` parameter threading through `link_hosted_posix`, `cross_link` and `linux_link_flags`, with unit tests in `crates/wang-aot/src/lib.rs` and updated call in `crates/wang-aot/src/abi_no_unwind_tests.rs`.
- [x] 1.2 Update `docs/aot-cranelift.md`, `docs/cross-compilation.md` and `docs/developer-gates.md` to document the exact glibc vs musl rule.
- [x] 1.3 Run focused `cargo test` cases and rebuild Wang Release on macOS and Linux; verify native Linux and macOS-cross Linux GUI `dlopen` executables run without SIGSEGV and pure musl CLI remains static.
