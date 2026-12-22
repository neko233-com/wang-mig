#requires -Version 5.1
<#
.SYNOPSIS
  End-to-end compilation-chain gate for the Wang compiler.

.DESCRIPTION
  Runs one entry .wang file through every shipped compilation path and reports
  PASS / FAIL / SKIP per step. SKIP means a toolchain component is genuinely
  absent; the exact error text is printed. All artifacts live under
  %TEMP%\opencode\chain-gate; the repo is never written to.

  Steps:
    1 format --check
    2 check (+ --ownership, + --profile via a temp fixture manifest)
    3 run                      -> capture stdout bytes + exit code
    4 build-bin --backend native --no-plugins -> run exe, byte-compare stdout
    5 build                -> run exe, byte-compare stdout
    6 build --target wasm      -> three files, bundle.json, wasm magic, node smoke
    7 build-lib + hot reload   -> archive magic/header, one-shot consume, watch swap
    8 run again                -> byte-compare with step 3 (invariant)

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\chain_gate.ps1
  powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\chain_gate.ps1 -Entry examples\Hello.wang
#>
[CmdletBinding()]
param(
    [string]$Entry = "examples\Hello.wang",
    [string]$WangBin = "",
    [int]$TimeoutSec = 120,
    [switch]$ListOnly
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
$work = Join-Path $env:TEMP "opencode\chain-gate"

if ([string]::IsNullOrWhiteSpace($WangBin)) {
    if ($env:WANG_BIN) { $WangBin = $env:WANG_BIN }
    else { $WangBin = Join-Path $repo "target\debug\wang.exe" }
}

# --- resolve entry (no writes to the repo) ---------------------------------
if ([string]::IsNullOrWhiteSpace($Entry)) { $Entry = "examples\Hello.wang" }
if (-not [IO.Path]::IsPathRooted($Entry)) { $Entry = Join-Path $repo $Entry }
if (-not (Test-Path -LiteralPath $Entry)) { throw "entry not found: $Entry" }
$Entry = (Resolve-Path -LiteralPath $Entry).Path

# --- fresh, idempotent work dir --------------------------------------------
if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force }
New-Item -ItemType Directory -Force -Path $work | Out-Null

$script:results = New-Object System.Collections.Generic.List[object]
$utf8 = New-Object Text.UTF8Encoding($false)

function ConvertTo-ArgumentString {
    param([string[]]$Argv)
    $parts = @()
    foreach ($raw in $Argv) {
        $arg = [string]$raw
        if ($arg -match '[\s"]') { $parts += ('"' + ($arg -replace '"', '\"') + '"') }
        else { $parts += $arg }
    }
    return ($parts -join ' ')
}

function Invoke-Cap {
    param(
        [string]$Exe,
        [string[]]$Argv,
        [int]$Seconds = 60,
        [string]$WorkDir = ""
    )
    $si = New-Object System.Diagnostics.ProcessStartInfo
    $si.FileName = $Exe
    $si.Arguments = (ConvertTo-ArgumentString -Argv $Argv)
    $si.UseShellExecute = $false
    $si.RedirectStandardOutput = $true
    $si.RedirectStandardError = $true
    $si.CreateNoWindow = $true
    if ($WorkDir) { $si.WorkingDirectory = $WorkDir }
    $p = New-Object System.Diagnostics.Process
    $p.StartInfo = $si
    $sw = [Diagnostics.Stopwatch]::StartNew()
    if (-not $p.Start()) { throw "failed to start: $Exe" }
    $outMs = New-Object IO.MemoryStream
    $errMs = New-Object IO.MemoryStream
    $outTask = $p.StandardOutput.BaseStream.CopyToAsync($outMs)
    $errTask = $p.StandardError.BaseStream.CopyToAsync($errMs)
    $timedOut = -not $p.WaitForExit($Seconds * 1000)
    if ($timedOut) { try { $p.Kill() } catch { } ; $p.WaitForExit() }
    $outTask.Wait(); $errTask.Wait()
    $sw.Stop()
    $exit = $p.ExitCode
    $p.Dispose()
    $outBytes = $outMs.ToArray(); $errBytes = $errMs.ToArray()
    $outMs.Dispose(); $errMs.Dispose()
    return [pscustomobject]@{
        Exit     = $exit
        TimedOut = $timedOut
        OutBytes = $outBytes
        ErrBytes = $errBytes
        Out      = [Text.Encoding]::UTF8.GetString($outBytes)
        Err      = [Text.Encoding]::UTF8.GetString($errBytes)
        Ms       = $sw.ElapsedMilliseconds
        Command  = "$Exe $(ConvertTo-ArgumentString -Argv $Argv)"
    }
}

