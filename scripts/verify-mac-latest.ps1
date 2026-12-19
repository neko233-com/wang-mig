#requires -Version 7.4
<#
.SYNOPSIS
    One-command latest-source macOS verification on a temporary copy.
.DESCRIPTION
    Copies the current tracked + untracked working tree (excluding ignored
    build outputs) into a temporary directory, runs scripts/mac-platform.ps1
    there, and by default also runs the five Kiri middleware integrations via
    scripts/verify-middleware.ps1. The original checkout is never modified.

    The temporary copy reuses the repository's target directory by default so
    the latest source still gets an incremental rebuild without a second full
    Cargo target tree. Pass -NoTargetReuse for a completely clean build.
#>
[CmdletBinding()]
param(
    [switch]$NoDocker,
    [switch]$NoMiddleware,
    [switch]$NoTargetReuse,
    [switch]$Keep
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$env:PATH = "$HOME/.cargo/bin:$HOME/.docker/bin:$HOME/.kiri/bin:/opt/homebrew/bin:/Applications/Docker.app/Contents/Resources/bin:" + $env:PATH
if (!$IsMacOS -or (uname -sm) -cne 'Darwin arm64') { throw 'Need a native Darwin arm64 session' }

$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$id = 'wang-latest-' + [guid]::NewGuid().ToString('N')
$work = Join-Path ([IO.Path]::GetTempPath()) $id
[void][IO.Directory]::CreateDirectory($work)
Write-Output "Latest-source workspace: $work"

try {
    $files = @(& git -C $repo -c core.quotepath=false ls-files -co --exclude-standard)
    if ($LASTEXITCODE -ne 0) { throw 'git ls-files failed' }
    foreach ($rel in $files) {
        if (!$rel -or $rel.StartsWith('libraries/') -or $rel -match '[\r\n]|(^|/)\.\.(/|$)') { continue }
        $src = Join-Path $repo $rel
        if (!(Test-Path -LiteralPath $src -PathType Leaf)) { continue }
        $dst = Join-Path $work $rel
        $parent = Split-Path -Parent $dst
        if (!(Test-Path -LiteralPath $parent)) { [void][IO.Directory]::CreateDirectory($parent) }
        Copy-Item -LiteralPath $src -Destination $dst -Force
    }
    $libDir = Join-Path $work 'libraries'
    [void][IO.Directory]::CreateDirectory($libDir)
    $libJson = Join-Path $repo 'libraries/libraries.json'
    if (Test-Path -LiteralPath $libJson) {
        Copy-Item -LiteralPath $libJson -Destination (Join-Path $libDir 'libraries.json') -Force
    }

    if (!$NoTargetReuse) {
        $repoTarget = Join-Path $repo 'target'
        if (Test-Path -LiteralPath $repoTarget) {
            $link = Join-Path $work 'target'
            if (!$IsWindows) {
                & ln -s $repoTarget $link
                if ($LASTEXITCODE -ne 0) { throw 'Cannot link shared Cargo target directory' }
            }
        }
    }

    Push-Location $work
    try {
        & pwsh -NoProfile -File ./scripts/mac-platform.ps1 -NoDocker
        if ($LASTEXITCODE -ne 0) { throw "mac-platform failed ($LASTEXITCODE)" }

        if (!$NoDocker -and !$NoMiddleware) {
            $repoLibraries = Join-Path $repo 'libraries'
            if (!(Test-Path -LiteralPath $repoLibraries -PathType Container)) {
                throw "Missing libraries directory: $repoLibraries"
            }
            Remove-Item -LiteralPath (Join-Path $work 'libraries') -Recurse -Force
            & ln -s $repoLibraries (Join-Path $work 'libraries')
            if ($LASTEXITCODE -ne 0) { throw 'Cannot link libraries directory' }
            $cli = './target/aarch64-apple-darwin/debug/wang'
            & pwsh -NoProfile -File ./scripts/verify-middleware.ps1 -Wang $cli
            if ($LASTEXITCODE -ne 0) { throw "Kiri middleware regression failed ($LASTEXITCODE)" }
        }
    } finally {
        Pop-Location
    }
    Write-Output 'LATEST_SOURCE_GATE_OK'
} finally {
    if (!$Keep -and (Test-Path -LiteralPath $work -PathType Container)) {
        $resolved = (Resolve-Path -LiteralPath $work).Path
        $tempRoot = (Resolve-Path -LiteralPath ([IO.Path]::GetTempPath())).Path.TrimEnd('/') + '/'
        if ($resolved.StartsWith($tempRoot, [StringComparison]::OrdinalIgnoreCase) -and
            (Split-Path -Leaf $resolved) -cmatch '^wang-latest-[a-f0-9]{32}$') {
            foreach ($name in @('target', 'libraries')) {
                $candidate = Join-Path $resolved $name
                $item = Get-Item -LiteralPath $candidate -Force -ErrorAction SilentlyContinue
                if ($item -and $item.LinkType) {
                    Remove-Item -LiteralPath $candidate -Force
                }
            }
            Remove-Item -LiteralPath $resolved -Recurse -Force
        } else {
            Write-Warning "Refusing to clean unexpected path: $resolved"
        }
    } elseif ($Keep) {
        Write-Output "Kept workspace: $work"
    }
}