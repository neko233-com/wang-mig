# WangFetch focused verification

The latest scoped pass used macOS 27.3 on Apple M4 and `target/release/wang` SHA-256 `34E528581AFFD17634AEDD852C0F0611464FC35A9F129D60D2B53010D896DF4C`. It covered Document, Verify and the local two-package consumer. The cache, other focused tests and public HTTPS results below are earlier evidence. No external package was executed.

## Standalone build and offline install

From the Wang checkout in PowerShell, choose a fresh output directory.

```powershell
$build = pwsh -NoProfile -File ./scripts/wang-fetch.ps1 | ConvertFrom-Json
$again = pwsh -NoProfile -File ./scripts/wang-fetch.ps1 | ConvertFrom-Json
if (!$again.cacheHit -or $again.sha256 -cne $build.sha256) { throw 'Build cache mismatch' }
pwsh -NoProfile -File ./scripts/wang-fetch.ps1 -Binary $build.executable -Sha256 $build.sha256 -OutDir ./fresh-bin
```

The example checks a local round trip. For a downloaded executable, obtain the expected SHA-256 separately from an authenticated release. The offline copy produced a single executable with the tool search path empty. A wrong digest was refused. In a disposable cache, the first build, rebuild after damaging the executable, and subsequent reuse returned `cacheHit` values false, false and true with matching final digests.

## Focused checks

From the Wang checkout, resolve the compiler and selected input before moving into a fresh private working directory. For example, with the sibling BlackEngine process guard in pwsh 7.7+ run the following. The guard is a test harness dependency only.

```powershell
. ../BlackEngine/scripts/guard.ps1
$w = (Get-Item $(if ($IsWindows) {'target/release/wang.exe'} else {'target/release/wang'})).FullName
$inputs = 'Document','Verify' | ForEach-Object { (Get-Item "tools/wang-fetch/tests/$_.test.wang").FullName }
$run = New-BeRunCache
Push-Location $run.FullName
try {
    foreach ($unit in $inputs) {
        Invoke-BeProcess $w @('check',$unit,'--ownership') 60
        Invoke-BeProcess $w @('test',$unit,'--strict') 90
        Invoke-BeProcess $w @('test',$unit,'--strict','--native') 180
    }
} finally { Pop-Location; Close-BeRunCache $run }
```

| File under `tools/wang-fetch/tests` | VM | Native | Coverage |
| --- | ---: | ---: | --- |
| Document.test.wang | 1 | 1 | Valid UTF-8, invalid bytes, directory, missing path, 262,144 accepted and 262,145 refused |
| Pack.test.wang | 8 | 8 | Prefix boundaries, checksum rejection, OFS/REF deltas and budgets |
| Tree.test.wang | 6 | 6 | Annotated tags, selected subdirectories, invalid trees and depth |
| Package.test.wang | 3 | 3 | Import closure, notices, excluded code and invalid metadata |
| Verify.test.wang | 6 | 6 | Receipt consistency, inventory, binary notices and changed imports |
| Parallel.test.wang | 3 | 3 | Queue caps, stop and drain, worker reply handling |
| Batch.test.wang | 3 | 3 | Deduplication, invalid requests and staging paths |
| Worker.test.wang | 2 | 2 | Worker join and missing replies |

[Binary path checks](../probe-deep-binary-paths/verification.md) also cover four refused link substitutions. The transport fixture in `Transport.test.wang` exercised IPv4 and IPv6 loopback with binary upload and download, a 302 response, over-limit bodies and three concurrent tasks. These loopback cases do not measure timeout duration.

## End-to-end observations

The optional consumer fixture in a sibling BlackEngine checkout can be run from its root with `pwsh -NoProfile -File ./tools/test-plugin-downloader.ps1`. It creates temporary repositories and a loopback server, uses a fresh writable project and removes its test workspace. The standalone client and its build script do not require that checkout.

- The test server used Git to create and serve fixtures. The compiled client ran with PATH pointing to an empty tool directory. Compiler selection and the later consumer used the normal build environment.
- Two local libraries and three requests in lock order produced slots 0, 1, 0. With two workers, peak concurrency was two. The cold install made two GET and two POST requests. Repeating the batch and verifying it offline added zero requests.
- The selected mirror served the second repository. A wrong commit, HTTP 503, interrupted response (libcurl 18), conflicting existing index and locally changed module were refused. The last valid installation remained reusable after the failed batch.
- With external tools restored for the separate consumer step, the fixture used the projected path dependencies. Both VM and native printed `two-packages-46`.
- A public HTTPS check selected `https://github.com/neko233-com/wang-gui.git`, tag `v0.4.0`, commit `d5f037eefcd5cc2ed35bdf85750c167936e8bda3`. A 15,024,380-byte PACK yielded ten projected files totaling 196,286 bytes for wang-gui 0.4.0. Only metadata and contents were checked. No GUI code was compiled or run. The PACK can contain unrelated files even when the installed view excludes them.

Windows WinHTTP, Linux libcurl, stalled-service timeout timing and signed distribution remain unverified. No change to the built-in Git resolver or its checkout cache was tested or required.