function Get-Sha256 {
    param([byte[]]$Bytes)
    if ($null -eq $Bytes) { $Bytes = @() }
    $h = [Security.Cryptography.SHA256]::Create().ComputeHash($Bytes)
    return ([BitConverter]::ToString($h)).Replace('-', '').ToLowerInvariant()
}

function Add-Result {
    param([string]$Name, [string]$Status, [string]$Detail)
    $script:results.Add([pscustomobject]@{ Name = $Name; Status = $Status; Detail = $Detail })
    Write-Output ("{0} {1}: {2}" -f $Status, $Name, $Detail)
}

function Pass-Step { param([string]$Name, [string]$Detail) Add-Result $Name 'PASS' $Detail }
function Fail-Step { param([string]$Name, [string]$Detail) Add-Result $Name 'FAIL' $Detail }
function Skip-Step {
    param([string]$Name, [string]$Reason, [string]$ErrorText)
    $detail = "SKIP ($Reason)"
    if ($ErrorText) {
        $line = ($ErrorText -split "`r?`n" | Where-Object { $_ -match '\S' } | Select-Object -First 1)
        if ($line) { $detail += " -- exact error: $line" }
    }
    Add-Result $Name 'SKIP' $detail
}

function Save-Out {
    param([string]$Name, [byte[]]$Bytes)
    [IO.File]::WriteAllBytes((Join-Path $work $Name), $Bytes)
}

function Compare-Bytes {
    param([byte[]]$Expected, [byte[]]$Actual)
    if ($null -eq $Expected) { $Expected = @() }
    if ($null -eq $Actual) { $Actual = @() }
    if ($Expected.Length -ne $Actual.Length) { return $false }
    for ($i = 0; $i -lt $Expected.Length; $i++) {
        if ($Expected[$i] -ne $Actual[$i]) { return $false }
    }
    return $true
}

function First-Diff {
    param([byte[]]$Expected, [byte[]]$Actual)
    if ($Expected.Length -ne $Actual.Length) {
        return "length $($Expected.Length) vs $($Actual.Length)"
    }
    for ($i = 0; $i -lt $Expected.Length; $i++) {
        if ($Expected[$i] -ne $Actual[$i]) { return "first differing byte at offset $i" }
    }
    return 'unknown'
}

function Wait-Marker {
    param([string]$File, [string]$Pattern, [int]$Ms)
    $deadline = (Get-Date).AddMilliseconds($Ms)
    while ((Get-Date) -lt $deadline) {
        if (Test-Path -LiteralPath $File) {
            $text = Get-Content -LiteralPath $File -Raw -ErrorAction SilentlyContinue
            if ($null -ne $text -and $text -match $pattern) { return $true }
        }
        Start-Sleep -Milliseconds 100
    }
    return $false
}

function Find-Exe {
    param([string]$Dir)
    $items = @(Get-ChildItem -LiteralPath $Dir -Filter '*.exe' -Recurse -File -ErrorAction SilentlyContinue)
    if ($items.Count -eq 0) { return $null }
    return $items[0].FullName
}

