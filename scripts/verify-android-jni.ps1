#requires -Version 7.4
# Real Android Emulator JNI host-embedding verification for wang-host.
# Builds libwang_host.so (Rust cdylib) for aarch64-linux-android with the
# Android NDK, compiles mobile/android/wang_host_jni.c against the JDK/NDK JNI
# headers, links it against libwang_host.so, builds a minimal Java/dex harness
# matching com.neko233.wang.WangHost, and executes it on an ARM64 Android
# emulator via adb + app_process.
#
# Evidence scope: Android Emulator userspace JNI embedding of wang-host
# (System.loadLibrary, wangHostAbiVersion, wangHostRun of a WANGWBC1 archive,
# exit-code propagation, legacy WANGLIB\x01 rejection, main-less WBC rejection).
# APK packaging, Android Activity/UI integration, physical devices, and
# Play/device signing are separate gates and are not covered by this script.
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

if ($IsWindows) { throw 'Run this Android emulator JNI verification from a macOS or Linux host' }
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

$buildTools = Get-ChildItem (Join-Path $sdk 'build-tools') -Directory -ErrorAction SilentlyContinue |
    Sort-Object { try { [version]$_.Name } catch { [version]'0.0' } } -Descending |
    Select-Object -First 1
if (-not $buildTools) { throw "Android build-tools not found under $sdk/build-tools" }
$d8 = Join-Path $buildTools.FullName 'd8'
$dexdump = Join-Path $buildTools.FullName 'dexdump'
if (-not (Test-Path $d8)) { throw "missing d8 at $d8" }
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
if (-not $jdkEntry) { throw 'JDK with bin/javac and include/jni.h not found (set JAVA_HOME)' }
$jdk = $jdkEntry.Path
$javacReleaseArgs = if ($jdkEntry.Version -ge 9) { @('--release', '8') } else { @('-source', '8', '-target', '8') }
$javac = Join-Path $jdk 'bin/javac'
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

function Get-OutputLines {
    param([string]$Text)
    @($Text -replace "`r", '' -split "`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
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

function Invoke-Jni {
    param([string[]]$JniArgs, [int]$TimeoutSeconds = 60)
    $quoted = ($JniArgs | ForEach-Object { "'" + ($_ -replace "'", "'\''") + "'" }) -join ' '
    $command = "cd '$deviceDir' && LD_LIBRARY_PATH='$deviceDir' CLASSPATH='$deviceDir/harness.dex' " +
        "app_process '$deviceDir' com.neko233.wang.JniHarness $quoted"
    Invoke-DeviceShell $command $TimeoutSeconds
}

$temp = Join-Path ([IO.Path]::GetTempPath()) ("wang-android-jni-" + [Guid]::NewGuid().ToString('N'))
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
    Write-Host "PASS libwang_host.so ELF64 AArch64 DYN exports=wang_host_abi_version,wang_host_run,wang_host_run_watch bytes=$((Get-Item $androidHostLib).Length)"
    Write-Host "  NDK=$ndk"
    Write-Host "  clang=$ndkClang"

    Write-Host 'BEGIN compile JNI wrapper (mobile/android/wang_host_jni.c)'
    $jniLib = Join-Path $temp 'libwang_host_jni.so'
    $jniArgs = @(
        '-shared', '-fPIC', '-O2',
        '-I', (Join-Path $repo 'mobile/include'),
        '-I', $jniDir,
        '-I', $jniPlatformDir,
        (Join-Path $repo 'mobile/android/wang_host_jni.c'),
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
            'Java_com_neko233_wang_WangHost_wangHostRunWatch')) {
        Assert-True ($jniSyms.StdOut -match "\b$symbol\b") "libwang_host_jni.so missing JNI export $symbol"
    }
    Write-Host "PASS libwang_host_jni.so ELF64 AArch64 DYN NEEDED=libwang_host.so bytes=$((Get-Item $jniLib).Length) jni_headers=$jniDir"
    Write-Host "  JAVA_HOME=$jdk"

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
    Write-Host "PASS build-lib android main-less WBC payload=$($libBytes.Length) bytes wbc_complete=$($sidecar.execution.wbc_complete) target=$($sidecar.target)"
    Write-Host "  $(Normalize-Text $libBuild.StdOut)"

    Write-Host 'BEGIN compile Java WangHost/JniHarness and dex'
    $javaSrcDir = Join-Path $temp 'src/com/neko233/wang'
    New-Item -ItemType Directory -Path $javaSrcDir -Force | Out-Null
    $wangHostJava = Join-Path $javaSrcDir 'WangHost.java'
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

    public static int runWatch(String archivePath) {
        if (wangHostAbiVersion() != 1) {
            throw new IllegalStateException("wang host ABI mismatch");
        }
        return wangHostRunWatch(archivePath);
    }
}
'@
    $harnessJava = Join-Path $javaSrcDir 'JniHarness.java'
    Set-Content -Path $harnessJava -Encoding utf8NoBOM -Value @'
package com.neko233.wang;

public final class JniHarness {
    static {
        System.loadLibrary("wang_host_jni");
    }

