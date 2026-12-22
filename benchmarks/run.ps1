# Wang AOT (no plugins) vs Go benchmark runner — time, memory, concurrency scaling, packaging.
#
# One command from the repo root:
#   pwsh benchmarks\run.ps1
#
# Tables printed:
#   A. Workload time (median ms, min-max)
#   B. Workload peak RSS (MB, max over runs)
#   C. Concurrency scaling at P = 2 / 4 / 8 / 16 workers
#   D. Packaging: build-bin by module count, check cold/warm/touched, test -j
#
# Each program does one in-process warm-up round before its timed round. The
# interpreter column runs a scaled-down generated copy and is NOT per-iteration
# comparable to AOT/Go. Unsupported native features are marked [unsupported: ...];
# no interpreter number is substituted into an AOT cell. wasm is excluded.

param(
    [string]$Wang = "",
    [string]$Go = "go",
    [int]$Runs = 5,
    [int]$BuildRuns = 3,
    [switch]$SkipInterpreter,
    [switch]$InterpreterOnly
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
if (-not $Wang) {
    $Wang = if ($IsWindows) { ".\target\release\wang.exe" } else { "./target/release/wang" }
}
$exeSuffix = if ($IsWindows) { ".exe" } else { "" }

if (-not (Test-Path -LiteralPath $Wang)) {
    throw "Wang CLI not found: $Wang (build first: cargo build --release)"
}

# ---- helpers -----------------------------------------------------------------

function Get-Stats([double[]]$Values) {
    if ($Values.Count -eq 0) { return $null }
    $sorted = @($Values | Sort-Object)
    $mid = [int][math]::Floor($sorted.Count / 2)
    return [pscustomobject]@{ Min = $sorted[0]; Median = $sorted[$mid]; Max = $sorted[-1] }
}

$runDir = Join-Path $root "build/bench-run"
New-Item -ItemType Directory -Force $runDir | Out-Null
$script:runSeq = 0

function Invoke-Proc {
    param([string]$Exe, [string[]]$ArgList)
    $script:runSeq += 1
    $outFile = Join-Path $runDir "run-$script:runSeq.out"
    $errFile = "$outFile.err"
    $p = Start-Process -FilePath $Exe -ArgumentList $ArgList -PassThru -NoNewWindow `
        -RedirectStandardOutput $outFile -RedirectStandardError $errFile
    # PeakWorkingSet64 is not populated after exit on this host, so poll
    # WorkingSet64 at ~1 ms and keep the maximum. Very short processes can
    # still be underreported if they finish before the first sample.
    $maxWs = [int64]0
    while (-not $p.HasExited) {
        try {
            $g = Get-Process -Id $p.Id -ErrorAction Stop
            if ($g.WorkingSet64 -gt $maxWs) { $maxWs = [int64]$g.WorkingSet64 }
        } catch { }
        Start-Sleep -Milliseconds 1
    }
    $p.WaitForExit()
    $out = if (Test-Path $outFile) { Get-Content $outFile -Raw } else { "" }
    $ms = $null
    if ($out -match "ms=(\d+)") { $ms = [double]$matches[1] }
    return [pscustomobject]@{ Ms = $ms; RssBytes = $maxWs; Out = $out; Code = $p.ExitCode }
}

function New-ScaledCopy {
    param([string]$Src, [string]$Dst, [string]$Token, [int64]$Value)
    $text = Get-Content -LiteralPath $Src -Raw
    $pattern = 'var ' + $Token + ': int64 = \d+;'
    $repl = 'var ' + $Token + ': int64 = ' + $Value + ';'
    $scaled = $text -replace $pattern, $repl
    Set-Content -LiteralPath $Dst -Value $scaled -NoNewline
}

function Format-Stats($s) {
    if ($null -eq $s) { return "—" }
    return "{0:N1} ({1:N1}–{2:N1})" -f $s.Median, $s.Min, $s.Max
}

function MB([int64]$Bytes) { [math]::Round($Bytes / 1MB, 2) }

# ---- machine info ------------------------------------------------------------

if ($IsWindows) {
    $os = (Get-CimInstance Win32_OperatingSystem).Caption
    $cpu = Get-CimInstance Win32_Processor
    $mem = Get-CimInstance Win32_PhysicalMemory
    $memGB = [math]::Round(($mem | Measure-Object Capacity -Sum).Sum / 1GB, 2)
    $cpuLabel = "$($cpu.Name.Trim()) ($($cpu.NumberOfCores)C / $($cpu.NumberOfLogicalProcessors)T)"
    $ramLabel = "$($mem.Count) sticks, $memGB GB"
} elseif ($IsMacOS) {
    $os = (sw_vers -productName) + " " + (sw_vers -productVersion) + " (" + (uname -m) + ")"
    $cpuLabel = (sysctl -n machdep.cpu.brand_string 2>$null)
    if (-not $cpuLabel) { $cpuLabel = uname -m }
    $cores = (sysctl -n hw.ncpu 2>$null)
    $cpuLabel = "$cpuLabel ($cores logical)"
    $bytes = [int64](sysctl -n hw.memsize 2>$null)
    $ramLabel = "{0:N2} GB" -f ($bytes / 1GB)
} else {
    $os = (uname -sr)
    $model = ""
    if (Test-Path /proc/cpuinfo) {
        $model = (Select-String -Path /proc/cpuinfo -Pattern '^model name\s*:\s*(.+)$' | Select-Object -First 1).Matches.Groups[1].Value
    }
    if (-not $model) { $model = uname -m }
    $cores = (nproc 2>$null)
    if (-not $cores) { $cores = (nproc) }
    $cpuLabel = "$model ($cores logical)"
    $kb = 0
    if (Test-Path /proc/meminfo) {
        $line = Select-String -Path /proc/meminfo -Pattern '^MemTotal:\s*(\d+)' | Select-Object -First 1
        if ($line) { $kb = [int64]$line.Matches.Groups[1].Value }
    }
    $ramLabel = "{0:N2} GB" -f (($kb * 1024) / 1GB)
}
$wangVersion = (& $Wang version 2>&1 | Out-String).Trim()
$goVersion = (& $Go version 2>&1 | Out-String).Trim()
$cargoVersion = (cargo --version 2>&1 | Out-String).Trim()
$rustcVersion = (rustc --version 2>&1 | Out-String).Trim()

Write-Host "## Machine"
Write-Host "- OS: $os"
Write-Host "- CPU: $cpuLabel"
Write-Host "- RAM: $ramLabel"
Write-Host "- Wang: $wangVersion"
Write-Host "- toolchain: $cargoVersion; $rustcVersion"
Write-Host "- Go: $goVersion"
Write-Host '- Build mode: Wang CLI release; AOT `build-bin --backend native --no-plugins`; Go `-trimpath -ldflags "-s -w"`'
Write-Host "- Runs per workload: $Runs (one in-process warm-up before the timed round)"
Write-Host ""

$goBinDir = Join-Path $root "benchmarks/go/bin"
$aotRoot = Join-Path $root "build/bench-aot"
$scaleDir = Join-Path $root "build/bench-scale"
New-Item -ItemType Directory -Force $goBinDir, $aotRoot, $scaleDir | Out-Null

# Key, Wang source, Go source, default n, interpreter-scaled n, label.
$workloads = @(
    @{ Key = "compute";     Wang = "Compute.wang";     Go = "compute.go";     DefaultN = 100000000; InterpN = 10000000;  Label = "integer/float loop, accumulate + modulo" },
    @{ Key = "strings";     Wang = "Strings.wang";     Go = "strings.go";     DefaultN = 100000;    InterpN = 10000;      Label = "string concat + interpolation (naive)" },
    @{ Key = "collections"; Wang = "Collections.wang"; Go = "collections.go"; DefaultN = 1000000;   InterpN = 100000;     Label = "List/Map insert + lookup" },
    @{ Key = "recursion";   Wang = "Recursion.wang";   Go = "recursion.go";   DefaultN = 30;        InterpN = 30;         Label = "recursive fib(30), call density" },
    @{ Key = "concurrency";  Wang = "Concurrency.wang";  Go = "concurrency.go";  DefaultN = 100000;   InterpN = 10000;      Label = "channel round trips, one echo task" },
    @{ Key = "json_rt";      Wang = "JsonRt.wang";      Go = "json_rt.go";      DefaultN = 10000;    InterpN = 1000;       Label = "JSON marshal/parse round trip" },
    @{ Key = "alloc";        Wang = "Alloc.wang";        Go = "alloc.go";        DefaultN = 200000;   InterpN = 20000;      Label = "alloc churn: short-lived string/List/Map" }
)

$results = @()

foreach ($w in $workloads) {
    $key = $w.Key
    $wangSrc = Join-Path $root "benchmarks/wang/$($w.Wang)"
    $goSrc = Join-Path $root "benchmarks/go/$($w.Go)"
    $goExe = Join-Path $goBinDir "$key$exeSuffix"
    $aotExe = ""

    $goMs = @(); $goRss = @()
    $aotMs = @(); $aotRss = @()
    $aotStatus = "skipped"; $aotReason = ""

    if (-not $InterpreterOnly) {
        & $Go build -trimpath -ldflags "-s -w" -o $goExe $goSrc
        if ($LASTEXITCODE -ne 0) { throw "go build failed: $key" }
        for ($i = 0; $i -lt $Runs; $i++) {
            $r = Invoke-Proc $goExe @()
            if ($null -ne $r.Ms) { $goMs += $r.Ms; $goRss += $r.RssBytes } else { Write-Host "WARN: $key Go no ms: $($r.Out)" }
        }

        $aotDir = Join-Path $aotRoot $key
        $aotExe = Join-Path $aotDir "$([IO.Path]::GetFileNameWithoutExtension($wangSrc))$exeSuffix"
        $buildOut = (& $Wang build-bin $wangSrc -o $aotDir --backend native --no-plugins 2>&1 | Out-String)
        if ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $aotExe)) {
            $aotStatus = "ok"
            for ($i = 0; $i -lt $Runs; $i++) {
                $r = Invoke-Proc $aotExe @()
                if ($null -ne $r.Ms) { $aotMs += $r.Ms; $aotRss += $r.RssBytes }
            }
        } else {
            $aotStatus = "unsupported"
            $reasonLine = ($buildOut -split "`n" | Where-Object { $_ -match "AOT|unsupported|failed" } | Select-Object -First 1)
            $aotReason = if ($reasonLine) { $reasonLine.Trim() } else { $buildOut.Trim() }
        }
    }

    $interpMs = @(); $interpRss = @()
    if (-not $SkipInterpreter) {
        if ($w.InterpN -eq $w.DefaultN) {
            $interpSrc = $wangSrc
        } else {
            $interpSrc = Join-Path $scaleDir "$key.wang"
            New-ScaledCopy $wangSrc $interpSrc "n" $w.InterpN
        }
        for ($i = 0; $i -lt $Runs; $i++) {
            $r = Invoke-Proc $Wang @("run", $interpSrc)
            if ($null -ne $r.Ms) { $interpMs += $r.Ms; $interpRss += $r.RssBytes }
        }
    }

    $results += [pscustomobject]@{
        Key = $key; Label = $w.Label; DefaultN = $w.DefaultN; InterpN = $w.InterpN
        GoStats = (Get-Stats $goMs); GoRss = ($goRss | Measure-Object -Maximum).Maximum
        AotStatus = $aotStatus; AotReason = $aotReason
        AotStats = (Get-Stats $aotMs); AotRss = ($aotRss | Measure-Object -Maximum).Maximum
        InterpStats = (Get-Stats $interpMs); InterpRss = ($interpRss | Measure-Object -Maximum).Maximum
        GoSizeMB = if ($goExe -and (Test-Path $goExe)) { MB (Get-Item $goExe).Length } else { 0 }
        AotSizeMB = if ($aotExe -and (Test-Path $aotExe)) { MB (Get-Item $aotExe).Length } else { $null }
    }
}