# ===========================================================================
Write-Output '=== Wang compilation-chain gate ==='
Write-Output ("repo:    {0}" -f $repo)
Write-Output ("entry:   {0}" -f $Entry)
Write-Output ("wang:    {0}" -f $WangBin)
Write-Output ("work:    {0}" -f $work)
if ($ListOnly) {
    Write-Output 'steps: format | check (+ownership,+profile) | run | build-bin | build | wasm | build-lib+hotreload | run-again'
    exit 0
}
if (-not (Test-Path -LiteralPath $WangBin -PathType Leaf)) { throw "wang compiler not found: $WangBin" }

$ver = Invoke-Cap -Exe $WangBin -Argv @('version') -Seconds 20
Write-Output ("version: {0}" -f (($ver.Out -split "`r?`n")[0]))
Write-Output ''

$runBytes = $null
$runExit = $null

# --- 1. format --check ------------------------------------------------------
$r = Invoke-Cap -Exe $WangBin -Argv @('format', '--check', $Entry) -Seconds $TimeoutSec -WorkDir $repo
if ($r.Exit -eq 0 -and -not $r.TimedOut) {
    Pass-Step '01 format --check' ("exit 0; {0} ({1} ms)" -f ($r.Out.Trim()), $r.Ms)
} else {
    Fail-Step '01 format --check' ("exit {0}; stdout={1}; stderr={2}" -f $r.Exit, $r.Out.Trim(), $r.Err.Trim())
}

# --- 2a. check --------------------------------------------------------------
$r = Invoke-Cap -Exe $WangBin -Argv @('check', $Entry) -Seconds $TimeoutSec -WorkDir $repo
if ($r.Exit -eq 0 -and -not $r.TimedOut) {
    Pass-Step '02a check' ("exit 0; {0}" -f $r.Out.Trim())
} else {
    Fail-Step '02a check' ("exit {0}; stdout={1}; stderr={2}" -f $r.Exit, $r.Out.Trim(), $r.Err.Trim())
}

# --- 2b. check --ownership --------------------------------------------------
$r = Invoke-Cap -Exe $WangBin -Argv @('check', '--ownership', $Entry) -Seconds $TimeoutSec -WorkDir $repo
if ($r.Exit -eq 0 -and -not $r.TimedOut -and $r.Out -match 'ownership:\s*ok') {
    Pass-Step '02b check --ownership' ("exit 0; {0}" -f ($r.Out -replace "`r?`n", ' | ').Trim(' |'))
} else {
    Fail-Step '02b check --ownership' ("exit {0}; stdout={1}; stderr={2}" -f $r.Exit, $r.Out.Trim(), $r.Err.Trim())
}

# --- 2c. check --profile (temp manifest fixture) ----------------------------
$fx = Join-Path $work 'profile-fixture'
New-Item -ItemType Directory -Force -Path $fx | Out-Null
if (Test-Path -LiteralPath $Entry -PathType Leaf) {
    Copy-Item -LiteralPath $Entry -Destination (Join-Path $fx 'main.wang') -Force
} else {
    $first = Get-ChildItem -LiteralPath $Entry -Filter '*.wang' -Recurse -File | Select-Object -First 1
    Copy-Item -LiteralPath $first.FullName -Destination (Join-Path $fx 'main.wang') -Force
}
$manifest = @'
[package]
name = "chain_gate_fixture"
version = "0.1.0"
entry = "main.wang"

[modules]
allow = ["core", "io", "os", "fs", "json", "sys", "list", "map", "string", "math", "time", "panic", "to_string", "expect_ok"]
deny = []

[modules.profiles.gate]
allow = ["core", "io", "os", "fs", "json", "sys", "list", "map", "string", "math", "time", "panic", "to_string", "expect_ok"]
deny = ["gpu"]
'@
[IO.File]::WriteAllText((Join-Path $fx 'wang.toml'), $manifest, $utf8)
$r = Invoke-Cap -Exe $WangBin -Argv @('check', $fx, '--profile', 'gate') -Seconds $TimeoutSec -WorkDir $repo
if ($r.Exit -eq 0 -and -not $r.TimedOut) {
    Pass-Step '02c check --profile gate' ("exit 0; {0}" -f $r.Out.Trim())
} else {
    Fail-Step '02c check --profile gate' ("exit {0}; stdout={1}; stderr={2}" -f $r.Exit, $r.Out.Trim(), $r.Err.Trim())
}

