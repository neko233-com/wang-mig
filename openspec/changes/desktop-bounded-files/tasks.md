## 1. Admission
- [x] 1.1 Reproduce the former macOS VM and native failures with a shared Wang fixture.
- [x] 1.2 Implement POSIX desktop VM and native admission, keeping sandbox and byte budgets.
- [x] 1.3 Implement checked long local paths in the native Windows reader using temporary per-path storage.

## 2. Evidence
- [x] 2.1 Verify the same success and refusal vectors in VM and native on macOS.
- [ ] 2.2 Exercise a long Unicode path with the Windows runtime on a Windows machine.
- [ ] 2.3 Verify the corresponding paths on a Linux host.
- [x] 2.4 Check affected platform gates and document the [observed host and Win64 cross-link](verification.md).
