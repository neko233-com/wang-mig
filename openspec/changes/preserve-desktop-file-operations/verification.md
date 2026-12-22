# Project file operations

See [the shared Release fixture](../desktop-bounded-files/verification.md) for the exact compiler, macOS VM/native results, commands and Win64 PE/object digests. The fixture uses `crates/wang-core/stdlib/tests/fs/DeepFileOps.wang` through `BoundedPathProbe.wang`. The ordinary macOS tree stays within the host path budget. Its 255-byte ASCII name also measures 255 UTF-16 units. Neither that result nor a linked Win64 executable establishes Windows runtime behavior.

## Windows follow-up

Use the same guarded ownership check and native build with `target/release/wang.exe`. Select the single `.exe` in a fresh build directory. Run each case once with the VM and once with the native executable, each in a fresh owned working directory. Do not run the POSIX `--special` fixture on Windows.

| Argument | Required setup and checks |
| --- | --- |
| `--atomic-limit` | Existing 255-unit leaf is replaced and only one file remains. |
| `--local` | Shorter nested Unicode names exercise traversal, transfer, seek, locks, removal and temporary children. |
| `--long` | Use a local volume. The probe creates a relative UTF-8 path longer than 1,024 bytes, checks bounded reads and cwd changes, then exercises the deep operation suite. |
| `--windows-root` | Use an empty absolute sandbox directory distinct from cwd. Check the created files under `root-case` in the sandbox and their absence under cwd. |
| `--windows-link` | Use a second empty sandbox. If the OS refuses symlink creation record the diagnostic and leave this case unverified. Never change host permissions. |

For the last two cases set `$env:WANG_SANDBOX` to the full path of the new sandbox before dispatch. Save and restore the original environment in `finally`. Each invocation takes one mode. Use `Invoke-BeProcess $w @('run',$probe,'--',$mode) 90` or `Invoke-BeProcess $exe @($mode) 60` with absolute executable paths.

For a successful link run, verify the host attributes before cleanup. VM and native can disagree on `is_dir` for an unfollowed link, so the Wang probe checks `is_symlink` and the host checks the directory type.

```powershell
$item = Get-Item -Force -LiteralPath (Join-Path $env:WANG_SANDBOX 'link-case/relative')
$flags = [IO.FileAttributes]::Directory -bor [IO.FileAttributes]::ReparsePoint
if (($item.Attributes -band $flags) -ne $flags -or $item.LinkTarget -cne '同级目录') {
    throw 'Unexpected directory link type or relative target'
}
```

Remove only the verified link itself before releasing the private test lease. Windows and Linux runtime checks remain open.