# ---- Table A: time -----------------------------------------------------------

Write-Host "## Table A. Workload time (ms, median of $Runs; range = min–max)"
Write-Host ""
Write-Host "| Workload | n (AOT/Go) | Go median ms | Wang AOT median ms | AOT/Go | Wang interpreter median ms (scaled n) |"
Write-Host "|---|---:|---:|---:|---:|---:|"
foreach ($r in $results) {
    $goMs = Format-Stats $r.GoStats
    if ($r.AotStatus -eq "ok") {
        $aotMs = Format-Stats $r.AotStats
        $ratio = "—"
        if ($null -ne $r.AotStats -and $null -ne $r.GoStats -and $r.GoStats.Median -gt 0) {
            $ratio = "{0:N2}×" -f ($r.AotStats.Median / $r.GoStats.Median)
        }
    } else { $aotMs = "[unsupported]"; $ratio = "—" }
    $interpMs = if ($SkipInterpreter) { "—" } elseif ($null -ne $r.InterpStats) { "{0:N1} (n={1})" -f $r.InterpStats.Median, $r.InterpN } else { "—" }
    Write-Host ("| {0} | {1} | {2} | {3} | {4} | {5} |" -f $r.Label, $r.DefaultN, $goMs, $aotMs, $ratio, $interpMs)
}
Write-Host ""

