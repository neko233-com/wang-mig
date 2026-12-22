#requires -Version 7.4
# Real Android Emulator APK + JNI Activity verification for wang-host.
#
# Builds libwang_host.so (aarch64-linux-android), compiles the JNI wrapper
# (mobile/android/wang_host_jni.c) plus a small stdout/stderr capture helper,
# builds a WBC executable archive with `wang build-bin --backend vm`, packs a
# minimal debug-signed APK with aapt2/d8/zipalign/apksigner (no Gradle), then
# installs it with `adb install -r`, launches MainActivity via `am start`, and
# verifies exact output/exit codes from logcat. The same APK is used to prove
# rejection of legacy WANGLIB\x01 archives and main-less WBC libraries.
#
# Evidence scope: Android Emulator APK packaging + JNI Activity integration
# with a debug keystore. Physical-device and Play/device signing are separate
# gates and are not covered by this script.
param(
    [string]$Serial = '',
    [string]$Avd = 'wang-debug-android',
    [int]$BootTimeoutSeconds = 300,
    [switch]$ForceBoot,
    [switch]$SkipBuild,
    [switch]$KeepTemp
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

if ($IsWindows) { throw 'Run this Android emulator APK verification from a macOS or Linux host' }
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

$package = 'com.neko233.wang.jniproof'
$activity = "$package/$package.MainActivity"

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

$buildTools = Get-ChildItem (Join-Path $sdk 'build-tools') -Directory -ErrorAction SilentlyContinue |
    Sort-Object { try { [version]$_.Name } catch { [version]'0.0' } } -Descending |
    Select-Object -First 1
if (-not $buildTools) { throw "Android build-tools not found under $sdk/build-tools" }
$aapt2 = Join-Path $buildTools.FullName 'aapt2'
$d8 = Join-Path $buildTools.FullName 'd8'
$dexdump = Join-Path $buildTools.FullName 'dexdump'
$zipalign = Join-Path $buildTools.FullName 'zipalign'
$apksigner = Join-Path $buildTools.FullName 'apksigner'
foreach ($tool in @($aapt2, $d8, $zipalign, $apksigner)) {
    if (-not (Test-Path $tool)) { throw "missing build-tools tool $tool" }
}
$androidJar = Join-Path $sdk 'platforms/android-35/android.jar'
if (-not (Test-Path $androidJar)) {
    $platform = Get-ChildItem (Join-Path $sdk 'platforms') -Directory -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending | Select-Object -First 1
    if ($platform) { $androidJar = Join-Path $platform.FullName 'android.jar' }
}
if (-not (Test-Path $androidJar)) { throw "missing Android platform android.jar under $sdk/platforms" }

$jdkCandidates = @()
if ($env:JAVA_HOME) { $jdkCandidates += $env:JAVA_HOME }
if ($IsMacOS -and (Test-Path '/usr/libexec/java_home')) {
    try {
        $javaHome = & /usr/libexec/java_home 2>$null
        if ($LASTEXITCODE -eq 0 -and $javaHome) { $jdkCandidates += $javaHome.Trim() }
    } catch {}
}
foreach ($brew in @('/opt/homebrew/Cellar/openjdk', '/usr/local/Cellar/openjdk')) {
    if (Test-Path $brew) {
        $jdkCandidates += Get-ChildItem $brew -Directory |
            Sort-Object { try { [version]$_.Name } catch { [version]'0.0' } } -Descending |
            ForEach-Object { Join-Path $_.FullName 'libexec/openjdk.jdk/Contents/Home' }
    }
}
$jdkCandidates += @(
    '/opt/homebrew/opt/openjdk/libexec/openjdk.jdk/Contents/Home',
    '/usr/local/opt/openjdk/libexec/openjdk.jdk/Contents/Home'
)
$jdkVersions = foreach ($candidate in ($jdkCandidates | Where-Object { $_ } | Select-Object -Unique)) {
    if (-not (Test-Path (Join-Path $candidate 'bin/javac')) -or
        -not (Test-Path (Join-Path $candidate 'bin/keytool')) -or
        -not (Test-Path (Join-Path $candidate 'include/jni.h'))) { continue }
    $version = 0
    try {
        $line = & (Join-Path $candidate 'bin/javac') -version 2>&1 | Select-Object -First 1
        $m = [regex]::Match("$line", 'javac\s+(\d+)')
        if ($m.Success) { $version = [int]$m.Groups[1].Value }
    } catch {}
    [pscustomobject]@{ Path = $candidate; Version = $version }
}
$jdkEntry = $jdkVersions | Sort-Object Version -Descending | Select-Object -First 1
if (-not $jdkEntry) { throw 'JDK with bin/javac, bin/keytool and include/jni.h not found (set JAVA_HOME)' }
$jdk = $jdkEntry.Path
$javacReleaseArgs = if ($jdkEntry.Version -ge 9) { @('--release', '8') } else { @('-source', '8', '-target', '8') }
$javac = Join-Path $jdk 'bin/javac'
$keytool = Join-Path $jdk 'bin/keytool'
$jniDir = Join-Path $jdk 'include'
$jniPlatformDir = if ($IsMacOS) { Join-Path $jniDir 'darwin' } else { Join-Path $jniDir 'linux' }
if (-not (Test-Path (Join-Path $jniPlatformDir 'jni_md.h'))) {
    throw "missing jni_md.h under $jniPlatformDir"
}
$env:JAVA_HOME = $jdk
$env:PATH = (Join-Path $jdk 'bin') + [IO.Path]::PathSeparator + $env:PATH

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
$androidHostLib = Join-Path $repo "target/$androidTarget/debug/libwang_host.so"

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
    param([string]$FilePath, [string[]]$Arguments, [string]$Label, [int]$TimeoutMs = 900000)
    $r = Invoke-Captured -FilePath $FilePath -Arguments $Arguments -TimeoutMs $TimeoutMs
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

function Get-Sha256File {
    param([string]$Path)
    Get-Sha256Hex ([IO.File]::ReadAllBytes($Path))
}

function Add-ZipFile {
    param(
        [Parameter(Mandatory)]$Archive,
        [Parameter(Mandatory)][string]$SourcePath,
        [Parameter(Mandatory)][string]$EntryName,
        [Parameter(Mandatory)][string]$Compression
    )
    [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
        $Archive, $SourcePath, $EntryName, $Compression)
}

function Invoke-ApkActivity {
    param(
        [string]$RunId,
        [string]$ArchiveAsset,
        [int]$TimeoutSeconds = 60
    )
    $stop = Invoke-DeviceShell "am force-stop $package" 30
    Assert-Ok $stop 'am force-stop'
    $start = Invoke-Adb -Arguments @(
        'shell', 'am', 'start', '-W', '-n', $activity,
        '--es', 'run_id', $RunId,
        '--es', 'archive', $ArchiveAsset
    ) -TimeoutSeconds 90
    Assert-Ok $start "am start $ArchiveAsset"
    $startText = Normalize-Text ($start.StdOut + "`n" + $start.StdErr)
    Assert-True ($startText -match '(?m)^Status:\s+ok$') "am start did not report Status: ok: $startText"

    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    $marker = $null
    $lines = @()
    while ((Get-Date) -lt $deadline) {
        $log = Invoke-Adb -Arguments @('logcat', '-d', '-s', 'WangJniProof:*') -TimeoutSeconds 20
        if (-not $log.TimedOut -and $log.ExitCode -eq 0) {
            $text = ($log.StdOut -replace "`r", '')
            $lines = @($text -split "`n" | Where-Object { $_ -match "run=$([regex]::Escape($RunId))(\s|$)" })
            $doneLine = $lines | Where-Object { $_ -match "PROOF_DONE run=$([regex]::Escape($RunId)) abi=(-?\d+) rc=(-?\d+)" } | Select-Object -Last 1
            if ($doneLine) {
                $m = [regex]::Match($doneLine, "PROOF_DONE run=$([regex]::Escape($RunId)) abi=(-?\d+) rc=(-?\d+)")
                $marker = [pscustomobject]@{ Abi = [int]$m.Groups[1].Value; Rc = [int]$m.Groups[2].Value; Line = $doneLine.Trim() }
                break
            }
        }
        Start-Sleep -Milliseconds 500
    }
    if (-not $marker) {
        throw "activity run $RunId ($ArchiveAsset) did not log PROOF_DONE within ${TimeoutSeconds}s; log lines:`n$($lines -join "`n")"
    }

    $runLine = $lines | Where-Object { $_ -match "PROOF_RUN run=$([regex]::Escape($RunId)) " } | Select-Object -Last 1
    $metaLine = $lines | Where-Object { $_ -match "PROOF_META run=$([regex]::Escape($RunId)) " } | Select-Object -Last 1
    $outLines = @()
    foreach ($line in $lines) {
        $m = [regex]::Match($line, "PROOF_OUT run=$([regex]::Escape($RunId)) line=(.*)$")
        if ($m.Success) { $outLines += $m.Groups[1].Value.TrimEnd() }
    }
    $errLines = @()
    foreach ($line in $lines) {
        $m = [regex]::Match($line, "PROOF_ERR run=$([regex]::Escape($RunId)) line=(.*)$")
        if ($m.Success) { $errLines += $m.Groups[1].Value.TrimEnd() }
    }
    $exceptionLine = $lines | Where-Object { $_ -match "PROOF_EXCEPTION run=$([regex]::Escape($RunId))" } | Select-Object -Last 1
    Assert-True ($null -eq $exceptionLine) "activity threw exception: $exceptionLine"

    $runText = if ($runLine) { ($runLine -replace '^.*PROOF_RUN ', 'PROOF_RUN ') } else { '' }
    $bytesMatch = [regex]::Match($runText, 'bytes=(\d+)')
    $shaMatch = [regex]::Match($runText, 'sha256=([0-9a-f]{64})')
    $capMatch = if ($metaLine) { [regex]::Match($metaLine, 'cap=(-?\d+)') } else { $null }
    [pscustomobject]@{
        RunId = $RunId
        ArchiveAsset = $ArchiveAsset
        Abi = $marker.Abi
        Rc = $marker.Rc
        Cap = if ($capMatch -and $capMatch.Success) { [int]$capMatch.Groups[1].Value } else { $null }
        Bytes = if ($bytesMatch.Success) { [int]$bytesMatch.Groups[1].Value } else { $null }
        Sha256 = if ($shaMatch.Success) { $shaMatch.Groups[1].Value } else { $null }
        StdOut = ($outLines -join "`n")
        StdErr = ($errLines -join "`n")
        StartOutput = $startText
        LogLines = $lines
    }
}

$temp = Join-Path ([IO.Path]::GetTempPath()) ("wang-android-apk-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $temp | Out-Null
$failed = $null
$serial = $null
$avdName = $null
$startedEmulator = $false
$emulatorProcess = $null
$emulatorStartTime = $null
$adbServerPort = $null
$packageInstalled = $false
$previousAdbServerPort = $env:ANDROID_ADB_SERVER_PORT
try {
    if (-not $SkipBuild) {
        $env:ANDROID_NDK_HOME = $ndk
        $env:CC_aarch64_linux_android = $ndkClang
        $env:AR_aarch64_linux_android = $ndkAr
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = $ndkClang
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_AR = $ndkAr
        Write-Host "BEGIN build host wang-cli ($hostTarget)"
        Invoke-Native 'cargo' @('build', '--locked', '-j', '2', '-p', 'wang-cli', '--target', $hostTarget) 'host wang-cli build' | Out-Null
        Write-Host "BEGIN build Android libwang_host.so ($androidTarget)"
        Invoke-Native 'cargo' @('build', '--locked', '-j', '2', '-p', 'wang-host', '--target', $androidTarget) 'android wang-host build' | Out-Null
    }
    Assert-True (Test-Path $hostCli) "missing host binary $hostCli"
    Assert-True (Test-Path $androidHostLib) "missing Android wang-host library $androidHostLib"

    Write-Host 'BEGIN libwang_host.so ELF preflight'
    $elf = Invoke-Captured -FilePath $ndkReadelf -Arguments @('-h', $androidHostLib) -TimeoutMs 30000
    Assert-Ok $elf 'llvm-readelf -h libwang_host.so'
    Assert-True ($elf.StdOut -match 'Class:\s+ELF64') 'libwang_host.so is not ELF64'
    Assert-True ($elf.StdOut -match 'Machine:\s+AArch64') 'libwang_host.so is not AArch64'
    Assert-True ($elf.StdOut -match 'Type:\s+DYN') 'libwang_host.so is not DYN'
    $hostSyms = Invoke-Captured -FilePath $ndkReadelf -Arguments @('--dyn-syms', $androidHostLib) -TimeoutMs 30000
    Assert-Ok $hostSyms 'llvm-readelf --dyn-syms libwang_host.so'
    foreach ($symbol in @('wang_host_abi_version', 'wang_host_run', 'wang_host_run_watch')) {
        Assert-True ($hostSyms.StdOut -match "\b$symbol\b") "libwang_host.so missing exported symbol $symbol"
    }
    Write-Host "PASS libwang_host.so ELF64 AArch64 DYN bytes=$((Get-Item $androidHostLib).Length)"

    Write-Host 'BEGIN compile JNI wrapper + proof capture helper'
    $captureC = Join-Path $temp 'proof_capture.c'
    Set-Content -Path $captureC -Encoding utf8NoBOM -Value @'
#include <jni.h>
#include <fcntl.h>
#include <stdio.h>
#include <unistd.h>

static int saved_stdout = -1;
static int saved_stderr = -1;

JNIEXPORT jint JNICALL Java_com_neko233_wang_jniproof_MainActivity_proofBeginCapture(
        JNIEnv *env, jclass cls, jstring stdout_path, jstring stderr_path) {
    (void)cls;
    if (stdout_path == NULL || stderr_path == NULL) return -1;
    const char *out_path = (*env)->GetStringUTFChars(env, stdout_path, NULL);
    const char *err_path = (*env)->GetStringUTFChars(env, stderr_path, NULL);
    if (out_path == NULL || err_path == NULL) {
        if (out_path != NULL) (*env)->ReleaseStringUTFChars(env, stdout_path, out_path);
        if (err_path != NULL) (*env)->ReleaseStringUTFChars(env, stderr_path, err_path);
        return -1;
    }
    int out_fd = open(out_path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    int err_fd = open(err_path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    (*env)->ReleaseStringUTFChars(env, stdout_path, out_path);
    (*env)->ReleaseStringUTFChars(env, stderr_path, err_path);
    if (out_fd < 0 || err_fd < 0) {
        if (out_fd >= 0) close(out_fd);
        if (err_fd >= 0) close(err_fd);
        return -2;
    }
    fflush(NULL);
    saved_stdout = dup(1);
    saved_stderr = dup(2);
    if (saved_stdout < 0 || saved_stderr < 0 ||
        dup2(out_fd, 1) < 0 || dup2(err_fd, 2) < 0) {
        if (saved_stdout >= 0) { dup2(saved_stdout, 1); close(saved_stdout); saved_stdout = -1; }
        if (saved_stderr >= 0) { dup2(saved_stderr, 2); close(saved_stderr); saved_stderr = -1; }
        close(out_fd);
        close(err_fd);
        return -3;
    }
    close(out_fd);
    close(err_fd);
    return 0;
}

JNIEXPORT void JNICALL Java_com_neko233_wang_jniproof_MainActivity_proofEndCapture(
        JNIEnv *env, jclass cls) {
    (void)env;
    (void)cls;
    fflush(NULL);
    if (saved_stdout >= 0) { dup2(saved_stdout, 1); close(saved_stdout); saved_stdout = -1; }
    if (saved_stderr >= 0) { dup2(saved_stderr, 2); close(saved_stderr); saved_stderr = -1; }
}
'@
    $jniLib = Join-Path $temp 'libwang_host_jni.so'
    $jniArgs = @(
        '-shared', '-fPIC', '-O2',
        '-I', (Join-Path $repo 'mobile/include'),
        '-I', $jniDir,
        '-I', $jniPlatformDir,
        (Join-Path $repo 'mobile/android/wang_host_jni.c'),
        $captureC,
        '-L', (Split-Path -Parent $androidHostLib),
        '-lwang_host',
        '-Wl,-soname,libwang_host_jni.so',
        '-o', $jniLib
    )
    Invoke-Native $ndkClang $jniArgs 'compile JNI wrapper' | Out-Null
    Assert-True (Test-Path $jniLib) "missing JNI library $jniLib"
    $jniElf = Invoke-Captured -FilePath $ndkReadelf -Arguments @('-h', $jniLib) -TimeoutMs 30000
    Assert-Ok $jniElf 'llvm-readelf -h libwang_host_jni.so'
    Assert-True ($jniElf.StdOut -match 'Class:\s+ELF64') 'libwang_host_jni.so is not ELF64'
    Assert-True ($jniElf.StdOut -match 'Machine:\s+AArch64') 'libwang_host_jni.so is not AArch64'
    Assert-True ($jniElf.StdOut -match 'Type:\s+DYN') 'libwang_host_jni.so is not DYN'
    $jniNeeded = Invoke-Captured -FilePath $ndkReadelf -Arguments @('-d', $jniLib) -TimeoutMs 30000
    Assert-Ok $jniNeeded 'llvm-readelf -d libwang_host_jni.so'
    Assert-True ($jniNeeded.StdOut -match '\(NEEDED\)\s+Shared library: \[libwang_host\.so\]') 'libwang_host_jni.so does not link libwang_host.so'
    $jniSyms = Invoke-Captured -FilePath $ndkReadelf -Arguments @('--dyn-syms', $jniLib) -TimeoutMs 30000
    Assert-Ok $jniSyms 'llvm-readelf --dyn-syms libwang_host_jni.so'
    foreach ($symbol in @(
            'Java_com_neko233_wang_WangHost_wangHostAbiVersion',
            'Java_com_neko233_wang_WangHost_wangHostRun',
            'Java_com_neko233_wang_WangHost_wangHostRunWatch',
            'Java_com_neko233_wang_jniproof_MainActivity_proofBeginCapture',
            'Java_com_neko233_wang_jniproof_MainActivity_proofEndCapture')) {
        Assert-True ($jniSyms.StdOut -match "\b$symbol\b") "libwang_host_jni.so missing JNI export $symbol"
    }
    Write-Host "PASS libwang_host_jni.so ELF64 AArch64 DYN NEEDED=libwang_host.so bytes=$((Get-Item $jniLib).Length)"

    Write-Host 'BEGIN write fixtures and build WBC archives'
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
    $legacyPath = Join-Path $temp 'legacy.wanglib'
    [IO.File]::WriteAllBytes($legacyPath,
        [Text.Encoding]::ASCII.GetBytes('WANGLIB') + [byte[]]@(1) +
        [Text.Encoding]::ASCII.GetBytes('{"format":"wanglib/1"}'))

    $appDir = Join-Path $temp 'appbundle'
    $bundleBuild = Invoke-Native $hostCli @('build-bin', $appSource, '--backend', 'vm', '-o', $appDir) 'build-bin app vm'
    $appExe = Join-Path $appDir 'app'
    Assert-True (Test-Path $appExe) "missing bundled executable $appExe"
    $appPayload = Read-BundlePayload $appExe
    Assert-True (([Text.Encoding]::ASCII.GetString($appPayload, 0, 8)) -ceq 'WANGWBC1') 'app payload magic is not WANGWBC1'
    $appPayloadPath = Join-Path $temp 'app.wanglib'
    [IO.File]::WriteAllBytes($appPayloadPath, $appPayload)
    Write-Host "PASS build-bin app payload=$($appPayload.Length) bytes magic=WANGWBC1 sha256=$(Get-Sha256Hex $appPayload)"
    Write-Host "  $(Normalize-Text $bundleBuild.StdOut)"

    $exitDir = Join-Path $temp 'exitbundle'
    Invoke-Native $hostCli @('build-bin', $exitSource, '--backend', 'vm', '-o', $exitDir) 'build-bin exit vm' | Out-Null
    $exitPayload = Read-BundlePayload (Join-Path $exitDir 'exit')
    Assert-True (([Text.Encoding]::ASCII.GetString($exitPayload, 0, 8)) -ceq 'WANGWBC1') 'exit payload magic is not WANGWBC1'
    $exitPayloadPath = Join-Path $temp 'exit.wanglib'
    [IO.File]::WriteAllBytes($exitPayloadPath, $exitPayload)
    Write-Host "PASS build-bin exit payload=$($exitPayload.Length) bytes magic=WANGWBC1 sha256=$(Get-Sha256Hex $exitPayload)"

    $libOut = Join-Path $temp 'lib-android.wanglib'
    $libBuild = Invoke-Native $hostCli @('build-lib', $libSource, '--target', 'android', '-o', $libOut) 'build-lib android'
    $libBytes = [IO.File]::ReadAllBytes($libOut)
    Assert-True (([Text.Encoding]::ASCII.GetString($libBytes, 0, 8)) -ceq 'WANGWBC1') 'library magic is not WANGWBC1'
    $sidecar = Get-Content -Raw ([IO.Path]::ChangeExtension($libOut, '.pack.json')) | ConvertFrom-Json
    Assert-True ($sidecar.archive -eq 'wanglib/1') 'sidecar archive != wanglib/1'
    Assert-True ($sidecar.runtime -eq 'wbc/1') 'sidecar runtime != wbc/1'
    Assert-True ($sidecar.target -eq 'wanglib-android') 'sidecar target != wanglib-android'
    Assert-True ($sidecar.execution.wbc_complete -eq $true) 'sidecar wbc_complete != true'
    Write-Host "PASS build-lib android main-less WBC payload=$($libBytes.Length) bytes wbc_complete=$($sidecar.execution.wbc_complete) sha256=$(Get-Sha256Hex $libBytes)"
    Write-Host "  $(Normalize-Text $libBuild.StdOut)"

    Write-Host 'BEGIN write Android app sources'
    $appRoot = Join-Path $temp 'androidapp'
    $srcRoot = Join-Path $appRoot 'src'
    $wangPkgDir = Join-Path $srcRoot 'com/neko233/wang'
    $proofPkgDir = Join-Path $wangPkgDir 'jniproof'
    New-Item -ItemType Directory -Path $proofPkgDir -Force | Out-Null
    $manifestPath = Join-Path $appRoot 'AndroidManifest.xml'
    Set-Content -Path $manifestPath -Encoding utf8NoBOM -Value @'
<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="com.neko233.wang.jniproof">

    <uses-sdk android:minSdkVersion="21" android:targetSdkVersion="35" />

    <application
        android:allowBackup="false"
        android:debuggable="true"
        android:extractNativeLibs="true"
        android:label="Wang JNI Proof"
        android:supportsRtl="false">
        <activity
            android:name="com.neko233.wang.jniproof.MainActivity"
            android:exported="true">
            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>
        </activity>
    </application>
</manifest>
'@
    $wangHostJava = Join-Path $wangPkgDir 'WangHost.java'
    Set-Content -Path $wangHostJava -Encoding utf8NoBOM -Value @'
package com.neko233.wang;

public final class WangHost {
    static {
        System.loadLibrary("wang_host");
    }

    private WangHost() {}

    public static native int wangHostRun(String archivePath);
    public static native int wangHostRunWatch(String archivePath);
    public static native int wangHostAbiVersion();

    public static int run(String archivePath) {
        if (wangHostAbiVersion() != 1) {
            throw new IllegalStateException("wang host ABI mismatch");
        }
        return wangHostRun(archivePath);
    }
}
'@
    $activityJava = Join-Path $proofPkgDir 'MainActivity.java'
    Set-Content -Path $activityJava -Encoding utf8NoBOM -Value @'
package com.neko233.wang.jniproof;

import android.app.Activity;
import android.os.Bundle;
import android.util.Log;
import com.neko233.wang.WangHost;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.security.MessageDigest;

public final class MainActivity extends Activity {
    private static final String TAG = "WangJniProof";

    static {
        System.loadLibrary("wang_host_jni");
    }

    private static native int proofBeginCapture(String stdoutPath, String stderrPath);
    private static native void proofEndCapture();

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        String runId = intentString("run_id", "default");
        String asset = intentString("archive", "app.wanglib");
        int abi = -1;
        int rc = -1;
        try {
            File dir = getFilesDir();
            byte[] bytes = readAsset(asset);
            File archive = new File(dir, asset);
            writeFile(archive, bytes);
            Log.i(TAG, "PROOF_RUN run=" + runId + " asset=" + asset + " bytes=" + bytes.length + " sha256=" + sha256Hex(bytes));
            abi = WangHost.wangHostAbiVersion();
            File outFile = new File(dir, "stdout-" + runId + ".log");
            File errFile = new File(dir, "stderr-" + runId + ".log");
            int cap = proofBeginCapture(outFile.getAbsolutePath(), errFile.getAbsolutePath());
            try {
                rc = WangHost.wangHostRun(archive.getAbsolutePath());
            } finally {
                proofEndCapture();
            }
            Log.i(TAG, "PROOF_META run=" + runId + " abi=" + abi + " cap=" + cap + " rc=" + rc);
            logFile(runId, "PROOF_OUT", outFile);
            logFile(runId, "PROOF_ERR", errFile);
        } catch (Throwable t) {
            Log.e(TAG, "PROOF_EXCEPTION run=" + runId, t);
            rc = -100;
        }
        Log.i(TAG, "PROOF_DONE run=" + runId + " abi=" + abi + " rc=" + rc);
        finish();
    }

    private String intentString(String key, String fallback) {
        if (getIntent() == null) return fallback;
        String v = getIntent().getStringExtra(key);
        return v == null || v.length() == 0 ? fallback : v;
    }

    private byte[] readAsset(String name) throws Exception {
        InputStream in = getAssets().open(name);
        try {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[8192];
            int n;
            while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
            return out.toByteArray();
        } finally {
            in.close();
        }
    }

    private static void writeFile(File file, byte[] bytes) throws Exception {
        FileOutputStream out = new FileOutputStream(file);
        try {
            out.write(bytes);
        } finally {
            out.close();
        }
    }

    private static String readText(File file) throws Exception {
        if (!file.exists()) return "";
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        FileInputStream in = new FileInputStream(file);
        try {
            byte[] buf = new byte[4096];
            int n;
            while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
        } finally {
            in.close();
        }
        return out.toString("UTF-8");
    }

    private static void logFile(String runId, String marker, File file) throws Exception {
        String text = readText(file).replace("\r", "");
        if (text.length() == 0) return;
        String[] lines = text.split("\n", -1);
        for (int i = 0; i < lines.length; i++) {
            if (lines[i].length() == 0) continue;
            Log.i(TAG, marker + " run=" + runId + " line=" + lines[i]);
        }
    }

    private static String sha256Hex(byte[] bytes) throws Exception {
        MessageDigest md = MessageDigest.getInstance("SHA-256");
        byte[] digest = md.digest(bytes);
        StringBuilder sb = new StringBuilder(digest.length * 2);
        for (byte b : digest) sb.append(String.format("%02x", b & 0xff));
        return sb.toString();
    }
}
'@

    Write-Host 'BEGIN compile Java and dex'
    $classesDir = Join-Path $appRoot 'classes'
    New-Item -ItemType Directory -Path $classesDir | Out-Null
    Invoke-Native $javac ($javacReleaseArgs + @('-Xlint:-options', '-classpath', $androidJar, '-d', $classesDir, $wangHostJava, $activityJava)) 'javac app' | Out-Null
    $dexDir = Join-Path $appRoot 'dex'
    New-Item -ItemType Directory -Path $dexDir | Out-Null
    $classFiles = @(
        (Join-Path $classesDir 'com/neko233/wang/WangHost.class'),
        (Join-Path $classesDir 'com/neko233/wang/jniproof/MainActivity.class')
    )
    foreach ($classFile in $classFiles) {
        Assert-True (Test-Path $classFile) "missing compiled class $classFile"
    }
    $d8Args = @('--min-api', '21', '--lib', $androidJar, '--output', $dexDir) + $classFiles
    Invoke-Native $d8 $d8Args 'd8 app' | Out-Null
    $dexPath = Join-Path $dexDir 'classes.dex'
    Assert-True (Test-Path $dexPath) "missing dex $dexPath"
    if (Test-Path $dexdump) {
        $dump = Invoke-Captured -FilePath $dexdump -Arguments @($dexPath) -TimeoutMs 30000
        Assert-Ok $dump 'dexdump classes.dex'
        Assert-True ($dump.StdOut -match "Class descriptor\s+:\s+'Lcom/neko233/wang/WangHost;'") 'dex missing WangHost class'
        Assert-True ($dump.StdOut -match "Class descriptor\s+:\s+'Lcom/neko233/wang/jniproof/MainActivity;'") 'dex missing MainActivity class'
        Assert-True ($dump.StdOut -match "name\s+:\s+'wangHostRun'") 'dex missing wangHostRun native'
        Assert-True ($dump.StdOut -match "name\s+:\s+'proofBeginCapture'") 'dex missing proofBeginCapture native'
    }
    Write-Host "PASS javac+d8 dex=$dexPath bytes=$((Get-Item $dexPath).Length) jdk=$jdk"

    Write-Host 'BEGIN package debug-signed APK (aapt2/d8/zipalign/apksigner)'
    $unsigned = Join-Path $appRoot 'unsigned.apk'
    $aaptArgs = @(
        'link', '-o', $unsigned,
        '-I', $androidJar,
        '--manifest', $manifestPath,
        '--min-sdk-version', '21',
        '--target-sdk-version', '35',
        '--version-code', '1',
        '--version-name', '0.1.0',
        '--auto-add-overlay'
    )
    Invoke-Native $aapt2 $aaptArgs 'aapt2 link' | Out-Null
    Assert-True (Test-Path $unsigned) "missing aapt2 output $unsigned"

    $assembled = Join-Path $appRoot 'assembled.apk'
    if (Test-Path $assembled) { Remove-Item -Force $assembled }
    $sourceArchive = [IO.Compression.ZipFile]::OpenRead($unsigned)
    $targetArchive = [IO.Compression.ZipFile]::Open($assembled, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($entry in $sourceArchive.Entries) {
            if ($entry.FullName -eq 'classes.dex') { continue }
            $name = $entry.FullName.Replace('\', '/')
            $level = if ($name -eq 'resources.arsc') {
                [IO.Compression.CompressionLevel]::NoCompression
            } else {
                [IO.Compression.CompressionLevel]::Optimal
            }
            $copy = $targetArchive.CreateEntry($name, $level)
            $input = $entry.Open()
            $output = $copy.Open()
            try { $input.CopyTo($output) } finally { $output.Dispose(); $input.Dispose() }
        }
        Add-ZipFile -Archive $targetArchive -SourcePath $dexPath -EntryName 'classes.dex' -Compression ([IO.Compression.CompressionLevel]::NoCompression)
        Add-ZipFile -Archive $targetArchive -SourcePath $androidHostLib -EntryName 'lib/arm64-v8a/libwang_host.so' -Compression ([IO.Compression.CompressionLevel]::Optimal)
        Add-ZipFile -Archive $targetArchive -SourcePath $jniLib -EntryName 'lib/arm64-v8a/libwang_host_jni.so' -Compression ([IO.Compression.CompressionLevel]::Optimal)
        Add-ZipFile -Archive $targetArchive -SourcePath $appPayloadPath -EntryName 'assets/app.wanglib' -Compression ([IO.Compression.CompressionLevel]::Optimal)
        Add-ZipFile -Archive $targetArchive -SourcePath $exitPayloadPath -EntryName 'assets/exit.wanglib' -Compression ([IO.Compression.CompressionLevel]::Optimal)
        Add-ZipFile -Archive $targetArchive -SourcePath $libOut -EntryName 'assets/lib.wanglib' -Compression ([IO.Compression.CompressionLevel]::Optimal)
        Add-ZipFile -Archive $targetArchive -SourcePath $legacyPath -EntryName 'assets/legacy.wanglib' -Compression ([IO.Compression.CompressionLevel]::Optimal)
    } finally {
        $sourceArchive.Dispose()
        $targetArchive.Dispose()
    }

    $aligned = Join-Path $appRoot 'aligned.apk'
    Invoke-Native $zipalign @('-f', '4', $assembled, $aligned) 'zipalign' | Out-Null

    $keystore = Join-Path $temp 'debug.keystore'
    Invoke-Native $keytool @(
        '-genkeypair', '-keystore', $keystore,
        '-storepass', 'android', '-alias', 'androiddebugkey',
        '-keypass', 'android', '-dname', 'CN=Android Debug,O=Android,C=US',
        '-keyalg', 'RSA', '-keysize', '2048', '-validity', '10000'
    ) 'keytool debug keystore' | Out-Null

    $apkPath = Join-Path $temp 'wang-jni-proof.apk'
    Invoke-Native $apksigner @(
        'sign', '--ks', $keystore,
        '--ks-pass', 'pass:android', '--key-pass', 'pass:android',
        '--out', $apkPath, $aligned
    ) 'apksigner sign' | Out-Null
    $verify = Invoke-Native $apksigner @('verify', '--verbose', '--print-certs', $apkPath) 'apksigner verify'
    Assert-True ($verify.StdOut -match '(?m)^Verifies$') "apksigner verify missing Verifies: $($verify.StdOut)"
    Assert-True ($verify.StdOut -match 'Number of signers: 1') "apksigner verify missing signer count: $($verify.StdOut)"
    Assert-True ($verify.StdOut -match 'Verified using v2 scheme \(APK Signature Scheme v2\): true') "apksigner verify missing v2 scheme: $($verify.StdOut)"

    $badging = Invoke-Native $aapt2 @('dump', 'badging', $apkPath) 'aapt2 dump badging'
    Assert-True ($badging.StdOut -match "package: name='$([regex]::Escape($package))'") "badging package mismatch: $($badging.StdOut)"
    Assert-True ($badging.StdOut -match "launchable-activity: name='$([regex]::Escape($package))\.MainActivity'") "badging launchable activity mismatch: $($badging.StdOut)"
    Assert-True ($badging.StdOut -match "native-code: 'arm64-v8a'") "badging native-code mismatch: $($badging.StdOut)"

    $zip = [IO.Compression.ZipFile]::OpenRead($apkPath)
    try {
        $names = @($zip.Entries | ForEach-Object { $_.FullName })
    } finally {
        $zip.Dispose()
    }
    foreach ($requiredEntry in @(
            'AndroidManifest.xml', 'classes.dex', 'resources.arsc',
            'lib/arm64-v8a/libwang_host.so', 'lib/arm64-v8a/libwang_host_jni.so',
            'assets/app.wanglib', 'assets/exit.wanglib', 'assets/lib.wanglib', 'assets/legacy.wanglib')) {
        Assert-True ($names -contains $requiredEntry) "APK missing entry $requiredEntry; entries=$($names -join ', ')"
    }
    $apkBytes = (Get-Item $apkPath).Length
    $apkSha = Get-Sha256File $apkPath
    $signerLine = ($verify.StdOut -split "`n" | Where-Object { $_ -match 'Signer #1 certificate DN:' } | Select-Object -First 1)
    Write-Host "PASS APK debug-signed $apkPath bytes=$apkBytes sha256=$apkSha signer=[$(Normalize-Text $signerLine)] entries=$($names.Count)"
    Write-Host "  badging: package=$package activity=$package.MainActivity native-code=arm64-v8a"
    Write-Host "  $(Normalize-Text ($badging.StdOut -split "`n" | Where-Object { $_ -match '^(package|sdkVersion|targetSdkVersion|launchable-activity|native-code)' } | Select-Object -First 6 | ForEach-Object { $_.Trim() }) -join '; ')"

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
            if (-not $conn.TimedOut -and ((Normalize-Text $conn.StdOut) -match '(?i)connected to')) {
                $check = Invoke-Captured -FilePath $adb -Arguments @('-s', $adbConnectAddr, 'shell', 'getprop', 'sys.boot_completed') -TimeoutMs 10000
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
    $deviceAbi = Get-DeviceProp 'ro.product.cpu.abi'
    $release = Get-DeviceProp 'ro.build.version.release'
    $sdkLevel = Get-DeviceProp 'ro.build.version.sdk'
    $model = Get-DeviceProp 'ro.product.model'
    $fingerprint = Get-DeviceProp 'ro.build.fingerprint'
    $uname = Invoke-DeviceShell 'uname -m' 15
    Assert-Ok $uname 'device uname -m'
    $unameArch = Normalize-Text $uname.StdOut
    Assert-True ($deviceAbi -eq 'arm64-v8a') "expected arm64-v8a device, got $deviceAbi"
    Assert-True ($unameArch -eq 'aarch64') "expected aarch64 kernel, got $unameArch"
    Write-Host "PASS device serial=$serial avd=$avdName model=$model abi=$deviceAbi release=$release sdk=$sdkLevel arch=$unameArch"
    Write-Host "  fingerprint=$fingerprint"

    Write-Host 'BEGIN adb install -r debug APK'
    $install = Invoke-Adb -Arguments @('install', '-r', $apkPath) -TimeoutSeconds 180
    Assert-Ok $install 'adb install -r'
    Assert-True ((Normalize-Text ($install.StdOut + "`n" + $install.StdErr)) -match '(?m)^Success$') "adb install did not report Success: $($install.StdOut)$($install.StdErr)"
    $packageInstalled = $true
    $pmPath = Invoke-DeviceShell "pm path $package" 30
    Assert-Ok $pmPath 'pm path'
    $installedPath = Normalize-Text $pmPath.StdOut
    Assert-True ($installedPath -match '^package:/data/app/') "unexpected installed path: $installedPath"
    $dumpsys = Invoke-DeviceShell "dumpsys package $package | grep -E 'versionName|primaryCpuAbi|debuggable|flags=' | head -10" 30
    Assert-Ok $dumpsys 'dumpsys package'
    Write-Host "PASS installed $package path=$installedPath"
    Write-Host "  $(Normalize-Text $dumpsys.StdOut -replace "`n", ' | ')"

    $runBase = [Guid]::NewGuid().ToString('N').Substring(0, 12)
    Write-Host 'BEGIN Activity run: WBC executable archive (app.wanglib)'
    $appRunId = "app-$runBase"
    $appResult = Invoke-ApkActivity -RunId $appRunId -ArchiveAsset 'app.wanglib' -TimeoutSeconds 60
    Assert-True ($appResult.Cap -eq 0) "proofBeginCapture failed cap=$($appResult.Cap)"
    Assert-True ($appResult.Abi -eq 1) "expected ABI=1, got $($appResult.Abi)"
    Assert-True ($appResult.Rc -eq 0) "expected rc=0, got $($appResult.Rc); stdout=[$($appResult.StdOut)] stderr=[$($appResult.StdErr)]"
    Assert-True ($appResult.Bytes -eq $appPayload.Length) "asset bytes mismatch: activity=$($appResult.Bytes) host=$($appPayload.Length)"
    Assert-True ($appResult.Sha256 -ceq (Get-Sha256Hex $appPayload)) "asset sha256 mismatch: activity=$($appResult.Sha256)"
    Assert-True ($appResult.StdOut -ceq 'hello wang, total = 10') "unexpected Activity stdout: [$($appResult.StdOut)]"
    Assert-True ([string]::IsNullOrEmpty($appResult.StdErr)) "unexpected Activity stderr: [$($appResult.StdErr)]"
    Write-Host "PASS Activity app rc=$($appResult.Rc) abi=$($appResult.Abi) bytes=$($appResult.Bytes) sha256=$($appResult.Sha256) stdout=[$($appResult.StdOut)]"

    Write-Host 'BEGIN Activity run: WBC main returns 7 (exit.wanglib)'
    $exitRunId = "exit-$runBase"
    $exitResult = Invoke-ApkActivity -RunId $exitRunId -ArchiveAsset 'exit.wanglib' -TimeoutSeconds 60
    Assert-True ($exitResult.Cap -eq 0) "proofBeginCapture failed cap=$($exitResult.Cap)"
    Assert-True ($exitResult.Abi -eq 1) "expected ABI=1, got $($exitResult.Abi)"
    Assert-True ($exitResult.Rc -eq 7) "expected rc=7, got $($exitResult.Rc); stdout=[$($exitResult.StdOut)] stderr=[$($exitResult.StdErr)]"
    Assert-True ($exitResult.StdOut -ceq 'exit code probe') "unexpected Activity exit stdout: [$($exitResult.StdOut)]"
    Write-Host "PASS Activity exit propagation rc=$($exitResult.Rc) stdout=[$($exitResult.StdOut)]"

    Write-Host 'BEGIN Activity run: legacy WANGLIB\x01 rejection (legacy.wanglib)'
    $legacyRunId = "legacy-$runBase"
    $legacyResult = Invoke-ApkActivity -RunId $legacyRunId -ArchiveAsset 'legacy.wanglib' -TimeoutSeconds 60
    Assert-True ($legacyResult.Abi -eq 1) "expected ABI=1, got $($legacyResult.Abi)"
    Assert-True ($legacyResult.Rc -eq 2) "expected rc=2, got $($legacyResult.Rc); stdout=[$($legacyResult.StdOut)] stderr=[$($legacyResult.StdErr)]"
    $legacyText = $legacyResult.StdOut + "`n" + $legacyResult.StdErr
    Assert-True ($legacyText.Contains('host accepts only WANGWBC1 archives')) "legacy rejection message missing: [$legacyText]"
    Assert-True (-not ($legacyText -match 'hello wang')) 'legacy archive unexpectedly executed'
    Write-Host "PASS Activity rejects legacy WANGLIB\x01 rc=$($legacyResult.Rc) err=[$(Normalize-Text $legacyText -replace "`n", ' | ')]"

    Write-Host 'BEGIN Activity run: main-less WBC library rejection (lib.wanglib)'
    $noMainRunId = "nomain-$runBase"
    $noMainResult = Invoke-ApkActivity -RunId $noMainRunId -ArchiveAsset 'lib.wanglib' -TimeoutSeconds 60
    Assert-True ($noMainResult.Abi -eq 1) "expected ABI=1, got $($noMainResult.Abi)"
    Assert-True ($noMainResult.Rc -eq 3) "expected rc=3, got $($noMainResult.Rc); stdout=[$($noMainResult.StdOut)] stderr=[$($noMainResult.StdErr)]"
    $noMainText = $noMainResult.StdOut + "`n" + $noMainResult.StdErr
    Assert-True ($noMainText.Contains('WBC archive has no `main` export')) "main-less rejection message missing: [$noMainText]"
    Write-Host "PASS Activity rejects main-less WBC rc=$($noMainResult.Rc) err=[$(Normalize-Text $noMainText -replace "`n", ' | ')]"

    Write-Host ('APK_JNI_JSON ' + (@{
        platform = 'android-emulator-apk-jni'
        evidence_scope = 'emulator-debug-signed-apk-activity; not physical-device/Play signing'
        serial = $serial
        avd = $avdName
        model = $model
        abi = $deviceAbi
        release = $release
        sdk = $sdkLevel
        emulator_owned_by_script = $startedEmulator
        package = $package
        activity = $activity
        apk_bytes = $apkBytes
        apk_sha256 = $apkSha
        signed_v2 = $true
        signer = Normalize-Text $signerLine
        libwang_host_bytes = (Get-Item $androidHostLib).Length
        libwang_host_jni_bytes = (Get-Item $jniLib).Length
        dex_bytes = (Get-Item $dexPath).Length
        app_payload_bytes = $appPayload.Length
        app_payload_sha256 = Get-Sha256Hex $appPayload
        exit_payload_bytes = $exitPayload.Length
        exit_payload_sha256 = Get-Sha256Hex $exitPayload
        lib_payload_bytes = $libBytes.Length
        lib_payload_sha256 = Get-Sha256Hex $libBytes
        app_abi = $appResult.Abi
        app_rc = $appResult.Rc
        app_stdout = $appResult.StdOut
        app_stderr = $appResult.StdErr
        app_asset_sha256 = $appResult.Sha256
        exit_rc = $exitResult.Rc
        exit_stdout = $exitResult.StdOut
        legacy_rc = $legacyResult.Rc
        legacy_error = Normalize-Text $legacyText
        no_main_rc = $noMainResult.Rc
        no_main_error = Normalize-Text $noMainText
    } | ConvertTo-Json -Compress))

    Write-Host 'ANDROID_APK_JNI_OK'
} catch {
    $failed = $_
    Write-Host "FAIL $($_.Exception.Message)"
} finally {
    if ($packageInstalled -and $serial) {
        try {
            [void](Invoke-Adb -Arguments @('shell', 'am', 'force-stop', $package) -TimeoutSeconds 30)
            $uninstall = Invoke-Adb -Arguments @('uninstall', $package) -TimeoutSeconds 60
            if (-not $uninstall.TimedOut -and $uninstall.ExitCode -eq 0 -and
                ((Normalize-Text ($uninstall.StdOut + "`n" + $uninstall.StdErr)) -match '(?m)^Success$')) {
                Write-Host "cleaned installed package $package"
            } else {
                Write-Host "warning: failed to uninstall $package : $($uninstall.StdOut) $($uninstall.StdErr)"
            }
        } catch {
            Write-Host "warning: failed to uninstall $package : $($_.Exception.Message)"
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
