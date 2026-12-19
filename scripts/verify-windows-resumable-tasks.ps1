#requires -Version 7.7
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Wang,
    [ValidateRange(1, 50)][int]$Rounds = 5,
    [ValidateSet('VM', 'PE', 'Hosted')][string[]]$Modes = @('VM', 'PE', 'Hosted'),
    [string[]]$Fixtures
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture -ne 'X64') {
    throw 'Windows x64 with MSVC and the Windows SDK is required.'
}
$lf = [string][char]10

function Initialize-ResumableJob {
    if ('WangResumableJob' -as [type]) { return }
    # A process can exit while a descendant still owns one of the redirected pipes.
    # Keep a private kernel job for this invocation, not a snapshot of similarly named processes.
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using Microsoft.Win32.SafeHandles;

public sealed class WangResumableJob : IDisposable {
    [StructLayout(LayoutKind.Sequential)]
    struct ExtendedLimits {
        public long ProcessTime, JobTime;
        public uint Flags;
        public UIntPtr MinWorkingSet, MaxWorkingSet;
        public uint MaxProcesses;
        public UIntPtr Affinity;
        public uint PriorityClass, SchedulingClass;
        public ulong Reads, Writes, Other, ReadBytes, WrittenBytes, OtherBytes;
        public UIntPtr ProcessMemory, JobMemory, PeakProcessMemory, PeakJobMemory;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Accounting {
        public long User, Kernel, PeriodUser, PeriodKernel;
        public uint Faults, Processes, Active, Terminated;
    }
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern SafeFileHandle CreateJobObjectW(IntPtr security, IntPtr name);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool SetInformationJobObject(SafeFileHandle job, int cls, ref ExtendedLimits info, int size);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool QueryInformationJobObject(SafeFileHandle job, int cls, out Accounting info, int size, IntPtr returned);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool AssignProcessToJobObject(SafeFileHandle job, SafeProcessHandle process);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool IsProcessInJob(SafeProcessHandle process, SafeFileHandle job, out bool member);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool TerminateJobObject(SafeFileHandle job, uint exitCode);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true, ExactSpelling=true)]
    static extern bool QueryFullProcessImageNameW(SafeProcessHandle process, uint flags, StringBuilder path, ref int size);

    readonly SafeFileHandle job;
    public WangResumableJob() {
        job = CreateJobObjectW(IntPtr.Zero, IntPtr.Zero);
        if (job.IsInvalid) throw new Win32Exception();
        var limits = new ExtendedLimits { Flags = 0x2000 }; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if (!SetInformationJobObject(job, 9, ref limits, Marshal.SizeOf<ExtendedLimits>())) {
            var failure = new Win32Exception();
            job.Dispose();
            throw failure;
        }
    }
    public Process Start(ProcessStartInfo info) {
        if (!info.StartSuspended) throw new InvalidOperationException("Pre-execution suspension is required.");
        var process = Process.Start(info);
        // Bind only the handle returned by Start. Even a managed assignment
        // exception must reap a not-yet-enrolled process before propagating.
        try {
            if (!AssignProcessToJobObject(job, process.SafeHandle)) throw new Win32Exception();
            return process;
        } catch {
            try {
                if (!process.HasExited) process.Kill(true);
                if (!process.WaitForExit(5000)) throw new TimeoutException("Could not stop unassigned test process.");
            } finally { process.Dispose(); }
            throw;
        }
    }
    public bool Contains(Process process) {
        bool member;
        if (!IsProcessInJob(process.SafeHandle, job, out member)) throw new Win32Exception();
        return member;
    }
    public static string Image(SafeProcessHandle process) {
        var path = new StringBuilder(32768);
        int size = path.Capacity;
        if (!QueryFullProcessImageNameW(process, 0, path, ref size)) throw new Win32Exception();
        return path.ToString(0, size);
    }
    public uint Active {
        get {
            Accounting info;
            if (!QueryInformationJobObject(job, 1, out info, Marshal.SizeOf<Accounting>(), IntPtr.Zero))
                throw new Win32Exception();
            return info.Active;
        }
    }
    public void RequestStop() {
        if (Active != 0 && !TerminateJobObject(job, 1)) throw new Win32Exception();
    }
    public void Stop(int milliseconds) {
        RequestStop();
        var timer = Stopwatch.StartNew();
        while (Active != 0) {
            if (timer.ElapsedMilliseconds >= milliseconds) throw new TimeoutException("Resumable process tree did not exit.");
            Thread.Sleep(10);
        }
    }
    public void Dispose() { job.Dispose(); }
}