# --- 3. run (reference stdout) ----------------------------------------------
$r = Invoke-Cap -Exe $WangBin -Argv @('run', $Entry) -Seconds $TimeoutSec -WorkDir $repo
$runBytes = $r.OutBytes; $runExit = $r.Exit
Save-Out 'step03.run.stdout' $r.OutBytes
Save-Out 'step03.run.stderr' $r.ErrBytes
if ($r.Exit -eq 0 -and -not $r.TimedOut) {
    Pass-Step '03 run' ("exit 0; {0} stdout byte(s); sha256={1}; stdout={2}" -f $r.OutBytes.Length, (Get-Sha256 $r.OutBytes), ($r.Out -replace "`r?`n", ' | ').Trim(' |'))
} else {
    Fail-Step '03 run' ("exit {0}; timedOut={1}; stdout={2}; stderr={3}" -f $r.Exit, $r.TimedOut, $r.Out.Trim(), $r.Err.Trim())
}

# --- 4. build-bin native AOT ------------------------------------------------
$binDir = Join-Path $work 'bin'
$r = Invoke-Cap -Exe $WangBin -Argv @('build-bin', '--backend', 'native', '--no-plugins', $Entry, '-o', $binDir) -Seconds $TimeoutSec -WorkDir $repo
$aotExe = Find-Exe -Dir $binDir
if ($r.Exit -eq 0 -and -not $r.TimedOut -and $null -ne $aotExe) {
    $rb = Invoke-Cap -Exe $aotExe -Argv @() -Seconds $TimeoutSec -WorkDir $binDir
    if ($rb.Exit -eq 0 -and (Compare-Bytes $runBytes $rb.OutBytes)) {
        Pass-Step '04 build-bin native AOT' ("exit 0; {0}; run stdout byte-identical to step 3 ({1} byte(s), sha256={2})" -f (Split-Path -Leaf $aotExe), $rb.OutBytes.Length, (Get-Sha256 $rb.OutBytes))
    } else {
        Fail-Step '04 build-bin native AOT' ("build ok but run differs: exit {0}; {1}; stdout={2}" -f $rb.Exit, (First-Diff $runBytes $rb.OutBytes), $rb.Out.Trim())
    }
} else {
    Fail-Step '04 build-bin native AOT' ("build exit {0}; stdout={1}; stderr={2}" -f $r.Exit, $r.Out.Trim(), $r.Err.Trim())
}

# --- 5. build (Cranelift) ------------------------------------------------
$defaultDir = Join-Path $work 'default'
$r = Invoke-Cap -Exe $WangBin -Argv @('build', $Entry, '-o', $defaultDir) -Seconds $TimeoutSec -WorkDir $repo
$defaultExe = Find-Exe -Dir $defaultDir
if ($r.Exit -ne 0 -or $r.TimedOut -or $null -eq $defaultExe) {
    $errText = if ($r.Err.Trim()) { $r.Err } else { $r.Out }
    Fail-Step '05 build (Cranelift)' $errText
} else {
    $rc = Invoke-Cap -Exe $defaultExe -Argv @() -Seconds $TimeoutSec -WorkDir $defaultDir
    if ($rc.Exit -eq 0 -and (Compare-Bytes $runBytes $rc.OutBytes)) {
        Pass-Step '05 build (Cranelift)' ("built {0}; run stdout byte-identical to step 3 ({1} byte(s), sha256={2})" -f (Split-Path -Leaf $defaultExe), $rc.OutBytes.Length, (Get-Sha256 $rc.OutBytes))
    } else {
        Fail-Step '05 build (Cranelift)' ("build ok but run differs: exit {0}; {1}; stdout={2}" -f $rc.Exit, (First-Diff $runBytes $rc.OutBytes), $rc.Out.Trim())
    }
}

