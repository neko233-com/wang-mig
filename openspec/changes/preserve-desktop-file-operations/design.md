## Context

The desktop bounded reader already validates a local project under a normalized root. Old operations still project to the active ANSI code page and use fixed scratch buffers.

## Decisions

Use the existing checked local-path lifetime. Keep UTF-8 in Wang and use extended paths only at the Win32 boundary. Retain root, capability, component and redirect checks. Complete the bounded, non-recursive inventory before recursive cleanup, then delete children before their parent without descending through reparse leaves. Report partial OS failures. Preserve exclusive handle staging, same-handle replacement and existing collision semantics for ordinary atomic targets. Use an independent short name where the ordinary sibling would not fit. The VM uses a short independent name on all hosts.

## Risks / Trade-offs

Directory enumeration and subsequent changes do not make a filesystem transaction against external writers. The native Windows checks must be repeated on a real Windows filesystem. A linked PE here only verifies symbol resolution.
