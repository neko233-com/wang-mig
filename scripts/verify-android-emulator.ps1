#requires -Version 7.4
# Real Android Emulator WBC regression verification for wang-cli.
# Builds wang-cli for aarch64-linux-android with the Android NDK, builds WBC
# archives/bundles, and runs them on an Android emulator via adb.
#
# Evidence scope: Android emulator userspace execution of the wang-cli WBC
# paths only. APK packaging, JNI embedding and physical-device/Play signing
# are separate gates and are not covered by this script.
param(
    [string]$Serial = '',
    [string]$Avd = 'wang-debug-android',
    [int]$Runs = 3,
    [int]$BootTimeoutSeconds = 300,
    [switch]$ForceBoot,
    [switch]$SkipBuild,
    [switch]$KeepTemp
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

if ($IsWindows) { throw 'Run this Android emulator verification from a macOS or Linux host' }
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

$sdkCandidates = @(
    $env:ANDROID_SDK_ROOT,
    $env:ANDROID_HOME,
    (Join-Path $HOME 'Library/Android/sdk'),
    (Join-Path $HOME 'Android/Sdk')
) | Where-Object { $_ -and (Test-Path (Join-Path $_ 'platform-tools/adb')) }
$sdk = $sdkCandidates | Select-Object -First 1
if (-not $sdk) {
    throw 'Android SDK not found (set ANDROID_SDK_ROOT/ANDROID_HOME or install to ~/Library/Android/sdk)'
}
$adb = Join-Path $sdk 'platform-tools/adb'
$emulator = Join-Path $sdk 'emulator/emulator'
if (-not (Test-Path $adb)) { throw "missing adb at $adb" }
if (-not (Test-Path $emulator)) { throw "missing emulator at $emulator" }

$ndkCandidates = @($env:ANDROID_NDK_HOME, $env:ANDROID_NDK_ROOT) |
    Where-Object { $_ -and (Test-Path $_) }
if (-not $ndkCandidates) {
    $ndkRoot = Join-Path $sdk 'ndk'
    if (Test-Path $ndkRoot) {
        $ndkCandidates = Get-ChildItem $ndkRoot -Directory |
            Sort-Object { try { [version]$_.Name } catch { [version]'0.0' } } -Descending |
            ForEach-Object { $_.FullName }
    }
}
$ndk = $ndkCandidates | Select-Object -First 1
if (-not $ndk) { throw 'Android NDK not found (set ANDROID_NDK_HOME or install under <sdk>/ndk)' }
$prebuilt = Get-ChildItem (Join-Path $ndk 'toolchains/llvm/prebuilt') -Directory | Select-Object -First 1
if (-not $prebuilt) { throw "NDK has no llvm prebuilt toolchain under $ndk" }
$ndkBin = Join-Path $prebuilt.FullName 'bin'
$ndkClang = Join-Path $ndkBin 'aarch64-linux-android21-clang'
$ndkAr = Join-Path $ndkBin 'llvm-ar'
$ndkReadelf = Join-Path $ndkBin 'llvm-readelf'
foreach ($tool in @($ndkClang, $ndkAr, $ndkReadelf)) {
    if (-not (Test-Path $tool)) { throw "missing NDK tool $tool" }
}

$hostLine = & rustc -vV | Where-Object { $_ -match '^host: ' } | Select-Object -First 1
if (-not $hostLine) { throw 'failed to determine Rust host triple via rustc -vV' }
$hostTarget = ($hostLine -replace '^host:\s*', '').Trim()
$androidTarget = 'aarch64-linux-android'
$hostCli = Join-Path $repo "target/$hostTarget/debug/wang"
$androidCli = Join-Path $repo "target/$androidTarget/debug/wang"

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
    $r = Invoke-Captured -FilePath $FilePath -Arguments $Arguments -TimeoutMs 900000
    if ($r.TimedOut) { throw "$Label timed out" }
    if ($r.ExitCode -ne 0) {
        throw "$Label failed (exit $($r.ExitCode))`n$($r.StdOut)`n$($r.StdErr)"
    }
    $r
}

function Normalize-Text {
    param([string]$Text)
    ($Text -replace "`r", '').Trim()
}