// Used only by the explicitly requested short evidence witness. The same
// reader used by markers and Complete reads *through* this tap; decoding,
// newline normalization and marker disposal cannot change the captured bytes.
public sealed class WangEvidencePipe : Stream {
    const int Limit = 65536;
    readonly Stream source;
    readonly MemoryStream raw = new MemoryStream();
    public bool Eof { get; private set; }

    public WangEvidencePipe(Stream source) { this.source = source; }
    int Observe(ReadOnlySpan<byte> buffer, int count) {
        if (count == 0 && buffer.Length != 0) Eof = true;
        if (count > 0) {
            if (raw.Length + count > Limit) throw new IOException("Short evidence pipe exceeded its byte bound.");
            raw.Write(buffer.Slice(0, count));
        }
        return count;
    }
    int ObserveMemory(ReadOnlyMemory<byte> buffer, int count) => Observe(buffer.Span, count);
    // Read only after the one pipe consumer has stopped.
    public byte[] ObservedBytes() { return raw.ToArray(); }
    public byte[] Snapshot() {
        if (!Eof) throw new IOException("Evidence pipe did not actually reach EOF.");
        return raw.ToArray();
    }
    public override int Read(byte[] bytes, int offset, int count) => Observe(bytes.AsSpan(offset, count), source.Read(bytes, offset, count));
    public override int Read(Span<byte> bytes) => Observe(bytes, source.Read(bytes));
    public override Task<int> ReadAsync(byte[] bytes, int offset, int count, CancellationToken token) =>
        ReadAsync(bytes.AsMemory(offset, count), token).AsTask();
    public override async ValueTask<int> ReadAsync(Memory<byte> bytes, CancellationToken token = default) {
        int count = await source.ReadAsync(bytes, token).ConfigureAwait(false);
        return ObserveMemory(bytes, count);
    }
    protected override void Dispose(bool disposing) {
        if (disposing) raw.Dispose();
        // Process owns the pipe. Stop-Child reaps and disposes it.
        base.Dispose(disposing);
    }
    public override bool CanRead => true;
    public override bool CanSeek => false;
    public override bool CanWrite => false;
    public override long Length => throw new NotSupportedException();
    public override long Position { get => throw new NotSupportedException(); set => throw new NotSupportedException(); }
    public override void Flush() => throw new NotSupportedException();
    public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
    public override void SetLength(long value) => throw new NotSupportedException();
    public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
}
'@
}

function Get-ResumableLaunchMode([type]$Info = [Diagnostics.ProcessStartInfo],
                                 [type]$Handle = [Microsoft.Win32.SafeHandles.SafeProcessHandle]) {
    # A missing pair is diagnostic only: Launch and the suite refuse PostStart.
    # A partial API or enrollment failure must never trigger an unsupervised retry.
    $suspend = $Info.GetProperty('StartSuspended')
    $resume = $Handle.GetMethod('Resume', [type[]]@())
    if (!$suspend -and !$resume) { return 'PostStart' }
    if (!$suspend -or !$resume -or !$suspend.CanRead -or !$suspend.CanWrite -or
        $suspend.PropertyType -ne [bool] -or $resume.IsStatic -or $resume.ReturnType -ne [void]) {
        throw 'Incomplete suspended-process support; refusing to launch the resumable test.'
    }
    return 'BeforeExecution'
}