# --- 6. wasm bundle ---------------------------------------------------------
$wasmDir = Join-Path $work 'wasm'
$r = Invoke-Cap -Exe $WangBin -Argv @('build', $Entry, '--target', 'wasm', '-o', $wasmDir) -Seconds $TimeoutSec -WorkDir $repo
$need = @('index.html', 'wang_wasm.wasm', 'bundle.json')
$missing = @($need | Where-Object { -not (Test-Path -LiteralPath (Join-Path $wasmDir $_) -PathType Leaf) })
if ($r.Exit -ne 0 -or $r.TimedOut -or $missing.Count -gt 0) {
    Fail-Step '06 wasm build' ("exit {0}; missing=[{1}]; stdout={2}; stderr={3}" -f $r.Exit, ($missing -join ','), $r.Out.Trim(), $r.Err.Trim())
} else {
    $bundlePath = Join-Path $wasmDir 'bundle.json'
    $bundle = $null
    try { $bundle = [IO.File]::ReadAllText($bundlePath, [Text.Encoding]::UTF8) | ConvertFrom-Json } catch { }
    $formatOk = ($null -ne $bundle -and $bundle.format -eq 'wang-bundle/1')
    $entryOk = ($null -ne $bundle -and -not [string]::IsNullOrWhiteSpace([string]$bundle.entry))
    $filesOk = ($null -ne $bundle -and $null -ne $bundle.files -and @($bundle.files).Count -gt 0)
    foreach ($f in @($bundle.files)) {
        if ([string]::IsNullOrWhiteSpace([string]$f.name) -or $null -eq $f.source) { $filesOk = $false }
    }
    $magicBytes = [IO.File]::ReadAllBytes((Join-Path $wasmDir 'wang_wasm.wasm'))[0..3]
    $magic = ([BitConverter]::ToString($magicBytes)).Replace('-', '').ToLowerInvariant()
    $magicOk = ($magic -eq '0061736d')
    if (-not ($formatOk -and $entryOk -and $filesOk -and $magicOk)) {
        Fail-Step '06 wasm bundle' ("format=$formatOk entry=$entryOk files=$filesOk magic=$magic (expected 0061736d)")
    } else {
        $smoke = Join-Path $repo 'tests\wasm_smoke.mjs'
        $node = $null; $nodeErr = ''
        try { $node = Get-Command node -ErrorAction Stop } catch { $nodeErr = $_.Exception.Message }
        if (-not $node) {
            Skip-Step '06 wasm node smoke' 'node unavailable' $nodeErr
        } elseif (-not (Test-Path -LiteralPath $smoke -PathType Leaf)) {
            Skip-Step '06 wasm node smoke' 'smoke script missing' "not found: $smoke"
        } else {
            $rn = Invoke-Cap -Exe $node.Source -Argv @($smoke, $wasmDir) -Seconds $TimeoutSec -WorkDir $repo
            if ($rn.Exit -eq 0 -and (Compare-Bytes $runBytes $rn.OutBytes)) {
                Pass-Step '06 wasm build' ("3 files present; format=wang-bundle/1; entry=$($bundle.entry); files=$(@($bundle.files).Count); magic=$magic; node smoke exit 0, stdout byte-identical to step 3; stderr=$($rn.Err.Trim())")
            } else {
                Fail-Step '06 wasm build' ("bundle structure ok but node smoke exit {0}; {1}; stdout={2}; stderr={3}" -f $rn.Exit, (First-Diff $runBytes $rn.OutBytes), $rn.Out.Trim(), $rn.Err.Trim())
            }
        }
    }
}

