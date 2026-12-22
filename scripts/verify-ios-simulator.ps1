#requires -Version 7.4
# Real iOS Simulator WBC regression verification for wang-cli.
# Builds the CLI for aarch64-apple-ios-sim, builds WBC archives/bundles, and
# runs them on an already-booted simulator via `xcrun simctl spawn`.
param(
    [string]$Device = 'booted',
    [int]$Runs = 3,
    [switch]$SkipBuild,
    [switch]$KeepTemp
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

if (!$IsMacOS -or ((uname -sm) -cne 'Darwin arm64')) { throw 'Need a native Darwin arm64 session' }
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

$devDir = '/Applications/Xcode.app/Contents/Developer'
if (Test-Path $devDir) {
    $env:DEVELOPER_DIR = $devDir
} elseif ((xcode-select -p) -notmatch 'Xcode\.app') {
    throw 'Full Xcode is required (DEVELOPER_DIR or xcode-select must point at Xcode.app)'
}
$xcrun = '/usr/bin/xcrun'
$hostTarget = 'aarch64-apple-darwin'
$iosTarget = 'aarch64-apple-ios-sim'
$hostCli = Join-Path $repo "target/$hostTarget/debug/wang"
$iosCli = Join-Path $repo "target/$iosTarget/debug/wang"

function Invoke-Captured {
    param(
        [Parameter(Mandatory)][string]$FilePath,
        [string[]]$Arguments = @(),
        [int]$TimeoutMs = 60000
    )
    $psi = [Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $FilePath
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    foreach ($arg in $Arguments) { $psi.ArgumentList.Add($arg) }
    $process = [Diagnostics.Process]::new()
    $process.StartInfo = $psi
    if (-not $process.Start()) { throw "failed to start $FilePath" }
    $outTask = $process.StandardOutput.ReadToEndAsync()
    $errTask = $process.StandardError.ReadToEndAsync()
    $timedOut = $false
    if (-not $process.WaitForExit($TimeoutMs)) {
        $timedOut = $true
        try { $process.Kill($true) } catch {}
        [void]$process.WaitForExit(5000)
    }
    $stdout = $outTask.GetAwaiter().GetResult()
    $stderr = $errTask.GetAwaiter().GetResult()
    $code = if ($timedOut) { -1 } else { $process.ExitCode }
    $process.Dispose()
    [pscustomobject]@{ ExitCode = $code; StdOut = $stdout; StdErr = $stderr; TimedOut = $timedOut }
}

function Assert-True {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) { throw "ASSERT FAILED: $Message" }
}

function Assert-Ok {
    param($Result, [string]$Label)
    if ($Result.TimedOut) { throw "$Label timed out" }
    if ($Result.ExitCode -ne 0) {
        throw "$Label failed (exit $($Result.ExitCode))`nstdout: $($Result.StdOut)`nstderr: $($Result.StdErr)"
    }
}

function Invoke-Native {
    param([string]$FilePath, [string[]]$Arguments, [string]$Label)
    $r = Invoke-Captured -FilePath $FilePath -Arguments $Arguments -TimeoutMs 600000
    if ($r.TimedOut) { throw "$Label timed out" }
    if ($r.ExitCode -ne 0) {
        throw "$Label failed (exit $($r.ExitCode))`n$($r.StdOut)`n$($r.StdErr)"
    }
    $r
}

function Invoke-Sim {
    param([string]$Exe, [string[]]$ProgramArgs = @(), [int]$TimeoutSeconds = 30)
    $args = @('simctl', 'spawn', $Device, $Exe) + $ProgramArgs
    Invoke-Captured -FilePath $xcrun -Arguments $args -TimeoutMs ($TimeoutSeconds * 1000)
}

function Read-BundlePayload {
    param([string]$Path)
    $stream = [IO.File]::OpenRead($Path)
    try {
        $trailer = $stream.Length - 24
        if ($trailer -lt 0) { throw "bundle too small: $Path" }
        $stream.Seek($trailer, [IO.SeekOrigin]::Begin) | Out-Null
        $lenBytes = [byte[]]::new(8)
        $magicBytes = [byte[]]::new(16)
        [void]$stream.ReadExactly($lenBytes, 0, 8)
        [void]$stream.ReadExactly($magicBytes, 0, 16)
        $magic = [Text.Encoding]::ASCII.GetString($magicBytes, 0, 7)
        if ($magic -cne 'WANGBIN' -or $magicBytes[7] -ne 1 -or
            ($magicBytes[8..15] | Where-Object { $_ -ne 0 })) {
            throw "missing WANGBIN trailer magic in $Path"
        }
        $length = [BitConverter]::ToUInt64($lenBytes, 0)
        if ($length -eq 0 -or $length -gt $trailer) { throw "invalid bundle payload length $length in $Path" }
        $payload = [byte[]]::new([int]$length)
        $stream.Seek($trailer - [int64]$length, [IO.SeekOrigin]::Begin) | Out-Null
        [void]$stream.ReadExactly($payload, 0, [int]$length)
        $payload
    } finally {
        $stream.Dispose()
    }
}

function Get-Sha256Hex {
    param([byte[]]$Bytes)
    $sha = [Security.Cryptography.SHA256]::Create()
    try { ([BitConverter]::ToString($sha.ComputeHash($Bytes)) -replace '-', '').ToLowerInvariant() }
    finally { $sha.Dispose() }
}

function Get-ReportedMs {
    param([string]$Output)
    $match = [regex]::Match($Output, 'ms=(\d+)')
    if (-not $match.Success) { throw "missing benchmark ms in output: $Output" }
    [int]$match.Groups[1].Value
}

$temp = Join-Path ([IO.Path]::GetTempPath()) ("wang-ios-sim-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $temp | Out-Null
$failed = $null
try {
    if (-not $SkipBuild) {
        Write-Host 'BEGIN build host wang-cli'
        Invoke-Native 'cargo' @('build', '--locked', '-p', 'wang-cli', '--target', $hostTarget) 'host build' | Out-Null
        Write-Host 'BEGIN build iOS Simulator wang-cli'
        Invoke-Native 'cargo' @('build', '--locked', '-p', 'wang-cli', '--target', $iosTarget) 'ios-sim build' | Out-Null
    }
    Assert-True (Test-Path $hostCli) "missing host binary $hostCli"
    Assert-True (Test-Path $iosCli) "missing iOS Simulator binary $iosCli"

    Write-Host 'BEGIN platform and simulator preflight'
    $vtool = Invoke-Captured -FilePath $xcrun -Arguments @('vtool', '-show-build', $iosCli)
    Assert-Ok $vtool 'vtool -show-build'
    Assert-True ($vtool.StdOut -match 'platform IOSSIMULATOR') "expected IOSSIMULATOR binary, got:`n$($vtool.StdOut)"
    Write-Host ($vtool.StdOut -replace "(?m)^\s*$", '').Trim()
    $devices = Invoke-Captured -FilePath $xcrun -Arguments @('simctl', 'list', 'devices', 'available')
    Assert-Ok $devices 'simctl list devices available'
    Write-Host (($devices.StdOut -split "`n" | Where-Object { $_ -match 'Booted|iOS ' }) -join "`n")
    if ($Device -eq 'booted') {
        Assert-True ($devices.StdOut -match '\(Booted\)') 'no booted simulator found'
    }

    Write-Host 'BEGIN write fixtures'
    $appSource = Join-Path $temp 'app.wang'
    Set-Content -Path $appSource -Encoding utf8NoBOM -Value @'
fn main() {
    let name = "wang";
    var total: int = 0;
    for i in 0..5 {
        total += i;
    }
    Io.Println("hello {name}, total = {total}");
}
'@
    $exitSource = Join-Path $temp 'exit.wang'
    Set-Content -Path $exitSource -Encoding utf8NoBOM -Value @'
fn main() -> int {
    Io.Println("exit code probe");
    return 7;
}
'@
    $libSource = Join-Path $temp 'lib.wang'
    Set-Content -Path $libSource -Encoding utf8NoBOM -Value @'
pub fn answer() -> int { return 42; }
'@
    $mixedSource = Join-Path $temp 'mixed.wang'
    Set-Content -Path $mixedSource -Encoding utf8NoBOM -Value @'
pub fn add(a: int, b: int) -> int { return a + b; }
fn main() { let _ = add(1, 2); }
'@
    $benchSource = Join-Path $temp 'bench.wang'
    Set-Content -Path $benchSource -Encoding utf8NoBOM -Value @'
fn main() -> int {
    let start = Json.AsI64(Json.Get(Sys.OsMonotonicMs(), "value"));
    var total: int = 0;
    for i in 0..200000 {
        total += i % 7;
    }
    let end = Json.AsI64(Json.Get(Sys.OsMonotonicMs(), "value"));
    Io.Println("wbc-loop total={total} ms={end - start}");
    return 0;
}
'@

    Write-Host 'BEGIN build WBC library for ios'
    $libOut = Join-Path $temp 'lib-ios.wanglib'
    $libBuild = Invoke-Native $hostCli @('build-lib', $libSource, '--target', 'ios', '-o', $libOut) 'build-lib ios'
    Assert-True ($libBuild.StdOut -match 'WANGWBC1') "missing WANGWBC1 message: $($libBuild.StdOut)"
    $libBytes = [IO.File]::ReadAllBytes($libOut)
    Assert-True (($libBytes[0..7] | ForEach-Object { [char]$_ }) -join '' -ceq 'WANGWBC1') 'library magic is not WANGWBC1'
    $sidecar = Get-Content -Raw ([IO.Path]::ChangeExtension($libOut, '.pack.json')) | ConvertFrom-Json
    Assert-True ($sidecar.archive_format -eq 1) 'sidecar archive_format != 1'
    Assert-True ($sidecar.archive -eq 'wanglib/1') 'sidecar archive != wanglib/1'
    Assert-True ($sidecar.runtime -eq 'wbc/1') 'sidecar runtime != wbc/1'
    Assert-True ($sidecar.target -eq 'wanglib-ios') 'sidecar target != wanglib-ios'
    Assert-True ($sidecar.execution.wbc_complete -eq $true) 'sidecar wbc_complete != true'
    Assert-True ($sidecar.execution.unresolved_methods -eq 0) 'sidecar unresolved_methods != 0'
    Assert-True ($sidecar.execution.apple_pure_interpreter_required -eq $true) 'apple_pure_interpreter_required != true'
    Assert-True ($sidecar.execution.hot_update_native_allowed -eq $false) 'hot_update_native_allowed != false'
    Assert-True ($sidecar.execution.native_slab_present -eq $false) 'native_slab_present != false'
    Write-Host "PASS build-lib ios: $($sidecar.package) $($libBytes.Length) bytes magic=WANGWBC1 wbc_complete=$($sidecar.execution.wbc_complete)"

    Write-Host 'BEGIN strict mobile rejection (library with main)'
    $mixedOut = Join-Path $temp 'mixed-ios.wanglib'
    $reject = Invoke-Captured -FilePath $hostCli -Arguments @('build-lib', $mixedSource, '--target', 'ios', '-o', $mixedOut)
    Assert-True ($reject.ExitCode -ne 0) 'strict mobile build unexpectedly succeeded'
    Assert-True ($reject.StdErr -match 'E_WBC_INCOMPLETE') "missing E_WBC_INCOMPLETE: $($reject.StdErr)"
    Assert-True (-not (Test-Path $mixedOut)) 'rejected build wrote an archive'
    Write-Host "PASS strict rejection exit=$($reject.ExitCode): $($reject.StdErr.Trim())"

    Write-Host 'BEGIN build WBC executable bundle for iOS Simulator'
    $simAppDir = Join-Path $temp 'simapp'
    $bundleBuild = Invoke-Native $hostCli @('build-bin', $appSource, '--backend', 'vm', '--runtime', $iosCli, '-o', $simAppDir) 'build-bin ios-sim bundle'
    $simApp = Join-Path $simAppDir 'app'
    Assert-True (Test-Path $simApp) "missing bundled executable $simApp"
    $payload = Read-BundlePayload $simApp
    $payloadMagic = [Text.Encoding]::ASCII.GetString($payload, 0, 8)
    Assert-True ($payloadMagic -ceq 'WANGWBC1') "embedded payload magic is $payloadMagic"
    $payloadHash = Get-Sha256Hex $payload
    $payloadPath = Join-Path $temp 'app.wanglib'
    [IO.File]::WriteAllBytes($payloadPath, $payload)
    Write-Host "PASS bundle $(Split-Path -Leaf $simApp): payload=$($payload.Length) bytes magic=$payloadMagic sha256=$payloadHash"
    Write-Host "  $($bundleBuild.StdOut.Trim())"

    Write-Host 'BEGIN simulator CLI smoke'
    $scriptRun = Invoke-Sim $iosCli @('script', '-e', '6 * 7')
    Assert-Ok $scriptRun 'sim script -e'
    Assert-True ($scriptRun.StdOut.Trim() -ceq '42') "script output: $($scriptRun.StdOut)"
    Write-Host "PASS simulator script exit=$($scriptRun.ExitCode) stdout=$($scriptRun.StdOut.Trim())"

    Write-Host 'BEGIN simulator WBC bundle run'
    $bundleRun = Invoke-Sim $simApp
    Assert-Ok $bundleRun 'sim WBC bundle'
    Assert-True ($bundleRun.StdOut.Trim() -ceq 'hello wang, total = 10') "bundle output: $($bundleRun.StdOut)"
    Write-Host "PASS simulator WBC bundle exit=$($bundleRun.ExitCode) stdout=$($bundleRun.StdOut.Trim())"

    Write-Host 'BEGIN simulator WBC archive run (run app.wanglib)'
    $archiveRun = Invoke-Sim $iosCli @('run', $payloadPath)
    Assert-Ok $archiveRun 'sim WBC archive'
    Assert-True ($archiveRun.StdOut.Trim() -ceq 'hello wang, total = 10') "archive output: $($archiveRun.StdOut)"
    Write-Host "PASS simulator WBC archive exit=$($archiveRun.ExitCode) stdout=$($archiveRun.StdOut.Trim())"

    Write-Host 'BEGIN simulator WBC exit-code propagation'
    $exitDir = Join-Path $temp 'exitsim'
    Invoke-Native $hostCli @('build-bin', $exitSource, '--backend', 'vm', '--runtime', $iosCli, '-o', $exitDir) 'build-bin exit probe' | Out-Null
    $exitRun = Invoke-Sim (Join-Path $exitDir 'exit')
    Assert-True (-not $exitRun.TimedOut) 'exit probe timed out'
    Assert-True ($exitRun.ExitCode -eq 7) "expected exit 7, got $($exitRun.ExitCode); stderr=$($exitRun.StdErr)"
    Assert-True ($exitRun.StdOut.Trim() -ceq 'exit code probe') "exit output: $($exitRun.StdOut)"
    Write-Host "PASS simulator exit propagation exit=$($exitRun.ExitCode) stdout=$($exitRun.StdOut.Trim())"

    Write-Host 'BEGIN simulator negative: WBC library without main'
    $noMain = Invoke-Sim $iosCli @('run', $libOut)
    Assert-True (-not $noMain.TimedOut) 'no-main probe timed out'
    Assert-True ($noMain.ExitCode -ne 0) 'archive without main unexpectedly succeeded'
    Assert-True ($noMain.StdErr -match 'no lowered `main`') "unexpected error: $($noMain.StdErr)"
    Write-Host "PASS simulator rejects main-less WBC exit=$($noMain.ExitCode): $($noMain.StdErr.Trim())"

    Write-Host "BEGIN WBC loop baseline (runs=$Runs)"
    $benchDir = Join-Path $temp 'benchsim'
    Invoke-Native $hostCli @('build-bin', $benchSource, '--backend', 'vm', '--runtime', $iosCli, '-o', $benchDir) 'build-bin bench ios-sim' | Out-Null
    $hostBenchDir = Join-Path $temp 'benchhost'
    Invoke-Native $hostCli @('build-bin', $benchSource, '--backend', 'vm', '--runtime', $hostCli, '-o', $hostBenchDir) 'build-bin bench host' | Out-Null
    $benchSimExe = Join-Path $benchDir 'bench'
    $benchHostExe = Join-Path $hostBenchDir 'bench'
    $simPayload = Read-BundlePayload $benchSimExe
    $hostPayload = Read-BundlePayload $benchHostExe
    Assert-True ((Get-Sha256Hex $simPayload) -ceq (Get-Sha256Hex $hostPayload)) 'host and iOS-sim WBC payloads differ'
    $simMs = @()
    $hostMs = @()
    for ($i = 0; $i -lt $Runs; $i++) {
        $simRun = Invoke-Sim $benchSimExe
        Assert-Ok $simRun 'sim bench'
        Assert-True ($simRun.StdOut -match 'wbc-loop total=599994') "bench output: $($simRun.StdOut)"
        $simMs += Get-ReportedMs $simRun.StdOut
        $hostRun = Invoke-Captured -FilePath $benchHostExe -Arguments @() -TimeoutMs 30000
        Assert-Ok $hostRun 'host bench'
        Assert-True ($hostRun.StdOut -match 'wbc-loop total=599994') "host bench output: $($hostRun.StdOut)"
        $hostMs += Get-ReportedMs $hostRun.StdOut
    }
    Write-Host ("PASS WBC loop ios-sim ms=[{0}] min={1} avg={2:N1}; host ms=[{3}] min={4} avg={5:N1}; payload_sha256={6}" -f `
        ($simMs -join ','), ($simMs | Measure-Object -Minimum).Minimum, ($simMs | Measure-Object -Average).Average, `
        ($hostMs -join ','), ($hostMs | Measure-Object -Minimum).Minimum, ($hostMs | Measure-Object -Average).Average, `
        (Get-Sha256Hex $simPayload))
    Write-Host ('PERF_JSON ' + (@{
        platform = 'ios-simulator'
        device = $Device
        loop_iterations = 200000
        work_sum = 599994
        ios_sim_ms = $simMs
        host_ms = $hostMs
        payload_sha256 = Get-Sha256Hex $simPayload
        payload_bytes = $simPayload.Length
    } | ConvertTo-Json -Compress))

    Write-Host 'iOS_SIMULATOR_WBC_OK'
} catch {
    $failed = $_
    Write-Host "FAIL $($_.Exception.Message)"
} finally {
    if ($KeepTemp) {
        Write-Host "kept temp dir: $temp"
    } else {
        Remove-Item -Recurse -Force $temp -ErrorAction SilentlyContinue
    }
}
if ($failed) { throw $failed }
