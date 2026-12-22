#requires -Version 7.5
# Compare default Cranelift output with the interpreter in separate working folders.
param([string]$Wang = "$PSScriptRoot/../target/release/wang.exe")
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/particle-replay-checkpoints.ps1"
$cli = (Get-Item -LiteralPath $Wang).FullName
$root = Split-Path $PSScriptRoot
$work = [IO.Directory]::CreateDirectory("$root/build/aot-parity/$([guid]::NewGuid().ToString('N'))").FullName
function Snapshot([string]$Folder,[string]$Exe,[string[]]$Arguments,[switch]$RecordExit) {
    if ($RecordExit) { $PSNativeCommandUseErrorActionPreference = $false }
    [void][IO.Directory]::CreateDirectory($Folder)
    Push-Location $Folder
    try {
        & $Exe @Arguments >stdout 2>stderr
        if ($RecordExit) { return $LASTEXITCODE }
        if ($LASTEXITCODE) { throw "Exit $LASTEXITCODE (see $Folder/stderr)" }
    } finally { Pop-Location }
}
function Lines($File) {
    return @([IO.File]::ReadAllLines($File) -replace '^\d{4}-\d\d-\d\dT\S+ ','') -join [char]10
}
$scoped = @{
    'scoped-fallible' = @{
        file = 'crates/wang-cli/tests/support/FalliblePanic.wang'
        stdout = 'before-panic','false','true','false','true','main-survived'
        stderr = 'wang: task panic: scoped-ä-失败'
    }
    'scoped-call-cancel' = @{
        file = 'crates/wang-cli/tests/support/TakeCallCancel.wang'
        stdout = 'true','false','false','true','true','main-survived'
        stderr = @()
    }
    'scoped-join-boundary' = @{
        file = 'crates/wang-cli/tests/support/TaskJoinBoundary.wang'
        stdout = 'false','true','false','true'
        stderr = @()
    }
    'scoped-index' = @{
        file = 'tests/IndexTaskTraps.test.wang'
        stdout = 'parent completed'
        stderr = @('wang: task panic: array index out of bounds') * 4 +
            'wang: task panic: byte[] index out of bounds','wang: task panic: memview index out of bounds'
    }
    'scoped-numeric' = @{
        file = 'tests/NumericTaskTraps.test.wang'
        stdout = 'parent completed'
        stderr = 'wang: task panic: division by zero','wang: task panic: division by zero','wang: task panic: cannot compare NaN'
    }
}
$sampleSourcePaths = @{
    'typed-operators.test' = 'tests/TypedOperators.test.wang'
    'float-remainder.test' = 'tests/FloatRemainder.test.wang'
    'async' = 'examples/Async.wang'
    'particle_replay' = 'examples/ParticleReplay.wang'
    'integer-boundaries.test' = 'tests/IntegerBoundaries.test.wang'
    'call-arguments.test' = 'tests/CallArguments.test.wang'
    'nested-field.test' = 'tests/NestedField.test.wang'
    'match-expressions.test' = 'tests/MatchExpressions.test.wang'
    'hello' = 'examples/Hello.wang'
    'soa' = 'examples/Soa.wang'
    'value_layout' = 'examples/ValueLayout.wang'
    'task_scope' = 'examples/TaskScope.wang'
    'class' = 'examples/Class.wang'
    'enum_state' = 'examples/EnumState.wang'
    'dispatch_match' = 'examples/DispatchMatch.wang'
    'reflection_schema' = 'examples/ReflectionSchema.wang'
    'tour' = 'examples/Tour.wang'
    'memory' = 'examples/MemoryModel.wang'
    'interface' = 'examples/Interface.wang'
    'linq' = 'examples/Linq.wang'
    'logging' = 'examples/Logging.wang'
    'coroutine' = 'examples/Coroutine.wang'
}
$samples = 'typed-operators.test','float-remainder.test','async','particle_replay','integer-boundaries.test','call-arguments.test','nested-field.test','match-expressions.test','hello','soa','value_layout','task_scope','class','enum_state','dispatch_match','reflection_schema','tour','memory','interface','linq','logging','coroutine','scoped-fallible','scoped-call-cancel','scoped-join-boundary','scoped-numeric','scoped-index'
foreach ($name in $samples) {
    $contract = $scoped[$name]
    $relativeSource = if ($contract) { $contract.file } else { $sampleSourcePaths[$name] }
    if (!$relativeSource) { throw "Missing source path for existing AOT parity role: $name" }
    $file = "$root/$relativeSource"
    $out = "$work/$name"
    $particle = $name -ceq 'particle_replay'
    $vmExit = Snapshot "$out/vm" $cli @('run',$file) -RecordExit:$particle
    $build = @('build', $file, '-o', "$out/bin")
    if ($contract) { $build += '--no-plugins' }
    & $cli @build >"$out/compile.log"
    if ($LASTEXITCODE) { throw "Compilation failed: $file" }
    if ($contract) {
        $pack = Get-Content -LiteralPath "$out/bin/wang.pack.json" -Raw | ConvertFrom-Json
        if ($pack.target -cne 'bin-aot') { throw "Scoped task sample did not produce strict native output: $name" }
    }
    $exe = if ($IsWindows) {
        Get-ChildItem -LiteralPath "$out/bin" -Filter '*.exe' -File
    } else {
        Get-ChildItem -LiteralPath "$out/bin" -File | Where-Object {
            $_.UnixFileMode -band [IO.UnixFileMode]::UserExecute -and $_.Extension -ne '.json'
        }
    }
    $exe = @($exe)
    if ($exe.Count -ne 1) { throw "Expected one native executable: $out/bin" }
    $nativeExit = Snapshot "$out/aot" $exe[0].FullName @() -RecordExit:$particle
    foreach ($channel in 'stdout','stderr') {
        $a="$out/vm/$channel"
        $b="$out/aot/$channel"
        if ($particle -and $channel -eq 'stdout') {
            Assert-ParticleReplayCheckpoints $a $b
            if ($vmExit -or $nativeExit) {
                throw "Particle replay failed after its checkpoints: VM exit $vmExit; native exit $nativeExit ($out)"
            }
        } elseif ($name -eq 'coroutine' -and $channel -eq 'stdout') {
            $left=[IO.File]::ReadAllLines($a)
            $right=[IO.File]::ReadAllLines($b)
            if (($left | Sort-Object) -join '|' -cne (($right | Sort-Object) -join '|')) { throw "Coroutine event mismatch: $out" }
            foreach ($prefix in 'worker 1','worker 2','main') {
                $events=@($left -like "$prefix*")
                if (!$events.Count -or ($events -join '|') -cne (($right -like "$prefix*") -join '|')) { throw "Order mismatch: $prefix" }
            }
        } elseif ($name -eq 'logging') {
            if ((Lines $a) -cne (Lines $b)) { throw "Logging mismatch: $channel" }
        } elseif ((Get-FileHash $a).Hash -ne (Get-FileHash $b).Hash) { throw "Mismatch: $name/$channel ($out)" }
    }
    if ($contract) {
        if ((Lines "$out/vm/stdout") -cne ($contract.stdout -join [char]10) -or
            (Lines "$out/vm/stderr") -cne ($contract.stderr -join [char]10)) {
            throw "Unexpected task outcome, diagnostic or continuation: $name ($out)"
        }
    }
    if ($particle) {
        $frames = [IO.File]::ReadAllLines("$out/vm/stdout")
        if ($frames[0] -cne '1:6672:-8769' -or $frames[-1] -cne '10000:1106562:-868683') {
            throw "Unexpected particle replay: $out"
        }
    }
    if ($name -eq 'typed-operators.test' -and (Lines "$out/vm/stdout") -cne '18446744073709551615') {
        throw "Unexpected uint64 display: $out"
    }
    if ($name -eq 'logging' -and (Lines "$out/vm/build/logs/app.log") -cne (Lines "$out/aot/build/logs/app.log")) { throw 'Log file mismatch' }
    "$name ok"
}
# Worker order and IDs vary, but no detached work may vanish on main return.
$out = "$work/mn"
& $cli build "$root/examples/Mn.wang" --no-plugins -o "$out/bin"
if ($LASTEXITCODE) { throw 'Compilation failed: mn' }
$program = if ($IsWindows) { "$out/bin/Mn.exe" } else { "$out/bin/Mn" }
Snapshot "$out/aot" $program @()
$lines = [IO.File]::ReadAllLines("$out/aot/stdout")
$ids = foreach ($line in $lines) {
    if ($line -cmatch '^worker (\d+) thread=([1-9]\d*)$') { [int]$Matches[1] }
    elseif ($line -cne 'main end') { throw "Unexpected worker output: $line" }
}
if ($lines.Count -ne 33 -or (($ids | Sort-Object) -join ',') -cne ((0..31) -join ',')) {
    throw "Missing or duplicated workers: $out"
}
"AOT consistency: $($samples.Count) samples and 32 workers passed; $work"