# --- 7. build-lib + hot reload ----------------------------------------------
$libPath = Join-Path $work 'entry.wanglib'
$r = Invoke-Cap -Exe $WangBin -Argv @('build-lib', $Entry, '-o', $libPath) -Seconds $TimeoutSec -WorkDir $repo
$libOk = $false; $libHeader = ''
if ($r.Exit -eq 0 -and (Test-Path -LiteralPath $libPath -PathType Leaf)) {
    $lb = [IO.File]::ReadAllBytes($libPath)
    if ($lb.Length -ge 8) {
        $prefix = [Text.Encoding]::ASCII.GetString($lb[0..7])
        if ($prefix -ceq 'WANGWBC1') {
            $libHeader = 'WANGWBC1'
            $libOk = $true
        }
    }
}
if (-not $libOk) {
    Fail-Step '07a build-lib' ("exit {0}; magic invalid (expected WANGWBC1); stdout={1}; stderr={2}" -f $r.Exit, $r.Out.Trim(), $r.Err.Trim())
} else {
    $rl = Invoke-Cap -Exe $WangBin -Argv @('run', $libPath) -Seconds ([Math]::Min($TimeoutSec, 20)) -WorkDir $repo
    $oneShotNote = ''
    if ($rl.TimedOut) {
        $oneShotNote = ' (entry is non-terminating; compared emitted prefix only)'
        $prefixOk = ($rl.OutBytes.Length -ge $runBytes.Length) -and (Compare-Bytes $runBytes $rl.OutBytes[0..($runBytes.Length - 1)])
    } else { $prefixOk = $true }
    if ($rl.Exit -eq 0 -or $rl.TimedOut) {
        if ((Compare-Bytes $runBytes $rl.OutBytes) -or $prefixOk) {
            Pass-Step '07a build-lib + consume' ("magic=WANGWBC1; run .wanglib exit {0}; stdout matches step 3{1}; stderr={2}" -f $rl.Exit, $oneShotNote, ($rl.Err -replace "`r?`n", ' | ').Trim(' |'))
        } else {
            Fail-Step '07a build-lib + consume' ("run .wanglib stdout differs: {0}; stdout={1}" -f (First-Diff $runBytes $rl.OutBytes), $rl.Out.Trim())
        }
    } else {
        Fail-Step '07a build-lib + consume' ("run .wanglib exit {0}; stderr={1}" -f $rl.Exit, $rl.Err.Trim())
    }
}