# ---- Table B: memory ----------------------------------------------------------

Write-Host "## Table B. Peak RSS (MB, max over $Runs runs)"
Write-Host ""
Write-Host "| Workload | Go peak MB | Wang AOT peak MB | Wang interpreter peak MB (scaled n) | Binary size AOT / Go |"
Write-Host "|---|---:|---:|---:|---:|"
foreach ($r in $results) {
    $goRss = if ($null -ne $r.GoRss) { "{0:N2}" -f (MB $r.GoRss) } else { "—" }
    $aotRss = if ($r.AotStatus -eq "ok" -and $null -ne $r.AotRss) { "{0:N2}" -f (MB $r.AotRss) } else { "[unsupported]" }
    $interpRss = if ($SkipInterpreter -or $null -eq $r.InterpRss) { "—" } else { "{0:N2} (n={1})" -f (MB $r.InterpRss), $r.InterpN }
    $sizes = if ($null -ne $r.AotSizeMB) { "{0:N2} / {1:N2}" -f $r.AotSizeMB, $r.GoSizeMB } else { "— / {0:N2}" -f $r.GoSizeMB }
    Write-Host ("| {0} | {1} | {2} | {3} | {4} |" -f $r.Label, $goRss, $aotRss, $interpRss, $sizes)
}
Write-Host ""

