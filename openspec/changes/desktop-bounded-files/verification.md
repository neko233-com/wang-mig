# Desktop file checks

macOS 27.3, Apple M4, Wang Release SHA-256 `34E528581AFFD17634AEDD852C0F0611464FC35A9F129D60D2B53010D896DF4C`. The earlier VM returned `Unsupported` and native compilation required Win64 MSVC. With this Release, strict ownership and both VM and native runs of `BoundedPathProbe.wang` passed.

| Mode | Observed in both runs |
| --- | --- |
| `--special` | Regular and empty binary data, exact limits through 1 MiB, excess and invalid budgets, denied capabilities, missing file, directory, sandbox escape, final and parent symlinks, FIFO |
| `--atomic-limit` | Atomic replacement of a 255-byte ASCII leaf without an extra sibling |
| `--local` | 29 directory levels, 32 ordered entries, binary transfer, rename, removal preserving a neighbor, text stream seeks, lock lifecycle and temporary children under a narrowed root |

`cargo test -p wang-core --lib limited_file_read_` passed three focused tests. The Win64 cross-build linked a 211,968-byte PE, SHA-256 `169C03D6DE2466897EDF7430BEA3463068ECF19348AE1E13661138B68C63D2D3`. The object SHA-256 was `EB05BF74BFEF34A4EC2F9805E5132207E19891C1B2709592E147BB8F8635C967`. Windows execution, including `--long`, `--windows-root` and `--windows-link`, and Linux execution remain unverified.

## Reproduce on macOS

Run from the Wang checkout in pwsh 7.7+ with a sibling BlackEngine test guard. Use a fresh session without a preconfigured sandbox. The fixture server is unnecessary. The symlinks point at real, readable test data and the FIFO has no peer.

```powershell
$ErrorActionPreference = 'Stop'
if ($env:WANG_SANDBOX) { throw 'Use a fresh process without a sandbox override' }
. ../BlackEngine/scripts/guard.ps1
$w = (Get-Item ./target/release/wang).FullName
$probe = (Get-Item ./crates/wang-core/stdlib/tests/fs/BoundedPathProbe.wang).FullName
$run = New-BeRunCache
Push-Location $run.FullName
try {
    Invoke-BeProcess $w @('check',$probe,'--ownership') 60
    Invoke-BeProcess $w @('build-bin',$probe,'--backend','native','--no-plugins','-o','bin') 180
    $exe = @(Get-ChildItem ./bin -File | Where-Object Extension -eq '')
    if ($exe.Count -ne 1) { throw 'Expected one native executable' }
    $null = New-Item -ItemType Directory -Path ./real
    Set-Content -LiteralPath ./real/ordinary.bin -Value 'test' -NoNewline
    $null = New-Item -ItemType SymbolicLink -Path ./ordinary-link.bin -Target ./real/ordinary.bin
    $null = New-Item -ItemType SymbolicLink -Path ./alias -Target ./real
    Invoke-BeProcess (Get-Command mkfifo -CommandType Application).Source @('pipe.bin') 10
    foreach ($mode in '--atomic-limit','--local','--special') {
        Invoke-BeProcess $w @('run',$probe,'--',$mode) 90
        Invoke-BeProcess $exe[0].FullName @($mode) 60
    }
} finally {
    foreach ($leaf in 'ordinary-link.bin','alias','pipe.bin') {
        [IO.File]::Delete((Join-Path $run.FullName $leaf))
    }
    Pop-Location
    Close-BeRunCache $run
}
```

The same modes are intended for a Linux desktop toolchain. See [Windows host steps](../preserve-desktop-file-operations/verification.md) for separate OS-only cases.

## Compiler packaged for BlackEngine 0.4.0

The macOS arm64 release build removed local user and checkout paths from compiler diagnostics. From the Wang repository in PowerShell, the process-local build settings were

```powershell
$env:CARGO_ENCODED_RUSTFLAGS=@("--remap-path-prefix=$HOME=/build","--remap-path-prefix=$($PWD.Path)=/source/wang") -join [char]31
$env:CARGO_BUILD_JOBS=4
cargo build --release --locked --offline -p wang-cli --bin wang
```

The resulting binary reported Wang 1.0.0, SHA-256 `CAFCDCD16411B80B2925297D5DED715DB27803858A34C16E21096C6CD05727AA`. Local signature verification passed and a string scan no longer found user home paths. This identifies the bundled build, with no new Wang release tag.

The same executable passed the three macOS probe modes above in VM and native, the JsonWire integer digit case and all three bounded Zlib cases in both modes. The cross-linked Windows probe retained its recorded digest. BlackEngine's offline HTTP fixture fetched two unique packages from three entries with two requests in flight, made zero warm requests, rejected HTTP 503 and truncated transfers, and ran the consumer in both modes. No Windows or Linux execution is implied.
