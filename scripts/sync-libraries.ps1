param(
    [switch]$Pull,
    [switch]$Strict
)

$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
$catalogPath = Join-Path $repoRoot "libraries\libraries.json"

if (-not (Test-Path -LiteralPath $catalogPath)) {
    throw "missing catalog: $catalogPath"
}

$catalog = Get-Content -LiteralPath $catalogPath -Raw | ConvertFrom-Json
$failures = @()

foreach ($lib in $catalog.libraries) {
    $target = Join-Path $repoRoot $lib.path
    $name = $lib.name
    $remote = $lib.remote

    if (-not (Test-Path -LiteralPath $target)) {
        Write-Host "[clone] $name -> $target"
        & git clone --depth 1 $remote $target
        if ($LASTEXITCODE -ne 0) {
            $failures += $name
            Write-Warning "[missing] cannot clone $name from $remote"
        }
        continue
    }

    if (-not (Test-Path -LiteralPath (Join-Path $target ".git"))) {
        Write-Host "[init] $name"
        & git -C $target init | Out-Null
        & git -C $target remote add origin $remote | Out-Null
        if ($LASTEXITCODE -ne 0) {
            Write-Warning "[remote] $name already has an origin or cannot set one"
        }
    }

    if (-not $Pull) {
        Write-Host "[keep] $name ($target)"
        continue
    }

    $origin = & git -C $target remote get-url origin 2>$null
    if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($origin)) {
        & git -C $target remote add origin $remote | Out-Null
        $origin = $remote
    }

    Write-Host "[pull] $name from $origin"
    & git -C $target fetch --depth 1 --tags origin
    if ($LASTEXITCODE -ne 0) {
        $failures += $name
        Write-Warning "[missing] cannot fetch $name from $origin"
        continue
    }
    & git -C $target pull --ff-only
    if ($LASTEXITCODE -ne 0) {
        $failures += $name
        Write-Warning "[diverged] $name is not fast-forwardable; resolve manually"
    }
}

if ($failures.Count -gt 0) {
    Write-Warning ("library sync issues: " + ($failures -join ", "))
    if ($Strict) {
        exit 1
    }
}
Write-Host "[ok] $($catalog.libraries.Count) library repositories checked"
