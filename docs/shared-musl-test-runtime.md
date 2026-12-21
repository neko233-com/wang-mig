# Shared hosted runtime for x64 musl native tests

`wang test . --native --strict` keeps an isolated Wang object and linked
executable for each test file. On x64 musl with the default native GCC,
eligible workers in that one command share the same two C runtime objects.
Each object is compiled from the exact preprocessed input (including
system headers), with the existing optimization and section flags. The
command captures the driver, cc1, assembler and environment; a tool that
cannot be identified or changes while the suite runs is not reused.

The objects are only used within their owning command, in a fresh mode-0700
directory under the sticky local temporary root. No repository cache,
prior process or user-supplied object is trusted. The shared stage is
removed when the test command exits normally. Custom compilers, compiler
changes and unsupported platforms retain the ordinary path.

Every test file still checks and compiles Wang code, links and runs its
own static ELF, and gets the same pruning and strictness checks. This
does not alter the Kiri gate, hosted cache receipt, Windows self-linker
or `build-bin` behavior. `WANG_AOT_TIMING=1` reports the shared runtime
code-generation events.