# ---- Table C: concurrency scaling --------------------------------------------

if (-not $InterpreterOnly) {
$levels = @(2, 4, 8, 16)
$M = 5000
$concGoSrc = Join-Path $root "benchmarks/go/concurrency_p.go"
$concWangSrc = Join-Path $root "benchmarks/wang/ConcurrencyP.wang"
$concGoExe = Join-Path $goBinDir "concurrency_p$exeSuffix"
& $Go build -trimpath -ldflags "-s -w" -o $concGoExe $concGoSrc
if ($LASTEXITCODE -ne 0) { throw "go build failed: concurrency_p" }

Write-Host "## Table C. Concurrency scaling (P shared-channel workers, M=$M messages/worker)"
Write-Host ""
Write-Host "| P | total msgs | Go median ms | Go msg/s | Go µs/msg | Wang AOT median ms | AOT msg/s | AOT µs/msg | AOT/Go |"
Write-Host "|---:|---:|---:|---:|---:|---:|---:|---:|---:|"

foreach ($p in $levels) {
    $total = $p * $M
    $goMsVals = @()
    for ($i = 0; $i -lt $Runs; $i++) {
        $r = Invoke-Proc $concGoExe @("$p", "$M")
        if ($null -ne $r.Ms) { $goMsVals += $r.Ms }
    }
    $goSt = Get-Stats $goMsVals

    $aotDir = Join-Path $aotRoot "conc_p_$p"
    $srcCopy = Join-Path $scaleDir "conc_p_$p.wang"
    $stem = [IO.Path]::GetFileNameWithoutExtension($srcCopy)
    $aotExe = Join-Path $aotDir "$stem$exeSuffix"
    $aotMsVals = @(); $aotNote = ""
    New-ScaledCopy $concWangSrc $srcCopy "P" $p
    $buildOut = (& $Wang build-bin $srcCopy -o $aotDir --backend native --no-plugins 2>&1 | Out-String)
    if ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $aotExe)) {
        for ($i = 0; $i -lt $Runs; $i++) {
            $r = Invoke-Proc $aotExe @()
            if ($null -ne $r.Ms) { $aotMsVals += $r.Ms }
        }
    } else {
        $reasonLine = ($buildOut -split "`n" | Where-Object { $_ -match "AOT|unsupported|failed" } | Select-Object -First 1)
        $aotNote = if ($reasonLine) { $reasonLine.Trim() } else { $buildOut.Trim() }
    }
    $aotSt = Get-Stats $aotMsVals

    $goTput = if ($goSt -and $goSt.Median -gt 0) { [math]::Round($total / $goSt.Median * 1000) } else { 0 }
    $goLat = if ($goSt -and $goSt.Median -gt 0) { [math]::Round($goSt.Median * 1000 / $total, 1) } else { 0 }
    if ($aotSt) {
        $aotTput = [math]::Round($total / $aotSt.Median * 1000)
        $aotLat = [math]::Round($aotSt.Median * 1000 / $total, 1)
        $ratio = "{0:N2}×" -f ($aotSt.Median / $goSt.Median)
        $aotMs = "{0:N1} ({1:N1}–{2:N1})" -f $aotSt.Median, $aotSt.Min, $aotSt.Max
    } else {
        $aotTput = 0; $aotLat = 0; $ratio = "—"; $aotMs = "[unsupported]"
    }
    Write-Host ("| {0} | {1} | {2} | {3:N0} | {4:N1} | {5} | {6:N0} | {7:N1} | {8} |" -f `
        $p, $total, (Format-Stats $goSt), $goTput, $goLat, $aotMs, $aotTput, $aotLat, $ratio)
    if ($aotNote) { Write-Host "  - AOT note (P=$p): $aotNote" }
}
Write-Host ""
}

# ---- Table D: packaging / check / test --------------------------------------

if (-not $InterpreterOnly) {
Write-Host "## Table D. Packaging, check and test performance"
Write-Host ""

# D1: build-bin native by module count
Write-Host ('### D1. `build-bin --backend native --no-plugins` wall time by module count (median of {0})' -f $BuildRuns)
Write-Host ""
Write-Host "| Modules | CLI wall ms (median) | min–max ms |"
Write-Host "|---:|---:|---:|"
foreach ($count in 1, 10, 50) {
    $proj = Join-Path $root "benchmarks/projects/m$count/Main.wang"
    $vals = @()
    for ($i = 0; $i -lt $BuildRuns; $i++) {
        $dir = Join-Path $root "build/bench-proj/m$count"
        $t = Measure-Command { & $Wang build-bin $proj -o $dir --backend native --no-plugins 2>&1 | Out-Null }
        $vals += $t.TotalMilliseconds
    }
    $st = Get-Stats $vals
    Write-Host ("| {0} | {1:N1} | {2:N1}–{3:N1} |" -f $count, $st.Median, $st.Min, $st.Max)
}
Write-Host ""

# D2: check cold / warm / touched (m10 copy)
Write-Host '### D2. `wang check` cold vs warm vs touched (10-module project)'
Write-Host ""
$checkSrc = Join-Path $root "benchmarks/projects/m10/Main.wang"
$checkCopyDir = Join-Path $root "build/bench-check/m10"
Copy-Item -Recurse -Force (Join-Path $root "benchmarks/projects/m10") $checkCopyDir
$checkCopy = Join-Path $checkCopyDir "Main.wang"
$cold = (Measure-Command { & $Wang check $checkCopy 2>&1 | Out-Null }).TotalMilliseconds
$warm = (Measure-Command { & $Wang check $checkCopy 2>&1 | Out-Null }).TotalMilliseconds
$touchFile = Join-Path $checkCopyDir "Mod05.wang"
Add-Content -LiteralPath $touchFile -Value "// touch"
$touched = (Measure-Command { & $Wang check $checkCopy 2>&1 | Out-Null }).TotalMilliseconds
Write-Host "| Run | ms |"
Write-Host "|---|---:|"
Write-Host ("| cold (first parse) | {0:N1} |" -f $cold)
Write-Host ("| warm (no source change) | {0:N1} |" -f $warm)
Write-Host ("| touched (one module appended a comment) | {0:N1} |" -f $touched)
Write-Host ""
Write-Host '- `[blocked: no incremental parse/check cache]` — the loader re-parses every module on each `wang check`; the warm/touched rows do not reuse a prior AST or type-check result. A module-level mtime/hash cache (or persistent build cache) is the prerequisite for incremental checking.'
Write-Host ""

# D3: test -j
Write-Host '### D3. `wang test` parallelism (examples/Tests.test.wang, 14 tests)'
Write-Host ""
Write-Host "| -j | wall ms |"
Write-Host "|---:|---:|"
foreach ($j in 1, 4, 8) {
    $t = Measure-Command { & $Wang test (Join-Path $root "examples/Tests.test.wang") -j $j 2>&1 | Out-Null }
    Write-Host ("| {0} | {1:N1} |" -f $j, $t.TotalMilliseconds)
}
Write-Host "- Note: 14 tests is too small for worker pooling to show; wall time is dominated by process startup and module load. Parallel scaling needs a larger suite to measure fairly."
Write-Host ""
}

# ---- reproduce ---------------------------------------------------------------

Write-Host "## Reproduce"
Write-Host ""
Write-Host '```powershell'
Write-Host "cargo build --release"
Write-Host "pwsh benchmarks\run.ps1"
Write-Host '```'
Write-Host ""
Write-Host "Per-table rerun:"
Write-Host '- Time + memory: `pwsh benchmarks\run.ps1 -SkipInterpreter`'
Write-Host '- Concurrency levels: Table C, same command; levels = 2/4/8/16 in $levels inside run.ps1'
Write-Host "- Packaging/check/test: Table D, same command"