function Launch([string]$Application, [string[]]$Arguments, [string]$WorkingDirectory,
                [int]$BudgetMs = 30000, [string]$Stage = 'test', $HeldEvidenceImage = $null) {
    if ((Get-ResumableLaunchMode) -cne 'BeforeExecution') {
        throw 'Windows acceptance requires StartSuspended and Resume before any child launch; PostStart is refused.'
    }
    if ($HeldEvidenceImage -and ($Application -cne $HeldEvidenceImage.Path -or !$HeldEvidenceImage.Stream.CanRead)) {
        throw 'Short evidence launch requires the independently pinned held image.'
    }
    Initialize-ResumableJob
    $si = [Diagnostics.ProcessStartInfo]::new($Application)
    $si.WorkingDirectory = $WorkingDirectory
    $si.UseShellExecute = $false
    $si.CreateNoWindow = $true
    $si.StartSuspended = $true
    # Keep even a suspended root tied to this host during the enrollment window.
    if ($si.PSObject.Properties['KillOnParentExit']) { $si.KillOnParentExit = $true }
    $si.RedirectStandardOutput = $true
    $si.RedirectStandardError = $true
    $si.StandardOutputEncoding = [Text.Encoding]::UTF8
    $si.StandardErrorEncoding = [Text.Encoding]::UTF8
    foreach ($arg in $Arguments) { $si.ArgumentList.Add($arg) }
    $job = [WangResumableJob]::new()
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $process = $null
    $outTap = $null; $errTap = $null
    $outReader = $null; $errReader = $null
    $initialActive = $null; $createdUtc = $null
    try {
        if ($HeldEvidenceImage) {
            $initialActive = $job.Active
            if ($initialActive -ne 0) { throw 'Short evidence Job was not empty before launch.' }
        }
        $process = $job.Start($si)
        if (!$job.Contains($process)) { throw 'Suspended test process did not enter its private Job.' }
        $outReader = $process.StandardOutput
        $errReader = $process.StandardError
        if ($HeldEvidenceImage) {
            $actualImage = [WangResumableJob]::Image($process.SafeHandle)
            if (![string]::Equals($actualImage, $HeldEvidenceImage.Path, [StringComparison]::OrdinalIgnoreCase)) {
                throw 'Suspended process image does not match the held evidence image.'
            }
            $createdUtc = $process.StartTime.ToUniversalTime().ToString('o', [Globalization.CultureInfo]::InvariantCulture)
            $outTap = [WangEvidencePipe]::new($outReader.BaseStream)
            $errTap = [WangEvidencePipe]::new($errReader.BaseStream)
            $outReader = [IO.StreamReader]::new($outTap, [Text.Encoding]::UTF8, $true)
            $errReader = [IO.StreamReader]::new($errTap, [Text.Encoding]::UTF8, $true)
        }
        # Start draining stderr before resuming, so a full pipe cannot block the first marker.
        $errorOutput = $errReader.ReadToEndAsync()
        $process.SafeHandle.Resume()
        return [pscustomobject]@{
            Job = $job; Process = $process; Stage = $Stage; BudgetMs = $BudgetMs
            Timer = $timer; OutReader = $outReader; ErrReader = $errReader; ErrorOutput = $errorOutput
            OutTap = $outTap; ErrTap = $errTap; InitialActive = $initialActive
            HeldEvidenceImage = $HeldEvidenceImage; CreatedUtc = $createdUtc; BeforeExecution = $true
        }
    } catch {
        try {
            $job.Stop(5000)
            if ($process -and !$process.WaitForExit(5000)) { throw 'Could not confirm failed launch exit.' }
        } finally {
            if ($outTap) { $outReader.Dispose() }
            if ($errTap) { $errReader.Dispose() }
            $job.Dispose()
            if ($process) { $process.Dispose() }
        }
        throw
    }
}

function Stop-Child($Child) {
    try {
        $Child.Job.Stop(5000)
        if (!$Child.Process.WaitForExit(5000)) { throw "Could not confirm resumable $($Child.Stage) exit." }
    } finally {
        if ($Child.PSObject.Properties['OutTap'] -and $Child.OutTap) { $Child.OutReader.Dispose() }
        if ($Child.PSObject.Properties['ErrTap'] -and $Child.ErrTap) { $Child.ErrReader.Dispose() }
        $Child.Job.Dispose()
        $Child.Process.Dispose()
    }
}

function Remaining-Ms($Child, [int]$Cap = 120000) {
    return [int][Math]::Clamp([long]($Child.BudgetMs - $Child.Timer.ElapsedMilliseconds), 0L, [long]$Cap)
}