function Invoke-Adb {
    param([string[]]$Arguments = @(), [int]$TimeoutSeconds = 60)
    Invoke-Captured -FilePath $adb -Arguments (@('-s', $script:serial) + $Arguments) -TimeoutMs ($TimeoutSeconds * 1000)
}

function Get-FreeTcpPort {
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    try { ([Net.IPEndPoint]$listener.LocalEndpoint).Port } finally { $listener.Stop() }
}

function Invoke-DeviceShell {
    param([string]$Command, [int]$TimeoutSeconds = 60)
    Invoke-Adb -Arguments @('shell', $Command) -TimeoutSeconds $TimeoutSeconds
}

function Get-AdbDevices {
    $r = Invoke-Captured -FilePath $adb -Arguments @('devices') -TimeoutMs 15000
    Assert-Ok $r 'adb devices'
    @($r.StdOut -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '^(\S+)\s+(device|offline|unauthorized|recovery|sideload|bootloader)$' } |
        ForEach-Object {
            $parts = $_ -split '\s+'
            [pscustomobject]@{ Serial = $parts[0]; State = $parts[1] }
        })
}

function Get-DeviceProp {
    param([string]$Name)
    $r = Invoke-Adb -Arguments @('shell', 'getprop', $Name) -TimeoutSeconds 15
    Assert-Ok $r "getprop $Name"
    Normalize-Text $r.StdOut
}