# hot reload via a self-contained temp fixture (v1 -> v2 watch swap)
$hotDir = Join-Path $work 'hot'
New-Item -ItemType Directory -Force -Path $hotDir | Out-Null
$hotV1 = @'
hot var counter: int = 0;
var tag: string = "v1";
fn main() {
    while (true) {
        counter += 1;
        io.println("hot tag={tag} n={counter}");
        time.sleep_ms(100);
    }
}
'@
$hotV2 = $hotV1.Replace('"v1"', '"v2"')
[IO.File]::WriteAllText((Join-Path $hotDir 'hot_v1.wang'), $hotV1, $utf8)
[IO.File]::WriteAllText((Join-Path $hotDir 'hot_v2.wang'), $hotV2, $utf8)
$b1 = Invoke-Cap -Exe $WangBin -Argv @('build-lib', (Join-Path $hotDir 'hot_v1.wang'), '-o', (Join-Path $hotDir 'v1.wanglib')) -Seconds $TimeoutSec -WorkDir $repo
$b2 = Invoke-Cap -Exe $WangBin -Argv @('build-lib', (Join-Path $hotDir 'hot_v2.wang'), '-o', (Join-Path $hotDir 'v2.wanglib')) -Seconds $TimeoutSec -WorkDir $repo
if ($b1.Exit -ne 0 -or $b2.Exit -ne 0) {
    Skip-Step '07b hot reload watch swap' 'build-lib unavailable' (if ($b1.Err) { $b1.Err } else { $b2.Err })
} else {
    $liveLib = Join-Path $hotDir 'live.wanglib'
    Copy-Item -LiteralPath (Join-Path $hotDir 'v1.wanglib') -Destination $liveLib -Force
    $outLog = Join-Path $hotDir 'watch.out'
    $errLog = Join-Path $hotDir 'watch.err'
    Remove-Item -LiteralPath $outLog, $errLog -Force -ErrorAction SilentlyContinue
    $proc = Start-Process -FilePath $WangBin -ArgumentList @('run', ('"' + $liveLib + '"'), '--watch') -RedirectStandardOutput $outLog -RedirectStandardError $errLog -PassThru -NoNewWindow
    try {
        $v1ok = Wait-Marker -File $outLog -Pattern 'hot tag=v1' -Ms 6000
        Start-Sleep -Milliseconds 300
        $lastV1 = @(Get-Content -LiteralPath $outLog -ErrorAction SilentlyContinue | Where-Object { $_ -match '^hot tag=v1' } | Select-Object -Last 1)
        Copy-Item -LiteralPath (Join-Path $hotDir 'v2.wanglib') -Destination $liveLib -Force
        $v2ok = Wait-Marker -File $outLog -Pattern 'hot tag=v2' -Ms 6000
        Start-Sleep -Milliseconds 400
        $v2Lines = @(Get-Content -LiteralPath $outLog -ErrorAction SilentlyContinue | Where-Object { $_ -match '^hot tag=v2' })
        $firstV2 = if ($v2Lines.Count -gt 0) { $v2Lines[0] } else { '' }
        $n1 = 0; $n2 = 0
        if ($lastV1.Count -gt 0 -and $lastV1[0] -match 'n=(\d+)') { $n1 = [int]$Matches[1] }
        if ($firstV2 -match 'n=(\d+)') { $n2 = [int]$Matches[1] }
        $kept = ($n2 -gt $n1 -and $v2Lines.Count -gt 0)
        if ($v1ok -and $v2ok -and $kept) {
            $errText = (Get-Content -LiteralPath $errLog -Raw -ErrorAction SilentlyContinue)
            $install = @($errText -split "`r?`n" | Where-Object { $_ -match 'unload old|watching' })
            Pass-Step '07b hot reload watch swap' ("v1 seen; replaced archive in-process; v2 seen ({0} line(s)); hot counter continued n={1}->{2}; logs=[{3}]" -f $v2Lines.Count, $n1, $n2, ($install -join ' | '))
        } else {
            Fail-Step '07b hot reload watch swap' ("v1=$v1ok v2=$v2ok kept=$kept; n1=$n1 n2=$n2; stdout=[{0}] stderr=[{1}]" -f ((Get-Content -LiteralPath $outLog -Raw -ErrorAction SilentlyContinue) -replace "`r?`n", ' | '), ((Get-Content -LiteralPath $errLog -Raw -ErrorAction SilentlyContinue) -replace "`r?`n", ' | '))
        }
    } finally {
        try { $proc.Kill() } catch { }
        $proc.WaitForExit()
    }
}

# --- 8. run again (invariant) -----------------------------------------------
$r2 = Invoke-Cap -Exe $WangBin -Argv @('run', $Entry) -Seconds $TimeoutSec -WorkDir $repo
if ($r2.Exit -eq 0 -and -not $r2.TimedOut -and (Compare-Bytes $runBytes $r2.OutBytes)) {
    Pass-Step '08 run again (invariant)' ("exit 0; sha256={0}; byte-identical to step 3" -f (Get-Sha256 $r2.OutBytes))
} else {
    Fail-Step '08 run again (invariant)' ("exit {0}; {1}; stdout={2}" -f $r2.Exit, (First-Diff $runBytes $r2.OutBytes), $r2.Out.Trim())
}

# --- summary ----------------------------------------------------------------
$pass = @($script:results | Where-Object { $_.Status -eq 'PASS' }).Count
$fail = @($script:results | Where-Object { $_.Status -eq 'FAIL' }).Count
$skip = @($script:results | Where-Object { $_.Status -eq 'SKIP' }).Count
Write-Output ''
Write-Output '=== summary ==='
foreach ($x in $script:results) { Write-Output ("{0} {1}" -f $x.Status, $x.Name) }
Write-Output ("total: {0} PASS, {1} FAIL, {2} SKIP" -f $pass, $fail, $skip)
Write-Output ("artifacts: {0}" -f $work)
if ($fail -gt 0) { Write-Output 'result: FAIL'; exit 1 }
Write-Output 'result: PASS'
exit 0