function Complete($Child, [int]$DrainMs = 5000, [int]$ExpectedExit = 0) {
    if ($ExpectedExit -ne 0 -and !$Child.HeldEvidenceImage) {
        throw 'A nonzero expected exit is only supported by the explicit short evidence witness.'
    }
    $output = $Child.OutReader.ReadToEndAsync()
    if (!$Child.Process.WaitForExit((Remaining-Ms $Child))) {
        throw "Resumable $($Child.Stage) exceeded its deadline."
    }
    $exit = $Child.Process.ExitCode
    $drain = $null; $activeAtExit = $null
    if ($Child.HeldEvidenceImage) {
        $activeAtExit = $Child.Job.Active
        $drain = [Diagnostics.Stopwatch]::StartNew()
    }
    $streams = [Threading.Tasks.Task[]]@($output, $Child.ErrorOutput)
    if (![Threading.Tasks.Task]::WaitAll($streams, $DrainMs)) {
        throw "Resumable $($Child.Stage) stream drain exceeded its deadline."
    }
    $stdout = $output.GetAwaiter().GetResult().Replace("`r`n", $lf)
    $stderr = $Child.ErrorOutput.GetAwaiter().GetResult().Replace("`r`n", $lf)
    if ($exit -ne $ExpectedExit) {
        throw "Resumable $($Child.Stage) exited ${exit}: $stderr $stdout"
    }
    $result = @{ Out = $stdout; Err = $stderr }
    if ($Child.HeldEvidenceImage) {
        $rawOut = $Child.OutTap.Snapshot()
        $rawErr = $Child.ErrTap.Snapshot()
        while ($Child.Job.Active -ne 0 -and $drain.ElapsedMilliseconds -lt $DrainMs) {
            [Threading.Thread]::Sleep(10)
        }
        $beforeCleanup = $Child.Job.Active
        $finalActive = $Child.Job.Active
        if ($beforeCleanup -ne 0 -or $finalActive -ne 0) {
            throw 'Short evidence Job did not naturally become empty; no natural receipt emitted.'
        }
        $result.RawOut = $rawOut
        $result.RawErr = $rawErr
        $result.Receipt = [ordered]@{
            schema = 'wang-windows-job-evidence/1'; stage = $Child.Stage; pid = $Child.Process.Id
            created_utc = $Child.CreatedUtc; image_sha256 = $Child.HeldEvidenceImage.Sha256
            before_execution = $Child.BeforeExecution; exit = $exit; reaped = $true
            stdout_eof = $Child.OutTap.Eof; stderr_eof = $Child.ErrTap.Eof
            stdout_sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($rawOut))
            stderr_sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($rawErr))
            active_at_exit = $activeAtExit; active_before_cleanup = $beforeCleanup
            active_final = $finalActive; forced = $false; held_helper = $null
        }
    }
    return $result
}

function Read-Marker($Child, [string]$Expected) {
    $read = $Child.OutReader.ReadLineAsync()
    if (!$read.Wait((Remaining-Ms $Child 10000))) { throw "Timed out waiting for $Expected phase marker" }
    $line = $read.GetAwaiter().GetResult()
    if ($line -cne $Expected) {
        $detail = if ($Child.ErrorOutput.IsCompletedSuccessfully) { $Child.ErrorOutput.GetAwaiter().GetResult() } else { '' }
        throw "Missing $Expected phase marker: '$line' $detail"
    }
}

function Get-Ids($Child) {
    $Child.Process.Refresh()
    return @($Child.Process.Threads | ForEach-Object { $_.Id } | Sort-Object)
}

function Invoke-ResumableBuild([string]$Cli, [string[]]$Arguments, [string]$WorkingDirectory, [int]$BudgetMs = 120000) {
    $build = Launch $Cli $Arguments $WorkingDirectory $BudgetMs 'build'
    try {
        $result = Complete $build
        if ($result.Out) { [Console]::Out.Write($result.Out) }
        if ($result.Err) { [Console]::Error.Write($result.Err) }
    } finally { Stop-Child $build }
}


if ((Get-ResumableLaunchMode) -cne 'BeforeExecution') {
    throw 'Windows acceptance requires StartSuspended and Resume before any Wang invocation; PostStart is refused.'
}
$exe = (Resolve-Path -LiteralPath $Wang).Path
$root = (Resolve-Path -LiteralPath "$PSScriptRoot/..").Path
$sourceRoot = "$root/crates/wang-cli/tests/support"
$work = [IO.Directory]::CreateDirectory("$root/build/resumable-task-verify/$([guid]::NewGuid().ToString('N'))").FullName

$suite = 'join', 'race', 'limit_drain', 'workers', 'two_joins', 'two_race', 'two_workers',
    'chain', 'sequence_limit', 'chain_workers', 'scope', 'scope_race', 'branch', 'branch_workers',
    'branch_scope_race', 'graph', 'graph_workers', 'nested_graph', 'nested_workers', 'counted_loop',
    'guarded_break', 'accumulator', 'loop_workers', 'alternating_workers', 'scheduled_workers'
