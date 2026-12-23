## ADDED Requirements

### Requirement: Dynamic libc linkage for glibc Linux AOT programs that dlopen

For Linux targets with non-musl environment, the native AOT linker MUST omit `-static` when the linked program uses runtime dynamic loading or plugin/appended host linkage, and MUST keep `-static` otherwise. Musl Linux targets MUST always keep `-static`.

#### Scenario: Pure CLI stays static

- **GIVEN** a Linux glibc AOT program whose object does not reference `wang_ptr_resolve` or `wang_ffi_resolve` and links no plugins or appended host
- **WHEN** `wang build-bin` links the executable on Linux or via cross-linking
- **THEN** linker flags include `-static` and the resulting ELF is statically linked

#### Scenario: FFI or GUI dlopen program links dynamic glibc

- **GIVEN** a glibc Linux AOT program using `Ptr.Resolve` (or any symbol requiring `wang_ptr_resolve`/`wang_ffi_resolve`), or a plugin host
- **WHEN** the executable is linked
- **THEN** `-static` is omitted and the program runs `dlopen` against one shared glibc without SIGSEGV

#### Scenario: Musl target remains static

- **GIVEN** `--target linux` (`x86_64-unknown-linux-musl`) or another `*-musl` target even when the program references `wang_ptr_resolve`
- **WHEN** the executable is linked
- **THEN** `-static` is still passed to the linker
