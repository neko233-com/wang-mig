# WangFetch

`wang-fetch` installs standalone Wang source packages over public Git smart HTTP(S). It runs without Git, Wang or a shell once built. Online operations use WinHTTP on Windows or the system libcurl and C runtime on macOS and Linux. Offline verification skips transport startup.

## Build or copy one executable

From the Wang repository in PowerShell 7.5 or newer, run

```powershell
$tool = pwsh -NoProfile -File ./scripts/wang-fetch.ps1 -OutDir ./bin | ConvertFrom-Json
$fetch = $tool.executable
```

For a native build, the script selects an explicit `-WangExe PATH`, then `WANG_EXE`, then the checkout's `target/release/wang` (`wang.exe` on Windows). A missing selected compiler fails the build. There is no PATH or debug fallback. Use a current Release with bounded desktop file reads and zlib prefix decoding. `Pack.wang` uses `import zlib;` from that compiler. Updating the standard-library source takes effect after the compiler is rebuilt.

The script checks ownership before a fresh native build with plugins disabled. Its single slot under `target/wang-fetch/<os>-<arch>` tracks the exact compiler digest, script, build flags, host, CC, SDKROOT, package manifest, optional lock and Wang modules under `src/`. Reuse also requires the matching executable SHA-256. Use `-CacheDir` for an isolated slot. Omit `-OutDir` to run directly from the cache.

A publisher can distribute just `wang-fetch` (`wang-fetch.exe` on Windows) for the target host. Given a native binary and its independently trusted SHA-256, an offline install needs only the script and PowerShell.

```powershell
$tool = pwsh -NoProfile -File ./scripts/wang-fetch.ps1 -Binary $file -Sha256 $trustedDigest -OutDir ./bin | ConvertFrom-Json
$fetch = $tool.executable
```

The copy step leaves PATH alone and refuses to overwrite a different executable. For upgrades, choose a fresh directory. The script returns `executable`, `sha256`, `source` and `cacheHit` as JSON. Tests and build intermediates stay outside the installed directory.

## Fetch a package

Replace the illustrative URL and commit with a real repository and a trusted lowercase 40-digit commit. Inspection shows what a server advertises. Obtain the pin independently before installation.

```powershell
$url = 'https://example.org/owner/mathlib.git'
$pin = '0123456789abcdef0123456789abcdef01234567'
& $fetch inspect $url --tag v1.0.0
& $fetch fetch $url --tag v1.0.0 --commit $pin --into vendor
```

Use one of `--tag NAME`, `--branch NAME` or `--ref REF`, defaulting to HEAD. For a nested package use `fetch --subdir libs/mathlib`. An optional `--mirror URL` selects a single alternative repository endpoint. An HTTPS origin requires an HTTPS mirror. Credentials and redirects are unsupported. The advertisement limit is 1 MiB and the Git response limit is 32 MiB.

Choose a relative destination with existing, unlinked parents. Read the `entries` array from the result or `vendor/index.json`. With one package, use the following local dependency in your own manifest.

```toml
[dependencies]
mathlib = { path = "vendor/0/package" }
```

The package must have a standalone `wang.toml` with a name, version and production entry in `src/`. External dependencies are unsupported. The manifest, reachable production Wang sources and supported root LICENSE and NOTICE files are installed. Tests, examples, assets and Git metadata are excluded from this view. Inline tests in production modules are rejected. Other repository files may still travel in the Git pack. WangFetch does not run the downloaded package or edit your manifest or lock.

## Batch and verify

Save a UTF-8 manifest such as `deps.json` with 1–64 rows, up to 256 KiB. The optional string fields `subdir` and `mirror` use the same rules as individual requests.

```json
{
  "format": "wang-fetch/1",
  "packages": [
    {"url":"https://example.org/owner/mathlib.git","ref":"refs/tags/v1.0.0","commit":"0123456789abcdef0123456789abcdef01234567"}
  ]
}
```

```powershell
& $fetch batch deps.json --into libraries --jobs 2
& $fetch verify deps.json --into libraries
```

Only batch accepts `--jobs` (1–4, default 2). Entries follow input order and identical requests share a slot. Publication waits for the full batch. Repeating the same install checks the local receipts and package files before reuse. A mismatch leaves the destination intact. Offline verification checks local consistency and cannot establish publisher identity. The native CLI prints JSON and exits with code 2 on a reported error. Check `cleanupRequired` for any staging directory it could not remove.

Use an installation directory you control and keep it stable during verification. Queue and index reads require valid UTF-8 within 256 KiB. The verifier reads package files up to 1 MiB through the bounded file API. Larger files use their individual package limits and size checks around an ordinary read. [Host evidence and remaining checks](../../openspec/changes/wang-fetch-smart-http/verification.md) distinguish the standalone client from its build and test tools.

## Existing package manager

`wang get` still dispatches directly to its built-in manifest resolver and Git installer. It has no selectable downloader hook. The WangFetch manifest is separate from `wang.lock`. Use the local dependency above to consume fetched source.