foreach ($request in $Fixtures) {
    if ($request -cnotin $suite) { throw "Unknown resumable fixture: $request" }
}
$selected = if ($Fixtures) { $suite | Where-Object { $_ -cin $Fixtures } } else { $suite }
$previous = $env:WANG_AOT_CC
try {
    foreach ($mode in $Modes) {
        $env:WANG_AOT_CC = if ($mode -eq 'Hosted') { '1' } else { $null }
        foreach ($spec in $selected) {
            # Keep the selector and receipt id; bare-file build outputs use the physical source stem.
            $caseName = ($spec.Split('_') | ForEach-Object { $_.Substring(0,1).ToUpperInvariant() + $_.Substring(1) }) -join ''
            $stem = "ResumableTask$caseName"
            $source = "$sourceRoot/$stem.wang"
            $app = $exe
            $arguments = @('run', $source)
            if ($mode -ne 'VM') {
                $destination = "$work/$mode-$spec"
                $buildDestination = $destination
                if ($mode -eq 'Hosted') {
                    # Only this invocation's receipt-checked C objects are shared.
                    # A different runtime source (including thunks) keeps its own key.
                    $buildDestination = "$work/Hosted-build"
                    $artifacts = "$stem.exe", "$stem.obj", 'wang.pack.json'
                    if (Test-Path -LiteralPath $destination) {
                        throw "Hosted fixture output already exists: $destination"
                    }
                    foreach ($artifact in $artifacts) {
                        if (Test-Path -LiteralPath "$buildDestination/$artifact") {
                            throw "Hosted stage already contains $artifact"
                        }
                    }
                }
                Invoke-ResumableBuild $exe @('build', $source, '--out', $buildDestination, '--no-plugins') $root
                $pack = Get-Content -LiteralPath "$buildDestination/wang.pack.json" -Raw | ConvertFrom-Json -AsHashtable
                if ($pack.target -cne 'bin-aot' -or [bool]$pack.retention.pe_runtime -ne ($mode -eq 'PE')) {
                    throw "Unexpected $mode linker or artifact kind"
                }
                if ($mode -eq 'Hosted') {
                    if ($pack.package -cne $stem) { throw "Unexpected Hosted fixture manifest: $($pack.package)" }
                    foreach ($artifact in $artifacts) {
                        if (!(Test-Path -LiteralPath "$buildDestination/$artifact" -PathType Leaf)) {
                            throw "Hosted build did not create $artifact"
                        }
                    }
                    # Keep exact per-fixture execution and evidence paths.
                    $null = [IO.Directory]::CreateDirectory($destination)
                    foreach ($artifact in $artifacts) {
                        [IO.File]::Move("$buildDestination/$artifact", "$destination/$artifact")
                    }
                }
                $app = "$destination/$stem.exe"
                $arguments = @()
            }
            if ($spec -eq 'workers') {
                $state = [IO.Directory]::CreateDirectory("$work/$mode-state").FullName
                $proc = Launch $app $arguments $state
                try {
                    Read-Marker $proc 'baseline'
                    $before = Get-Ids $proc
                    if ($before.Count -lt 2) { throw "Missing operating-system target worker in $mode" }
                    [IO.File]::WriteAllText("$state/resume-stage-one", '')
                    Read-Marker $proc 'dormant'
                    $after = Get-Ids $proc
                    if (Compare-Object $before $after) {
                        throw "$mode changed actual OS thread identities at 128 dormant frames: $($before -join ',') -> $($after -join ',')"
                    }
                    [IO.File]::WriteAllText("$state/resume-stage-two", '')
                    $got = Complete $proc
                    if ($got.Out -cne ("released" + $lf) -or $got.Err.Length -ne 0) {
                        throw "$mode unexpected dormant release output: $($got.Out) / $($got.Err)"
                    }
                    "$mode OS threads at baseline -> 128 dormant: $($before.Count) -> $($after.Count), identical thread IDs."
                } finally { Stop-Child $proc }
                continue
            }
            if ($spec -eq 'two_workers') {
                $state = [IO.Directory]::CreateDirectory("$work/$mode-two-state").FullName
                $proc = Launch $app $arguments $state
                try {
                    Read-Marker $proc 'baseline'
                    $before = Get-Ids $proc
                    [IO.File]::WriteAllText("$state/resume-stage-one", '')
                    Read-Marker $proc 'first dormant'
                    if (Compare-Object $before (Get-Ids $proc)) {
                        throw "$mode created an OS worker while waiting at the first PC"
                    }
                    [IO.File]::WriteAllText("$state/resume-stage-two", '')
                    Read-Marker $proc 'second dormant'
                    $deadline = [Diagnostics.Stopwatch]::StartNew()
                    do {
                        $after = Get-Ids $proc
                        if ($mode -ne 'PE' -or ($after.Count -eq ($before.Count - 1) -and
                            !(Compare-Object $before $after | Where-Object SideIndicator -eq '=>'))) { break }
                        Start-Sleep -Milliseconds 1 # poll the OS inventory, not program ordering
                    } while ($deadline.Elapsed.TotalSeconds -lt 5)
                    if ($mode -eq 'PE' -and ($after.Count -ne ($before.Count - 1) -or
                        (Compare-Object $before $after | Where-Object SideIndicator -eq '=>'))) {
                        throw 'PE did not return the first-epoch OS worker while the second stayed channel-gated'
                    }
                    [IO.File]::WriteAllText("$state/resume-stage-three", '')
                    $got = Complete $proc
                    if ($got.Out -cne ("second released" + $lf) -or $got.Err.Length -ne 0) {
                        throw "$mode unexpected second release: $($got.Out) / $($got.Err)"
                    }
                    "$mode OS threads baseline -> second pending: $($before.Count) -> $($after.Count)."
                } finally { Stop-Child $proc }
                continue
            }
            if ($spec -eq 'chain_workers') {
                $state = [IO.Directory]::CreateDirectory("$work/$mode-chain-state").FullName
                $proc = Launch $app $arguments $state
                try {
                    Read-Marker $proc 'baseline'
                    $before = Get-Ids $proc
                    $inventory = @()
                    $gates = 'one', 'two', 'three'
                    foreach ($pc in 1..3) {
                        Read-Marker $proc "pc$pc dormant"
                        $deadline = [Diagnostics.Stopwatch]::StartNew()
                        do {
                            $after = Get-Ids $proc
                            $peReleased = $after.Count -eq ($before.Count - $pc + 1) -and
                                !(Compare-Object $before $after | Where-Object SideIndicator -eq '=>')
                            if ($mode -ne 'PE' -or $peReleased) { break }
                            Start-Sleep -Milliseconds 1 # process inventory only
                        } while ($deadline.Elapsed.TotalSeconds -lt 5)
                        if ($mode -eq 'PE' -and !$peReleased) {
                            throw "$mode PC $pc still owns an extra OS thread while its target is gated"
                        }
                        $inventory += $after.Count
                        [IO.File]::WriteAllText("$state/resume-stage-$($gates[$pc - 1])", '')
                    }
                    $got = Complete $proc
                    if ($got.Out -cne ("third released" + $lf) -or $got.Err.Length -ne 0) {
                        throw "$mode unexpected third release: $($got.Out) / $($got.Err)"
                    }
                    "$mode OS threads while independently gated at PC1, PC2, PC3: $($inventory -join ', ')."
                } finally { Stop-Child $proc }
                continue
            }
            if ($spec -in 'branch_workers', 'graph_workers', 'nested_workers', 'loop_workers', 'alternating_workers', 'scheduled_workers') {
                $graph = $spec -eq 'graph_workers'
                $nested = $spec -eq 'nested_workers'
                $loop = $spec -eq 'loop_workers'
                $alternate = $spec -eq 'alternating_workers'
                $scheduled = $spec -eq 'scheduled_workers'
                $orders = if ($nested -or $loop -or $alternate -or $scheduled) { 'true' } else { 'true', 'false' }
                foreach ($arm in $orders) {
                    $state = [IO.Directory]::CreateDirectory("$work/$mode-$spec-$arm").FullName
                    $prefix = if ($graph) { 'graph' } elseif ($nested) { 'nested' } elseif ($loop) { 'loop' } elseif ($alternate) { 'alternating' } elseif ($scheduled) { 'scheduled' } else { 'branch' }
                    $falseFlag = if ($graph) { 'graph-right-first' } else { 'branch-take-false' }
                    if ($arm -eq 'false') { [IO.File]::WriteAllText("$state/$falseFlag", '') }
                    $proc = Launch $app $arguments $state
                    try {
                        Read-Marker $proc "$prefix baseline"
                        $before = Get-Ids $proc
                        $minimum = if ($loop) { 4 } else { 5 }
                        if ($before.Count -lt $minimum) { throw "$mode did not start all controlled gate targets" }
                        [IO.File]::WriteAllText("$state/$prefix-release-first", '')
                        $inventory = @($before.Count)
                        if ($graph) {
                            $firstArm = if ($arm -eq 'true') { 'left' } else { 'right' }
                            $secondArm = if ($arm -eq 'true') { 'right' } else { 'left' }
                            $markers = 'first choice committed', 'second choice committed', "second $secondArm completed"
                            $gates = 'chosen', 'other', 'final'
                        } elseif ($nested) {
                            $markers = 'outer condition committed', 'inner condition committed', 'inner arm completed'
                            $gates = 'outer', 'inner', 'merge'
                        } elseif ($loop) {
                            $markers = 'loop target pending', '1'
                            $gates = 'step', 'final'
                        } elseif ($alternate) {
                            $markers = 'even target pending', 'odd target pending', 'alternating exit pending'
                            $gates = 'even', 'odd', 'final'
                        } elseif ($scheduled) {
                            $markers = 'scheduled alternate pending', 'scheduled primary pending', 'scheduled exit pending'
                            $gates = 'alternate', 'primary', 'final'
                        } else {
                            $markers = 'choice committed', "$arm arm completed"
                            $gates = 'selected', 'final'
                        }
                        foreach ($epoch in 1..$gates.Count) {
                            if ($graph -and $epoch -eq 2) { Read-Marker $proc "first $firstArm completed" }
                            if ($loop -and $epoch -eq 2) {
                                Read-Marker $proc '0'
                                Read-Marker $proc '10'
                            }
                            if ($alternate -and $epoch -eq 2) { Read-Marker $proc '-10' }
                            if ($alternate -and $epoch -eq 3) {
                                foreach ($result in '11', '-12', '13') { Read-Marker $proc $result }
                            }
                            if ($scheduled -and $epoch -eq 2) {
                                foreach ($result in '-10', '-11') { Read-Marker $proc $result }
                            }
                            if ($scheduled -and $epoch -eq 3) {
                                foreach ($result in '12', '13') { Read-Marker $proc $result }
                            }
                            Read-Marker $proc $markers[$epoch - 1]
                            $deadline = [Diagnostics.Stopwatch]::StartNew()
                            do {
                                $after = Get-Ids $proc
                                $peReleased = $after.Count -eq ($before.Count - $epoch) -and
                                    !(Compare-Object $before $after | Where-Object SideIndicator -eq '=>')
                                if ($mode -ne 'PE' -or $peReleased) { break }
                                Start-Sleep -Milliseconds 1 # OS inventory only; the Wang targets remain gated
                            } while ($deadline.Elapsed.TotalSeconds -lt 5)
                            if ($mode -eq 'PE' -and !$peReleased) {
                                throw "$mode $arm stage $epoch still has an extra OS worker"
                            }
                            $inventory += $after.Count
                            [IO.File]::WriteAllText("$state/$prefix-release-$($gates[$epoch - 1])", '')
                        }
                        if ($scheduled) {
                            Read-Marker $proc 'scheduled converged'
                            Read-Marker $proc 'scheduled alternate pending'
                            # Baseline holds main, four gated targets, and any
                            # host-injected threads. After the four gates and
                            # the parked resumable retire, only main, the
                            # injected set, and the new gated target remain.
                            $expectedScoped = $before.Count - 3
                            $deadline = [Diagnostics.Stopwatch]::StartNew()
                            do {
                                $scoped = Get-Ids $proc
                                if ($mode -ne 'PE' -or $scoped.Count -eq $expectedScoped) { break }
                                Start-Sleep -Milliseconds 1 # only main, host threads and the explicitly gated target remain
                            } while ($deadline.Elapsed.TotalSeconds -lt 5)
                            if ($mode -eq 'PE' -and $scoped.Count -ne $expectedScoped) { throw "PE inherited wait kept a worker: expected=$expectedScoped scoped=$($scoped.Count) baseline=$($before.Count) inventory=$($inventory -join ',')" }
                            $inventory += $scoped.Count
                            [IO.File]::WriteAllText("$state/$prefix-release-scope", '')
                        }
                        $got = Complete $proc
                        $terminal = if ($graph) { 'graph converged' } elseif ($nested) { 'nested converged' } elseif ($loop) { 'loop converged' } elseif ($alternate) { 'alternating converged' } elseif ($scheduled) { 'scheduled inherited cancel drained' } else { 'branch convergence completed' }
                        if ($got.Out -cne ($terminal + $lf) -or $got.Err.Length -ne 0) {
                            throw "$mode $spec $arm output after convergence: $($got.Out) / $($got.Err)"
                        }
                        "$mode $spec $arm actual OS threads at entry and each dormant stage: $($inventory -join ', ')."
                    } finally { Stop-Child $proc }
                }
                continue
            }
            $want = switch ($spec) {
                'scope' { @{ Out = "parent drained child`nparent woke dormant child`ntoken woke dormant child`nfailure propagated without cancelling sibling`nancestor join delivered false`nmain-return before scope`nscope drained nested frame`n"; Err = "wang: task panic: nested-resumable-fault`n" } }
                'branch' { @{ Out = "choice evaluated once`ntrue arm`nconverged once`nchoice evaluated once`nfalse arm`nconverged once`nchoice evaluated once`nchoice evaluated once`nbranch ownership clean`n"; Err = "wang: task panic: arm fault`nwang: task panic: condition fault`n" } }
                'graph' { @{ Out = "10`n11`n20`n22`n82`n10`n12`n20`n21`n128`n10`n11`n20`nmulti-branch graph clean`n"; Err = "wang: task panic: second predicate fault`n" } }
                'nested_graph' { @{ Out = "10`n20`n1105`n5`n105`n5`n10`n20`n2107`n7`n107`n7`n10`n14`n11`n10`n20`n10`n20`nnested lexical graph clean`n"; Err = "wang: task panic: nested condition fault`nwang: task panic: nested arm fault`n" } }
                'counted_loop' { @{ Out = "enter counted range`n0`n1`n2`n3`n4`n5`n6`n7`n41`nenter counted range`n0`n1`n2`ncounted graph clean`n"; Err = "wang: task panic: counted iteration fault`n" } }
                'guarded_break' { @{ Out = "0`n100`n1`n101`n2`n902`n0`n100`n1`n101`n2`n102`n3`n103`n908`n0`n906`n0`n100`n1`nguarded break clean`n"; Err = "wang: task panic: break guard fault`n" } }
                'accumulator' { @{ Out = "0`n4`n1`n10`n0`n4`n1`n14`n2`n24`n3`n34`n34`n0`n4`naccumulator clean`n"; Err = "wang: task panic: division by zero`n" } }
                'branch_scope_race' { @{ Out = "100 conditional scope races`n"; Err = '' } }
                'scope_race' { @{ Out = "100 scoped cancellation races`n"; Err = '' } }
                'chain' { @{ Out = "three resumed once`nall spill epochs clean`n"; Err = ("wang: task panic: division by zero`n" * 2) } }
                'sequence_limit' { @{ Out = "0`n1`n2`n3`n4`n5`n6`n39`n"; Err = '' } }
                'two_joins' { @{ Out = "21`n41`n21`n-41`n-21`n-1`n21`n41`ntwo-joins-clean`nmain-return`nsecond-drained`n"; Err = "wang: task panic: division by zero`nwang: task panic: division by zero`n" } }
                'two_race' { @{ Out = "100 second deliveries`n"; Err = '' } }
                'join' { @{ Out = "42`n5`n5`n3`n7`n13`nresumed-and-clean`n"; Err = "wang: task panic: resumable-target-failure`nwang: task panic: division by zero`n" } }
                'race' { @{ Out = "100 single deliveries`n"; Err = '' } }
                'limit_drain' { @{ Out = "main-return`n42`n"; Err = '' } }
            }
            $count = if ($spec -in 'race', 'two_race', 'scope_race', 'branch_scope_race') { $Rounds } else { 1 }
            for ($i = 0; $i -lt $count; $i++) {
                $proc = Launch $app $arguments $work
                try {
                    $got = Complete $proc
                    if ($got.Out -cne $want.Out -or $got.Err -cne $want.Err) {
                        throw "$mode $spec output mismatch: $($got.Out) / $($got.Err)"
                    }
                } finally { Stop-Child $proc }
            }
        }
        if ($Fixtures) {
            "$($mode): focused resumable fixtures passed: $($selected -join ', ')."
        } else {
            "$($mode): exact readiness, cancellation, trap, admission, and process drain; $($Rounds * 100) single-epoch, second-epoch, scoped, and conditional scoped readiness/cancel races each."
        }
    }
} finally {
    $env:WANG_AOT_CC = $previous
}