function Push-DeviceFile {
    param([string]$LocalPath, [string]$Name, [switch]$Data)
    $remote = "$deviceDir/$Name"
    $push = Invoke-Adb -Arguments @('push', $LocalPath, $remote) -TimeoutSeconds 180
    Assert-Ok $push "adb push $Name"
    $mode = if ($Data) { '644' } else { '755' }
    $chmod = Invoke-DeviceShell "chmod $mode '$remote'" 15
    Assert-Ok $chmod "adb chmod $Name"
    $remote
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

Assert-True ($Runs -ge 1) 'Runs must be >= 1'

$temp = Join-Path ([IO.Path]::GetTempPath()) ("wang-android-emu-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $temp | Out-Null
$failed = $null
$serial = $null
$deviceDir = $null
$avdName = $null
$startedEmulator = $false
$emulatorProcess = $null
$emulatorStartTime = $null
$adbServerPort = $null
$previousAdbServerPort = $env:ANDROID_ADB_SERVER_PORT
try {
    if (-not $SkipBuild) {
        $env:ANDROID_NDK_HOME = $ndk
        $env:CC_aarch64_linux_android = $ndkClang
        $env:AR_aarch64_linux_android = $ndkAr
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = $ndkClang
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_AR = $ndkAr
        Write-Host "BEGIN build host wang-cli ($hostTarget)"
        Invoke-Native 'cargo' @('build', '--locked', '-j', '2', '-p', 'wang-cli', '--target', $hostTarget) 'host build' | Out-Null
        Write-Host "BEGIN build Android wang-cli ($androidTarget)"
        Invoke-Native 'cargo' @('build', '--locked', '-j', '2', '-p', 'wang-cli', '--target', $androidTarget) 'android build' | Out-Null
    }
    Assert-True (Test-Path $hostCli) "missing host binary $hostCli"
    Assert-True (Test-Path $androidCli) "missing Android binary $androidCli"

    Write-Host 'BEGIN Android ELF preflight'
    $elf = Invoke-Captured -FilePath $ndkReadelf -Arguments @('-h', $androidCli) -TimeoutMs 30000
    Assert-Ok $elf 'llvm-readelf -h'
    Assert-True ($elf.StdOut -match 'Class:\s+ELF64') 'Android binary is not ELF64'
    Assert-True ($elf.StdOut -match 'Machine:\s+AArch64') 'Android binary is not AArch64'
    Assert-True ($elf.StdOut -match 'Type:\s+DYN') 'Android binary is not PIE/DYN'
    Write-Host "PASS ELF: $(($elf.StdOut -split "`n" | Where-Object { $_ -match 'Class:|Type:|Machine:' } | ForEach-Object { $_.Trim() }) -join '; ')"
    Write-Host "  NDK=$ndk"
    Write-Host "  clang=$ndkClang"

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

    Write-Host 'BEGIN build WBC library for android'
    $libOut = Join-Path $temp 'lib-android.wanglib'
    $libBuild = Invoke-Native $hostCli @('build-lib', $libSource, '--target', 'android', '-o', $libOut) 'build-lib android'
    Assert-True ($libBuild.StdOut -match 'WANGWBC1') "missing WANGWBC1 message: $($libBuild.StdOut)"
    $libBytes = [IO.File]::ReadAllBytes($libOut)
    Assert-True (($libBytes[0..7] | ForEach-Object { [char]$_ }) -join '' -ceq 'WANGWBC1') 'library magic is not WANGWBC1'
    $sidecar = Get-Content -Raw ([IO.Path]::ChangeExtension($libOut, '.pack.json')) | ConvertFrom-Json
    Assert-True ($sidecar.archive_format -eq 1) 'sidecar archive_format != 1'
    Assert-True ($sidecar.archive -eq 'wanglib/1') 'sidecar archive != wanglib/1'
    Assert-True ($sidecar.runtime -eq 'wbc/1') 'sidecar runtime != wbc/1'
    Assert-True ($sidecar.target -eq 'wanglib-android') 'sidecar target != wanglib-android'
    Assert-True ($sidecar.execution.wbc_complete -eq $true) 'sidecar wbc_complete != true'
    Assert-True ($sidecar.execution.unresolved_methods -eq 0) 'sidecar unresolved_methods != 0'
    Assert-True ($sidecar.execution.apple_pure_interpreter_required -eq $false) 'sidecar apple_pure_interpreter_required != false'
    Assert-True ($sidecar.execution.hot_update_native_allowed -eq $false) 'sidecar hot_update_native_allowed != false'
    Assert-True ($sidecar.execution.native_slab_present -eq $false) 'sidecar native_slab_present != false'
    Assert-True ($sidecar.execution.wbc_methods -ge 1) 'sidecar wbc_methods < 1'
    Write-Host "PASS build-lib android: $($sidecar.package) $($libBytes.Length) bytes magic=WANGWBC1 wbc_complete=$($sidecar.execution.wbc_complete)"

    Write-Host 'BEGIN strict mobile rejection (library with main)'
    $mixedOut = Join-Path $temp 'mixed-android.wanglib'
    $reject = Invoke-Captured -FilePath $hostCli -Arguments @('build-lib', $mixedSource, '--target', 'android', '-o', $mixedOut)
    Assert-True ($reject.ExitCode -ne 0) 'strict mobile build unexpectedly succeeded'
    Assert-True ((Normalize-Text $reject.StdErr) -match 'E_WBC_INCOMPLETE') "missing E_WBC_INCOMPLETE: $($reject.StdErr)"
    Assert-True (-not (Test-Path $mixedOut)) 'rejected build wrote an archive'
    Write-Host "PASS strict rejection exit=$($reject.ExitCode): $(Normalize-Text $reject.StdErr)"

    Write-Host 'BEGIN build WBC executable bundle for Android'
    $appDir = Join-Path $temp 'androidapp'
    $bundleBuild = Invoke-Native $hostCli @('build-bin', $appSource, '--backend', 'vm', '--runtime', $androidCli, '-o', $appDir) 'build-bin android bundle'
    $appExe = Join-Path $appDir 'app'
    Assert-True (Test-Path $appExe) "missing bundled executable $appExe"
    $payload = Read-BundlePayload $appExe
    $payloadMagic = [Text.Encoding]::ASCII.GetString($payload, 0, 8)
    Assert-True ($payloadMagic -ceq 'WANGWBC1') "embedded payload magic is $payloadMagic"
    $payloadHash = Get-Sha256Hex $payload
    $payloadPath = Join-Path $temp 'app.wanglib'
    [IO.File]::WriteAllBytes($payloadPath, $payload)
    Write-Host "PASS bundle $(Split-Path -Leaf $appExe): payload=$($payload.Length) bytes magic=$payloadMagic sha256=$payloadHash"
    Write-Host "  $(Normalize-Text $bundleBuild.StdOut)"

    Write-Host 'BEGIN emulator selection'
    $devices = Get-AdbDevices
    if ($Serial) {
        $picked = $devices | Where-Object { $_.Serial -eq $Serial } | Select-Object -First 1
        Assert-True ($null -ne $picked -and $picked.State -eq 'device') "device $Serial is not attached in 'device' state"
        Assert-True ($Serial -like 'emulator-*') "Serial $Serial is not an emulator; this script reports emulator evidence only"
        $serial = $Serial
    } elseif (-not $ForceBoot) {
        foreach ($candidate in ($devices | Where-Object { $_.Serial -like 'emulator-*' -and $_.State -eq 'device' })) {
            $boot = Invoke-Captured -FilePath $adb -Arguments @('-s', $candidate.Serial, 'shell', 'getprop', 'sys.boot_completed') -TimeoutMs 10000
            if (-not $boot.TimedOut -and $boot.ExitCode -eq 0 -and (Normalize-Text $boot.StdOut) -eq '1') {
                $serial = $candidate.Serial
                break
            }
        }
    }
    if ($serial) {
        Write-Host "PASS using already-running emulator $serial (pre-existing; script will not stop it)"
        $avdName = Get-DeviceProp 'ro.boot.qemu.avd_name'
    } else {
        $listedAvds = @((Invoke-Captured -FilePath $emulator -Arguments @('-list-avds') -TimeoutMs 30000).StdOut -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
        Assert-True ($listedAvds -contains $Avd) "AVD '$Avd' not found; available: $($listedAvds -join ', ')"
        $port = $null
        foreach ($candidatePort in (5554..5584 | Where-Object { $_ % 2 -eq 0 })) {
            if (-not ($devices | Where-Object { $_.Serial -eq "emulator-$candidatePort" })) {
                $port = $candidatePort
                break
            }
        }
        Assert-True ($null -ne $port) 'no free emulator console port in 5554..5584'
        $serial = "emulator-$port"
        $avdName = $Avd
        Write-Host "BEGIN boot headless emulator $serial (avd=$avdName, timeout=${BootTimeoutSeconds}s)"
        $adbServerPort = Get-FreeTcpPort
        $adbConnectAddr = "127.0.0.1:$($port + 1)"
        $psi = [Diagnostics.ProcessStartInfo]::new()
        $psi.FileName = $emulator
        $psi.UseShellExecute = $false
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        foreach ($arg in @('-avd', $avdName, '-port', "$port", '-no-window', '-no-audio', '-no-boot-anim',
                '-no-snapshot-save', '-no-snapshot-load', '-no-metrics', '-skip-adb-auth')) {
            $psi.ArgumentList.Add($arg)
        }
        $emulatorProcess = [Diagnostics.Process]::new()
        $emulatorProcess.StartInfo = $psi
        if (-not $emulatorProcess.Start()) { throw "failed to start emulator for avd $avdName" }
        $emulatorStartTime = $emulatorProcess.StartTime
        $emuOut = $emulatorProcess.StandardOutput.ReadToEndAsync()
        $emuErr = $emulatorProcess.StandardError.ReadToEndAsync()
        $startedEmulator = $true
        # A dedicated adb server avoids stale `unauthorized` state cached by a
        # shared server for a freshly booted emulator, and leaves any
        # pre-existing server/emulator untouched.
        $env:ANDROID_ADB_SERVER_PORT = "$adbServerPort"
        $startServer = Invoke-Captured -FilePath $adb -Arguments @('start-server') -TimeoutMs 15000
        Assert-True (-not $startServer.TimedOut) "dedicated adb server on port $adbServerPort timed out starting"
        Write-Host "TRACK started emulator pid=$($emulatorProcess.Id) start=$($emulatorStartTime.ToString('o')) serial=$serial adb_server_port=$adbServerPort"
        $deadline = (Get-Date).AddSeconds($BootTimeoutSeconds)
        $booted = $false
        while ((Get-Date) -lt $deadline) {
            if ($emulatorProcess.HasExited) {
                [void]$emulatorProcess.WaitForExit(5000)
                $errText = Normalize-Text $emuErr.GetAwaiter().GetResult()
                throw "emulator exited early with code $($emulatorProcess.ExitCode): $errText"
            }
            $conn = Invoke-Captured -FilePath $adb -Arguments @('connect', $adbConnectAddr) -TimeoutMs 10000
            if ($env:WANG_ANDROID_DEBUG) {
                Write-Host "DEBUG connect addr=$adbConnectAddr timedOut=$($conn.TimedOut) exit=$($conn.ExitCode) stdout=[$(Normalize-Text $conn.StdOut)] stderr=[$(Normalize-Text $conn.StdErr)]"
            }
            if (-not $conn.TimedOut -and ((Normalize-Text $conn.StdOut) -match '(?i)connected to')) {
                $check = Invoke-Captured -FilePath $adb -Arguments @('-s', $adbConnectAddr, 'shell', 'getprop', 'sys.boot_completed') -TimeoutMs 10000
                if ($env:WANG_ANDROID_DEBUG) {
                    Write-Host "DEBUG getprop target=$adbConnectAddr timedOut=$($check.TimedOut) exit=$($check.ExitCode) stdout=[$(Normalize-Text $check.StdOut)] stderr=[$(Normalize-Text $check.StdErr)]"
                }
                if (-not $check.TimedOut -and $check.ExitCode -eq 0 -and (Normalize-Text $check.StdOut) -eq '1') {
                    $bootedTarget = $null
                    if (Get-AdbDevices | Where-Object { $_.Serial -eq $serial -and $_.State -eq 'device' }) {
                        $bootedTarget = $serial
                    } elseif (Get-AdbDevices | Where-Object { $_.Serial -eq $adbConnectAddr -and $_.State -eq 'device' }) {
                        $bootedTarget = $adbConnectAddr
                    }
                    if ($bootedTarget) {
                        $serial = $bootedTarget
                        $booted = $true
                        break
                    }
                }
            }
            Start-Sleep -Seconds 2
        }
        if (-not $booted) { throw "emulator $serial did not boot within $BootTimeoutSeconds s" }
        Write-Host "PASS headless emulator booted pid=$($emulatorProcess.Id) serial=$serial adb_server_port=$adbServerPort"
    }

    Write-Host 'BEGIN device preflight'
    $abi = Get-DeviceProp 'ro.product.cpu.abi'
    $release = Get-DeviceProp 'ro.build.version.release'
    $sdkLevel = Get-DeviceProp 'ro.build.version.sdk'
    $model = Get-DeviceProp 'ro.product.model'
    $fingerprint = Get-DeviceProp 'ro.build.fingerprint'
    $uname = Invoke-DeviceShell 'uname -m' 15
    Assert-Ok $uname 'device uname -m'
    $unameArch = Normalize-Text $uname.StdOut
    Assert-True ($abi -eq 'arm64-v8a') "expected arm64-v8a device, got $abi"
    Assert-True ($unameArch -eq 'aarch64') "expected aarch64 kernel, got $unameArch"
    Write-Host "PASS device serial=$serial avd=$avdName model=$model abi=$abi release=$release sdk=$sdkLevel arch=$unameArch"
    Write-Host "  fingerprint=$fingerprint"

    Write-Host 'BEGIN stage device temp directory and push artifacts'
    $deviceDir = '/data/local/tmp/wang-wbc-' + [Guid]::NewGuid().ToString('N').Substring(0, 12)
    $mkdir = Invoke-DeviceShell "mkdir -p '$deviceDir'" 15
    Assert-Ok $mkdir 'device mkdir'
    $deviceWang = Push-DeviceFile -LocalPath $androidCli -Name 'wang'
    $deviceApp = Push-DeviceFile -LocalPath $appExe -Name 'app'
    $deviceLib = Push-DeviceFile -LocalPath $libOut -Name 'lib.wanglib' -Data
    $deviceAppLib = Push-DeviceFile -LocalPath $payloadPath -Name 'app.wanglib' -Data
    Write-Host "PASS pushed wang, app bundle, app.wanglib, lib.wanglib to $deviceDir"

    Write-Host 'BEGIN emulator CLI smoke'
    $scriptRun = Invoke-DeviceShell "$deviceWang script -e '6 * 7'" 60
    Assert-Ok $scriptRun 'emulator script -e'
    Assert-True ((Normalize-Text $scriptRun.StdOut) -ceq '42') "script output: $($scriptRun.StdOut)"
    Write-Host "PASS emulator script exit=$($scriptRun.ExitCode) stdout=$(Normalize-Text $scriptRun.StdOut)"

    Write-Host 'BEGIN emulator WBC bundle run'
    $bundleRun = Invoke-DeviceShell "$deviceApp" 60
    Assert-Ok $bundleRun 'emulator WBC bundle'
    Assert-True ((Normalize-Text $bundleRun.StdOut) -ceq 'hello wang, total = 10') "bundle output: $($bundleRun.StdOut)"
    Write-Host "PASS emulator WBC bundle exit=$($bundleRun.ExitCode) stdout=$(Normalize-Text $bundleRun.StdOut)"

    Write-Host 'BEGIN emulator WBC archive run (wang run app.wanglib)'
    $archiveRun = Invoke-DeviceShell "$deviceWang run $deviceAppLib" 60
    Assert-Ok $archiveRun 'emulator WBC archive'
    Assert-True ((Normalize-Text $archiveRun.StdOut) -ceq 'hello wang, total = 10') "archive output: $($archiveRun.StdOut)"
    Write-Host "PASS emulator WBC archive exit=$($archiveRun.ExitCode) stdout=$(Normalize-Text $archiveRun.StdOut)"

    Write-Host 'BEGIN emulator WBC exit-code propagation'
    $exitDir = Join-Path $temp 'androidexit'
    Invoke-Native $hostCli @('build-bin', $exitSource, '--backend', 'vm', '--runtime', $androidCli, '-o', $exitDir) 'build-bin exit probe' | Out-Null
    $exitExe = Join-Path $exitDir 'exit'
    $deviceExit = Push-DeviceFile -LocalPath $exitExe -Name 'exit'
    $exitRun = Invoke-DeviceShell $deviceExit 60
    Assert-True (-not $exitRun.TimedOut) 'exit probe timed out'
    Assert-True ($exitRun.ExitCode -eq 7) "expected exit 7, got $($exitRun.ExitCode); stderr=$($exitRun.StdErr)"
    Assert-True ((Normalize-Text $exitRun.StdOut) -ceq 'exit code probe') "exit output: $($exitRun.StdOut)"
    Write-Host "PASS emulator exit propagation exit=$($exitRun.ExitCode) stdout=$(Normalize-Text $exitRun.StdOut)"

    Write-Host 'BEGIN emulator negative: WBC archive without main'
    $noMain = Invoke-DeviceShell "$deviceWang run $deviceLib" 60
    Assert-True (-not $noMain.TimedOut) 'no-main probe timed out'
    Assert-True ($noMain.ExitCode -ne 0) 'archive without main unexpectedly succeeded'
    Assert-True ((Normalize-Text $noMain.StdErr) -match 'no lowered `main`') "unexpected error: $($noMain.StdErr)"
    Write-Host "PASS emulator rejects main-less WBC exit=$($noMain.ExitCode): $(Normalize-Text $noMain.StdErr)"

    Write-Host "BEGIN WBC loop baseline on emulator (runs=$Runs)"
    $benchDir = Join-Path $temp 'androidbench'
    Invoke-Native $hostCli @('build-bin', $benchSource, '--backend', 'vm', '--runtime', $androidCli, '-o', $benchDir) 'build-bin bench android' | Out-Null
    $hostBenchDir = Join-Path $temp 'benchhost'
    Invoke-Native $hostCli @('build-bin', $benchSource, '--backend', 'vm', '--runtime', $hostCli, '-o', $hostBenchDir) 'build-bin bench host' | Out-Null
    $benchAndroidExe = Join-Path $benchDir 'bench'
    $benchHostExe = Join-Path $hostBenchDir 'bench'
    $deviceBench = Push-DeviceFile -LocalPath $benchAndroidExe -Name 'bench'
    $androidPayload = Read-BundlePayload $benchAndroidExe
    $hostPayload = Read-BundlePayload $benchHostExe
    Assert-True ((Get-Sha256Hex $androidPayload) -ceq (Get-Sha256Hex $hostPayload)) 'host and Android WBC payloads differ'
    $androidMs = @()
    $hostMs = @()
    for ($i = 0; $i -lt $Runs; $i++) {
        $benchRun = Invoke-DeviceShell $deviceBench 60
        Assert-Ok $benchRun 'emulator bench'
        Assert-True ((Normalize-Text $benchRun.StdOut) -match 'wbc-loop total=599994') "bench output: $($benchRun.StdOut)"
        $androidMs += Get-ReportedMs $benchRun.StdOut
        $hostRun = Invoke-Captured -FilePath $benchHostExe -Arguments @() -TimeoutMs 30000
        Assert-Ok $hostRun 'host bench'
        Assert-True ($hostRun.StdOut -match 'wbc-loop total=599994') "host bench output: $($hostRun.StdOut)"
        $hostMs += Get-ReportedMs $hostRun.StdOut
    }
    Write-Host ("PASS WBC loop android-emulator ms=[{0}] min={1} avg={2:N1}; host ms=[{3}] min={4} avg={5:N1}; payload_sha256={6}" -f `
        ($androidMs -join ','), ($androidMs | Measure-Object -Minimum).Minimum, ($androidMs | Measure-Object -Average).Average, `
        ($hostMs -join ','), ($hostMs | Measure-Object -Minimum).Minimum, ($hostMs | Measure-Object -Average).Average, `
        (Get-Sha256Hex $androidPayload))
    Write-Host ('PERF_JSON ' + (@{
        platform = 'android-emulator'
        serial = $serial
        avd = $avdName
        model = $model
        abi = $abi
        release = $release
        sdk = $sdkLevel
        emulator_owned_by_script = $startedEmulator
        loop_iterations = 200000
        work_sum = 599994
        emulator_ms = $androidMs
        host_ms = $hostMs
        payload_sha256 = Get-Sha256Hex $androidPayload
        payload_bytes = $androidPayload.Length
    } | ConvertTo-Json -Compress))

    Write-Host 'ANDROID_EMULATOR_WBC_OK'
} catch {
    $failed = $_
    Write-Host "FAIL $($_.Exception.Message)"
} finally {
    if ($deviceDir) {
        try {
            $clean = Invoke-Captured -FilePath $adb -Arguments @('-s', $script:serial, 'shell', "rm -rf '$deviceDir'") -TimeoutMs 15000
            if (-not $clean.TimedOut -and $clean.ExitCode -eq 0) {
                Write-Host "cleaned device temp $deviceDir"
            } else {
                Write-Host "warning: failed to clean device temp $deviceDir"
            }
        } catch {
            Write-Host "warning: failed to clean device temp $deviceDir : $($_.Exception.Message)"
        }
    }
    if ($startedEmulator -and $emulatorProcess) {
        try {
            Write-Host "stopping script-launched emulator pid=$($emulatorProcess.Id) start=$($emulatorStartTime.ToString('o')) serial=$serial"
            if (-not $emulatorProcess.HasExited) {
                $emulatorProcess.Kill($true)
            }
            [void]$emulatorProcess.WaitForExit(15000)
            $deadline = (Get-Date).AddSeconds(15)
            while ((Get-Date) -lt $deadline) {
                $remaining = @(Get-AdbDevices | Where-Object { $_.Serial -eq $serial })
                if ($remaining.Count -eq 0) { break }
                Start-Sleep -Seconds 1
            }
        } catch {
            Write-Host "warning: failed to stop script-launched emulator: $($_.Exception.Message)"
        } finally {
            try { $emulatorProcess.Dispose() } catch {}
        }
    }
    if ($adbServerPort) {
        try {
            [void](Invoke-Captured -FilePath $adb -Arguments @('kill-server') -TimeoutMs 10000)
        } catch {
            Write-Host "warning: failed to stop dedicated adb server on port $adbServerPort : $($_.Exception.Message)"
        }
        if ($null -eq $previousAdbServerPort) {
            Remove-Item Env:ANDROID_ADB_SERVER_PORT -ErrorAction SilentlyContinue
        } else {
            $env:ANDROID_ADB_SERVER_PORT = $previousAdbServerPort
        }
    }
    if ($KeepTemp) {
        Write-Host "kept temp dir: $temp"
    } else {
        Remove-Item -Recurse -Force $temp -ErrorAction SilentlyContinue
    }
}
if ($failed) { throw $failed }
