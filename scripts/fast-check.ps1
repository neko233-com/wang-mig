#Requires -Version 7.5
[CmdletBinding()]
param(
    [string]$Base = '',
    [string[]]$Paths = @(),
    [switch]$Batch
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/..").Path
Set-Location $root
$wangExe = if (Test-Path 'target/debug/wang.exe') { Join-Path $root 'target/debug/wang.exe' } else { Join-Path $root 'target/debug/wang' }
$logDir = Join-Path $root 'build/fast-check'
New-Item -ItemType Directory -Force $logDir | Out-Null
$log = Join-Path $logDir ((Get-Date -Format 'yyyyMMdd-HHmmss') + '.log')
$script:failed = @()
$script:passed = 0

function Invoke-Check([string]$Name, [scriptblock]$Command) {
    "== $Name" | Add-Content -LiteralPath $log
    $output = ''
    $code = 0
    try {
        $output = (& $Command 2>&1 | Out-String)
        if ($null -ne $LASTEXITCODE) { $code = $LASTEXITCODE }
    } catch {
        $output = ($_ | Out-String)
        $code = 1
    }
    if ($output) { $output | Add-Content -LiteralPath $log }
    if ($code -ne 0) {
        Write-Host "FAIL $Name"
        ($output -split "`r?`n" | Where-Object { $_ } | Select-Object -Last 15) | ForEach-Object { Write-Host "  $_" }
        $script:failed += $Name
    } else {
        Write-Host "ok   $Name"
        $script:passed++
    }
}

function Need-Wang {
    if (-not (Test-Path $wangExe)) { throw "missing $wangExe; run cargo build -p wang-cli once" }
    return $wangExe
}

if ($Batch) {
    $wang = Need-Wang
    Invoke-Check 'format' { & $wang format . --check }
    Invoke-Check 'cargo-check-all-targets' { cargo check --workspace --all-targets --offline -q }
    Invoke-Check 'cargo-test-all-targets' { cargo test --workspace --all-targets --offline -q }
    Invoke-Check 'wang-test-stdlib' { & $wang test crates/wang-core/stdlib/tests --strict -q -j 4 }
    Invoke-Check 'wang-test-tests' { & $wang test tests --strict -q -j 4 }
    Invoke-Check 'wang-test-examples' { & $wang test examples --strict -q -j 4 }
} else {
    $files = @()
    $expanded = @($Paths | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
    if ($expanded.Count -gt 0) {
        $files = $expanded
    } else {
        if ($Base) { $files += git diff --name-only $Base -- }
        $files += git diff --name-only --
        $files += git diff --cached --name-only
        $files += git ls-files --others --exclude-standard
    }
    $files = @($files | Where-Object { $_ } | Sort-Object -Unique)
    if ($files.Count -eq 0) {
        Write-Host 'no changes'
        exit 0
    }
    $rust = @($files | Where-Object { $_ -match '\.rs$' -or $_ -match '^Cargo\.(toml|lock)$' })
    $wangFiles = @($files | Where-Object { $_ -match '\.wang$' -or $_ -eq 'wang.toml' })
    $crates = @()
    foreach ($f in $files) {
        if ($f -match '^crates/([^/]+)/') {
            $name = $Matches[1]
            if (Test-Path "crates/$name/Cargo.toml") { $crates += $name }
        }
    }
    if ($files -match '^Cargo\.(toml|lock)$') {
        $crates += @('wang-core', 'wang-aot', 'wang-cli', 'wang-host', 'wang-embed')
    }
    $crates = @($crates | Where-Object { $_ -match '^wang-' } | Sort-Object -Unique)

    if ($wangFiles.Count -gt 0) {
        $wang = Need-Wang
        Invoke-Check 'format' { & $wang format . --check }
    }
    if ($rust.Count -gt 0) {
        Invoke-Check 'cargo-check-workspace' { cargo check --workspace --all-targets --offline -q }
    }
    if ($crates -contains 'wang-core') {
        Invoke-Check 'test-wang-core-lib' { cargo test -p wang-core --lib --offline -q }
    }
    if ($crates -contains 'wang-aot') {
        Invoke-Check 'test-wang-aot-lib' { cargo test -p wang-aot --lib --offline -q }
        Invoke-Check 'test-wang-aot-assets' { cargo test -p wang-aot --test asset_manifest --offline -q }
    }
    foreach ($crate in @('wang-core', 'wang-cli', 'wang-aot', 'wang-host', 'wang-embed')) {
        if ($crates -notcontains $crate) { continue }
        $tests = @()
        foreach ($f in $files) {
            if ($f -match "^crates/$crate/tests/([^/]+)\.rs$") { $tests += $Matches[1] }
        }
        foreach ($t in @($tests | Sort-Object -Unique)) {
            Invoke-Check "test-$crate-$t" { cargo test -p $crate --test $t --offline -q }
        }
    }
    if ($crates -contains 'wang-cli' -and @($files | Where-Object { $_ -match '^crates/wang-cli/src/.*\.rs$' }).Count -gt 0) {
        Invoke-Check 'test-wang-cli-bin-unit' { cargo test -p wang-cli --bin wang --offline -q }
    }
    if ($crates -contains 'wang-host' -or $crates -contains 'wang-embed') {
        foreach ($crate in @($crates | Where-Object { $_ -in @('wang-host', 'wang-embed') })) {
            Invoke-Check "test-$crate" { cargo test -p $crate --tests --offline -q }
        }
    }
    if (@($files | Where-Object { $_ -match '^crates/wang-core/stdlib/' }).Count -gt 0) {
        $wang = Need-Wang
        Invoke-Check 'wang-test-stdlib' { & $wang test crates/wang-core/stdlib/tests --strict -q -j 4 }
    }
    if (@($files | Where-Object { $_ -match '^examples/' }).Count -gt 0) {
        $wang = Need-Wang
        Invoke-Check 'wang-test-examples' { & $wang test examples --strict -q -j 4 }
    }
    $changedTests = @($files | Where-Object { $_ -match '\.test\.wang$' -and $_ -notmatch '^crates/wang-core/stdlib/' -and $_ -notmatch '^examples/' -and $_ -notmatch '^tests/' })
    if ($changedTests.Count -gt 0) {
        $wang = Need-Wang
        foreach ($t in $changedTests) {
            Invoke-Check "wang-test-$t" { & $wang test $t --strict -q -j 4 }
        }
    }
    if (@($files | Where-Object { $_ -match '^tests/.*\.test\.wang$' }).Count -gt 0) {
        $wang = Need-Wang
        Invoke-Check 'wang-test-tests' { & $wang test tests --strict -q -j 4 }
    }
}
Write-Host "fast-check: $script:passed passed, $($script:failed.Count) failed (log $log)"
if ($script:failed.Count -gt 0) { exit 1 }
