param([string]$WangBin = "")

# Read-only survey gate: collector split + logging status. No crates edits.
# Records current observable state; unimplemented long-term items are NOT
# claimed as verified.

$ErrorActionPreference = "Continue"
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ($WangBin -eq "") { $WangBin = Join-Path $repo "target\debug\wang.exe" }
Set-Location $repo

$fail = 0
function Report($ok, $msg) {
    if ($ok) { Write-Output "PASS $msg" } else { Write-Output "FAIL $msg"; $script:fail += 1 }
}

# Collector removal: legacy symbols must not reappear anywhere under crates/.
$pattern = 'collect_cycles|w_gc_collect|WHeapRegistry|w_track_array|w_track_object|gc\.collect|ALLOCATED|GC_THRESHOLD'
$hits = @(rg -n $pattern crates 2>$null)
Report ($hits.Count -eq 0) "legacy collector symbols absent from crates/ ($($hits.Count) hits)"

# Current model: Rc<RefCell<...>> containers, passive HEAP weak slots only.
$value = Get-Content crates\wang-core\src\value.rs -Raw
Report ($value -match 'Rc<RefCell<Vec<Value>>>' -and $value -match 'Weak') "value.rs: Rc<RefCell<..>> containers + weak diagnostic registry"

# Runnable behaviour evidence: MemoryModel.wang interpreter parity smoke.
$gc = & $WangBin run examples/MemoryModel.wang 2>&1
Report ($LASTEXITCODE -eq 0 -and ($gc -join " ") -match 'reachable children=1') "wang run examples/MemoryModel.wang [$($gc -join ' | ')]"

# Logging: interpreter and native both run the stdlib suite.
foreach ($mode in @(@(), @("--native"))) {
    $out = & $WangBin test crates\wang-core\stdlib\tests\Log.test.wang -j 1 @mode 2>&1
    $tag = if ($mode.Length -eq 0) { "interp" } else { "native" }
    Report ($LASTEXITCODE -eq 0) "log.test.wang $tag [$($out -join ' | ')]"
}

# Actual logging acceptance: a real program, pinned clock, json format, two
# interpreter runs + one native AOT run must be byte-identical (SHA256).
$fixture = "selfhost\gates\fixtures\LogAccept.wang"
$tmpA = Join-Path $env:TEMP "opencode\log-accept-a.log"
$tmpB = Join-Path $env:TEMP "opencode\log-accept-b.log"
$tmpC = Join-Path $env:TEMP "opencode\log-accept-native.log"
foreach ($p in @($tmpA, $tmpB, $tmpC)) { if (Test-Path $p) { Remove-Item -Force $p } }
$iA = & $WangBin run $fixture -- $tmpA 2>&1
$cA = $LASTEXITCODE
$iB = & $WangBin run $fixture -- $tmpB 2>&1
$cB = $LASTEXITCODE
$shaA = if (Test-Path $tmpA) { (Get-FileHash $tmpA -Algorithm SHA256).Hash } else { "MISSING" }
$shaB = if (Test-Path $tmpB) { (Get-FileHash $tmpB -Algorithm SHA256).Hash } else { "MISSING" }
Report ($cA -eq 0 -and $cB -eq 0 -and $shaA -eq $shaB -and $shaA -ne "MISSING") "logging interp double run SHA256 identical [$shaA]"

$nativeDir = Join-Path $env:TEMP "opencode\log-accept-native"
if (Test-Path $nativeDir) { Remove-Item -Recurse -Force $nativeDir }
New-Item -ItemType Directory -Path $nativeDir -Force | Out-Null
$nb = & $WangBin build-bin $fixture --backend native --no-plugins -o $nativeDir 2>&1
$nc = $LASTEXITCODE
$exe = @(Get-ChildItem -Path $nativeDir -Recurse -Filter *.exe -ErrorAction SilentlyContinue | Select-Object -First 1)
if ($exe.Count -eq 1) {
    & $exe[0].FullName $tmpC 2>&1 | Out-Null
    $runC = $LASTEXITCODE
} else { $runC = 1 }
$shaC = if (Test-Path $tmpC) { (Get-FileHash $tmpC -Algorithm SHA256).Hash } else { "MISSING" }
Report ($nc -eq 0 -and $runC -eq 0 -and $shaC -eq $shaA -and $shaC -ne "MISSING") "logging native AOT == interpreter SHA256 [$shaC]"

# Collector acceptance: repeated real runs of MemoryModel.wang must print the same
# reachable-field count (no collection occurs; leak-by-design is documented).
$g1 = & $WangBin run examples/MemoryModel.wang 2>&1
$g2 = & $WangBin run examples/MemoryModel.wang 2>&1
Report ($LASTEXITCODE -eq 0 -and (($g1 -join " ") -eq ($g2 -join " "))) "collector behaviour deterministic across runs [$($g1 -join ' | ')]"

Write-Output "GAPS (read-only):"
Write-Output "  collector: cycle collection removed ([removed]); cycles are leak-by-design until ownership/arena S1/S2/S3 -> [planned]/unverified"
Write-Output "  logging: info_fields/event key order not preserved (serde_json::Map / std::map sorted) -> [partial]"
Write-Output "  logging: native wang_log_record has no fields object; info_fields/event native -> [planned]"
if ($fail -eq 0) {
    Write-Output "collector_logging gate: PASS (current state only)"
    exit 0
}
Write-Output "collector_logging gate: FAIL ($fail)"
exit 1