    public static void main(String[] args) {
        if (args.length == 0) {
            System.err.println("usage: JniHarness abi | run <archive>");
            System.exit(64);
        }
        if ("abi".equals(args[0])) {
            int abi = WangHost.wangHostAbiVersion();
            System.out.println("ABI=" + abi);
            System.out.flush();
            System.exit(abi == 1 ? 0 : 10);
        }
        if ("run".equals(args[0]) && args.length >= 2) {
            int abi = WangHost.wangHostAbiVersion();
            System.out.println("ABI=" + abi);
            int rc = WangHost.wangHostRun(args[1]);
            System.out.println("RC=" + rc);
            System.out.flush();
            System.exit(rc);
        }
        System.err.println("unknown mode");
        System.exit(64);
    }
}
'@
    $classesDir = Join-Path $temp 'classes'
    New-Item -ItemType Directory -Path $classesDir | Out-Null
    Invoke-Native $javac ($javacReleaseArgs + @('-Xlint:-options', '-d', $classesDir, $wangHostJava, $harnessJava)) 'javac harness' | Out-Null
    $dexDir = Join-Path $temp 'dex'
    New-Item -ItemType Directory -Path $dexDir | Out-Null
    Invoke-Native $d8 @(
        '--min-api', '21', '--lib', $androidJar, '--output', $dexDir,
        (Join-Path $classesDir 'com/neko233/wang/WangHost.class'),
        (Join-Path $classesDir 'com/neko233/wang/JniHarness.class')
    ) 'd8 dex' | Out-Null
    $dexPath = Join-Path $dexDir 'classes.dex'
    Assert-True (Test-Path $dexPath) "missing dex $dexPath"
    if (Test-Path $dexdump) {
        $dump = Invoke-Captured -FilePath $dexdump -Arguments @($dexPath) -TimeoutMs 30000
        Assert-Ok $dump 'dexdump classes.dex'
        Assert-True ($dump.StdOut -match "Class descriptor\s+:\s+'Lcom/neko233/wang/WangHost;'") 'dex missing WangHost class'
        Assert-True ($dump.StdOut -match "name\s+:\s+'wangHostAbiVersion'") 'dex missing wangHostAbiVersion'
        Assert-True ($dump.StdOut -match "name\s+:\s+'wangHostRun'") 'dex missing wangHostRun'
    }
    Write-Host "PASS javac+d8 dex=$($dexPath) bytes=$((Get-Item $dexPath).Length) jdk=$jdk"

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
    $appProcess = Invoke-DeviceShell 'command -v app_process' 15
    Assert-Ok $appProcess 'device app_process lookup'
    $appProcessPath = Normalize-Text $appProcess.StdOut
    Assert-True ($appProcessPath -match 'app_process$') "device has no app_process: $appProcessPath"
    Write-Host "PASS device serial=$serial avd=$avdName model=$model abi=$deviceAbi release=$release sdk=$sdkLevel arch=$unameArch app_process=$appProcessPath"
    Write-Host "  fingerprint=$fingerprint"

    Write-Host 'BEGIN stage device temp directory and push JNI artifacts'
    $deviceDir = '/data/local/tmp/wang-jni-' + [Guid]::NewGuid().ToString('N').Substring(0, 12)
    $mkdir = Invoke-DeviceShell "mkdir -p '$deviceDir'" 15
    Assert-Ok $mkdir 'device mkdir'
    $deviceHostLib = Push-DeviceFile -LocalPath $androidHostLib -Name 'libwang_host.so'
    $deviceJniLib = Push-DeviceFile -LocalPath $jniLib -Name 'libwang_host_jni.so'
    $deviceDex = Push-DeviceFile -LocalPath $dexPath -Name 'harness.dex'
    $deviceApp = Push-DeviceFile -LocalPath $appPayloadPath -Name 'app.wanglib' -Data
    $deviceExit = Push-DeviceFile -LocalPath $exitPayloadPath -Name 'exit.wanglib' -Data
    $deviceLib = Push-DeviceFile -LocalPath $libOut -Name 'lib.wanglib' -Data
    $deviceLegacy = Push-DeviceFile -LocalPath $legacyPath -Name 'legacy.wanglib' -Data
    Write-Host "PASS pushed libwang_host.so, libwang_host_jni.so, harness.dex, app.wanglib, exit.wanglib, lib.wanglib, legacy.wanglib to $deviceDir"

    Write-Host 'BEGIN JNI wangHostAbiVersion'
    $abiRun = Invoke-Jni -JniArgs @('abi') -TimeoutSeconds 60
    Assert-Ok $abiRun 'JNI abi'
    $abiLines = Get-OutputLines $abiRun.StdOut
    Assert-True ($abiLines -contains 'ABI=1') "unexpected JNI ABI output: $($abiRun.StdOut)"
    Write-Host "PASS JNI wangHostAbiVersion exit=$($abiRun.ExitCode) stdout=$(Normalize-Text $abiRun.StdOut)"

    Write-Host 'BEGIN JNI wangHostRun WBC executable archive'
    $appRun = Invoke-Jni -JniArgs @('run', $deviceApp) -TimeoutSeconds 60
    Assert-Ok $appRun 'JNI WBC app run'
    $appOut = Normalize-Text $appRun.StdOut
    Assert-True ($appOut -match '(?m)^ABI=1$') "JNI app missing ABI=1: $appOut"
    Assert-True ($appOut -match '(?m)^hello wang, total = 10$') "JNI app missing expected stdout: $appOut"
    Assert-True ($appOut -match '(?m)^RC=0$') "JNI app missing RC=0: $appOut"
    Write-Host "PASS JNI wangHostRun app exit=$($appRun.ExitCode) stdout=[$($appOut -replace "`n", ' | ')]"

    Write-Host 'BEGIN JNI return-code propagation (WBC main returns 7)'
    $exitRun = Invoke-Jni -JniArgs @('run', $deviceExit) -TimeoutSeconds 60
    Assert-True (-not $exitRun.TimedOut) 'JNI exit probe timed out'
    Assert-True ($exitRun.ExitCode -eq 7) "expected JNI exit 7, got $($exitRun.ExitCode); stdout=$($exitRun.StdOut); stderr=$($exitRun.StdErr)"
    $exitOut = Normalize-Text ($exitRun.StdOut + "`n" + $exitRun.StdErr)
    Assert-True ($exitOut -match '(?m)^exit code probe$') "JNI exit stdout: $exitOut"
    Assert-True ($exitOut -match '(?m)^RC=7$') "JNI exit missing RC=7: $exitOut"
    Write-Host "PASS JNI exit propagation exit=$($exitRun.ExitCode) stdout=[$((Normalize-Text $exitRun.StdOut) -replace "`n", ' | ')]"

    Write-Host 'BEGIN JNI legacy WANGLIB\x01 rejection'
    $legacyRun = Invoke-Jni -JniArgs @('run', $deviceLegacy) -TimeoutSeconds 60
    Assert-True (-not $legacyRun.TimedOut) 'JNI legacy rejection probe timed out'
    Assert-True ($legacyRun.ExitCode -eq 2) "expected JNI legacy rejection exit 2, got $($legacyRun.ExitCode); stdout=$($legacyRun.StdOut); stderr=$($legacyRun.StdErr)"
    $legacyOut = Normalize-Text ($legacyRun.StdOut + "`n" + $legacyRun.StdErr)
    Assert-True ($legacyOut -match '(?m)^RC=2$') "JNI legacy missing RC=2: $legacyOut"
    Assert-True ($legacyOut.Contains('host accepts only WANGWBC1 archives')) "JNI legacy missing rejection message: $legacyOut"
    Assert-True (-not ($legacyOut -match 'hello wang')) 'JNI legacy archive unexpectedly executed'
    Write-Host "PASS JNI rejects legacy WANGLIB\x01 exit=$($legacyRun.ExitCode) stdout=[$(($legacyOut -split "`n") -join ' | ')]"

    Write-Host 'BEGIN JNI main-less WBC library rejection'
    $noMainRun = Invoke-Jni -JniArgs @('run', $deviceLib) -TimeoutSeconds 60
    Assert-True (-not $noMainRun.TimedOut) 'JNI main-less probe timed out'
    Assert-True ($noMainRun.ExitCode -eq 3) "expected JNI main-less exit 3, got $($noMainRun.ExitCode); stdout=$($noMainRun.StdOut); stderr=$($noMainRun.StdErr)"
    $noMainOut = Normalize-Text ($noMainRun.StdOut + "`n" + $noMainRun.StdErr)
    Assert-True ($noMainOut -match '(?m)^RC=3$') "JNI main-less missing RC=3: $noMainOut"
    Assert-True ($noMainOut.Contains('WBC archive has no `main` export')) "JNI main-less missing rejection message: $noMainOut"
    Write-Host "PASS JNI rejects main-less WBC exit=$($noMainRun.ExitCode) stdout=[$(($noMainOut -split "`n") -join ' | ')]"

    Write-Host ('JNI_JSON ' + (@{
        platform = 'android-emulator-jni'
        serial = $serial
        avd = $avdName
        model = $model
        abi = $deviceAbi
        release = $release
        sdk = $sdkLevel
        emulator_owned_by_script = $startedEmulator
        libwang_host_bytes = (Get-Item $androidHostLib).Length
        libwang_host_jni_bytes = (Get-Item $jniLib).Length
        dex_bytes = (Get-Item $dexPath).Length
        app_payload_bytes = $appPayload.Length
        app_payload_sha256 = Get-Sha256Hex $appPayload
        exit_payload_bytes = $exitPayload.Length
        exit_payload_sha256 = Get-Sha256Hex $exitPayload
        lib_payload_bytes = $libBytes.Length
        lib_payload_sha256 = Get-Sha256Hex $libBytes
        abi_exit = $abiRun.ExitCode
        app_exit = $appRun.ExitCode
        exit_probe_exit = $exitRun.ExitCode
        legacy_exit = $legacyRun.ExitCode
        no_main_exit = $noMainRun.ExitCode
    } | ConvertTo-Json -Compress))

    Write-Host 'ANDROID_EMULATOR_JNI_OK'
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
