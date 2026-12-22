<#
.SYNOPSIS
    Reproducible precompile of the freestanding AOT runtime objects (P2.10).

.DESCRIPTION
    Probes the MSVC vcvars environment, compiles `runtime.c` (and
    `runtime_types.c` when present) with fixed freestanding flags to COFF
    objects under `crates/wang-aot/assets/`, and prints each object's SHA256.

    The target machine needs no C compiler: `wang` links the embedded objects.
    This script runs only at dev / CI build time to (re)produce those assets.

    Fixed compile flags (do not loosen without updating the digest baseline in
    docs/aot-cranelift.md §8.5):
      /nologo /O2 /Gy /Gw /GS- /Zl /Brepro /TC /DWANG_FREESTANDING /c

.EXAMPLE
    pwsh -NoProfile -File scripts/build-aot-runtime.ps1

.EXAMPLE
    pwsh -NoProfile -File scripts/build-aot-runtime.ps1 -TypesOnly
    Refresh only Windows types after editing its C or included sources.
    macOS and Linux hosts use clang's freestanding MSVC target in this mode.
#>

[CmdletBinding(DefaultParameterSetName = 'All')]
param(
    [Parameter(ParameterSetName = 'All')][switch]$Force,
    [Parameter(ParameterSetName = 'Types')][switch]$TypesOnly
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$srcDir = Join-Path $repoRoot 'crates\wang-aot\src'
$assetDir = Join-Path $repoRoot 'crates\wang-aot\assets'

$sources = @(
    [pscustomobject]@{
        Source = Join-Path $srcDir 'runtime.c'
        Object = Join-Path $assetDir 'runtime-fs-x64-windows.obj'
    }
)
$typesSource = Join-Path $srcDir 'runtime_types.c'
if (Test-Path -LiteralPath $typesSource) {
    $sources += [pscustomobject]@{
        Source = $typesSource
        Object = Join-Path $assetDir 'runtime-types-x64-windows.obj'
    }
}
$syncSource = Join-Path $srcDir 'sync_runtime.c'
if (Test-Path -LiteralPath $syncSource) {
    $sources += [pscustomobject]@{
        Source = $syncSource
        Object = Join-Path $assetDir 'runtime-sync-x64-windows.obj'
    }
}
$logSource = Join-Path $srcDir 'log_runtime.c'
if (Test-Path -LiteralPath $logSource) {
    $sources += [pscustomobject]@{
        Source = $logSource
        Object = Join-Path $assetDir 'runtime-log-x64-windows.obj'
    }
}

if ($PSCmdlet.ParameterSetName -eq 'Types') {
    $sources = @($sources | Where-Object { $_.Source -eq $typesSource })
    if (!$TypesOnly -or $sources.Count -ne 1) { throw 'TypesOnly requires runtime_types.c.' }
}

# Same wire format as build_support/windows_types.rs: each listed filename and
# its unmodified file bytes are separate u64 little-endian length-prefixed fields.
function Get-TypesMarker {
    if (![BitConverter]::IsLittleEndian) { throw 'Windows x64 types require little-endian hashing.' }
    $list = Join-Path $repoRoot 'crates\wang-aot\build_support\windows_types.inputs'
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $hash = [Security.Cryptography.IncrementalHash]::CreateHash([Security.Cryptography.HashAlgorithmName]::SHA256)
    try {
        foreach ($name in [IO.File]::ReadAllLines($list)) {
            if ($name -cnotmatch '^[a-z0-9_]+\.(c|inc|h)$' -or !$seen.Add($name)) {
                throw "Invalid or duplicate Windows types input: $name"
            }
            $tag = [Text.Encoding]::UTF8.GetBytes($name)
            $data = [IO.File]::ReadAllBytes((Join-Path $srcDir $name))
            $hash.AppendData([BitConverter]::GetBytes([uint64]$tag.Length))
            $hash.AppendData($tag)
            $hash.AppendData([BitConverter]::GetBytes([uint64]$data.Length))
            $hash.AppendData($data)
        }
        if (!$seen.Contains('runtime_types.c')) { throw 'Missing runtime_types.c in Windows types input list.' }
        return 'wang_types_input_v1_' + [Convert]::ToHexString($hash.GetHashAndReset()).ToLowerInvariant()
    } finally {
        $hash.Dispose()
    }
}

function Find-Vcvars {
    if ($env:WANG_MSVC) {
        $candidate = $env:WANG_MSVC.Trim()
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
        $joined = Join-Path $candidate 'VC\Auxiliary\Build\vcvars64.bat'
        if (Test-Path -LiteralPath $joined -PathType Leaf) { return $joined }
        throw "WANG_MSVC points to '$candidate' but no vcvars64.bat was found there."
    }

    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path -LiteralPath $vswhere)) {
        $vswhere = Join-Path $env:ProgramFiles 'Microsoft Visual Studio\Installer\vswhere.exe'
    }
    if (Test-Path -LiteralPath $vswhere) {
        $install = & $vswhere -latest -property installationPath 2>$null | Select-Object -First 1
        if ($install) {
            $bat = Join-Path $install 'VC\Auxiliary\Build\vcvars64.bat'
            if (Test-Path -LiteralPath $bat) { return $bat }
        }
    }

    $roots = @(
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\Community",
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\Professional",
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\Enterprise",
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\BuildTools",
        "${env:ProgramFiles(x86)}\Microsoft Visual Studio\2019\Community"
    )
    foreach ($root in $roots) {
        if (-not $root) { continue }
        $bat = Join-Path $root 'VC\Auxiliary\Build\vcvars64.bat'
        if (Test-Path -LiteralPath $bat) { return $bat }
    }

    throw "MSVC vcvars64.bat not found. Install VS2022 Build Tools (or set WANG_MSVC to a VC install path)."
}

# A prepared x64 developer shell can call the compiler directly: avoid
# initializing vcvars once per object and routing Unicode paths through .bat.
$cl = Get-Command cl.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source
$ml = Get-Command ml64.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source
$ready = $env:INCLUDE -and $cl -match '\\Host\w+\\x64\\cl\.exe$' -and
    ($TypesOnly -or ($ml -and (Split-Path $cl) -eq (Split-Path $ml)))
$crossTypes = $TypesOnly -and !$IsWindows
if ($crossTypes) {
    $clang = (Get-Command clang -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
    Write-Host "[build-aot-runtime] Windows x64 types via $clang"
} elseif ($ready) {
    Write-Host "[build-aot-runtime] using $cl"
} else {
    $vcvars = Find-Vcvars
    Write-Host "[build-aot-runtime] vcvars: $vcvars"
}

New-Item -ItemType Directory -Force -Path $assetDir | Out-Null

# /Brepro: reproducible COFF (no TimeDateStamp, no embedded build hash).
# Individual COFF functions and global data are the self-linker's GC units.
# Only the Windows sync translation unit opts into MSVC C11 atomics.
$clFlags = '/nologo /O2 /Gy /Gw /GS- /Zl /Brepro /TC /DWANG_FREESTANDING /c'

# The freestanding runtime object also needs the real x64 `__chkstk`/`_chkstk`
# guard-page probe intrinsic (assembled from chkstk.asm). The in-tree linker
# embeds a single precompiled object per runtime lane, so the asm object is
# COFF-merged into the freestanding runtime object by scripts/merge_chkstk.py.
$chkstkAsm = Join-Path $srcDir 'chkstk.asm'
$fsObj = $sources | Where-Object { [System.IO.Path]::GetFileName($_.Source) -eq 'runtime.c' } | Select-Object -First 1 -ExpandProperty Object

function Invoke-RuntimeCompiler($entry, [string]$entryFlags) {
    if ($ready) {
        $flags = $entryFlags.Split(' ')
        & $cl @flags $entry.Source "/Fo$($entry.Object)" | ForEach-Object { Write-Host $_ }
        if ($LASTEXITCODE) { throw "cl failed for $($entry.Source) (exit $LASTEXITCODE)" }
    } else {
        # Drive cl through a temp .bat that calls vcvars first, mirroring the
        # Windows AOT link path. /Fo points at the concrete .obj file.
        $bat = Join-Path $env:TEMP ("wang-runtime-{0}.bat" -f [guid]::NewGuid().ToString('N'))
        $script = "@echo off`r`ncall `"$vcvars`" >nul`r`ncl $entryFlags /c `"$($entry.Source)`" /Fo:`"$($entry.Object)`"`r`n"
        Set-Content -LiteralPath $bat -Value $script -Encoding ASCII

        try {
            $output = & cmd /C $bat
            if ($LASTEXITCODE -ne 0) {
                $output | ForEach-Object { Write-Host $_ }
                throw "cl failed for $($entry.Source) (exit $LASTEXITCODE)"
            }
        } finally {
            Remove-Item -LiteralPath $bat -Force -ErrorAction SilentlyContinue
        }
    }
}

function Build-Types($entry) {
    $marker = Get-TypesMarker
    # Keep a concrete .obj suffix so MSVC writes to the reserved /Fo path.
    $stage = Join-Path $assetDir '.runtime-types-x64-windows.stage.obj'
    # A stable /Fo basename avoids adding a fresh GUID to CodeView on every
    # build. Refuse an occupied slot, including debris from an interrupted run.
    $reservation = [IO.File]::Open($stage, 'CreateNew', 'Write', 'None')
    $published = $false
    try {
        $reservation.Dispose()
        $inputFile = [pscustomobject]@{Source = $entry.Source; Object = $stage}
        if ($crossTypes) {
            # Match the freestanding type lane. No system headers, SDK, CRT
            # or full-runtime assembly step is required to refresh this object.
            $flags = @('--target=x86_64-pc-windows-msvc','-O2','-ffunction-sections','-fdata-sections',
                '-ffreestanding','-fno-stack-protector','-DWANG_FREESTANDING','-Werror=implicit-function-declaration',
                "-DWANG_TYPES_SOURCE_MARKER=$marker",'-c',$entry.Source,'-o',$stage)
            & $clang @flags
            if ($LASTEXITCODE -ne 0) { throw "clang failed for Windows x64 types (exit $LASTEXITCODE)" }
        } else {
            Invoke-RuntimeCompiler $inputFile "$clFlags /DWANG_TYPES_SOURCE_MARKER=$marker"
        }
        $size = (Get-Item -LiteralPath $stage -Force).Length
        if ($size -lt 20 -or $size -gt 16MB) { throw 'Invalid Windows types object size.' }
        $coff = [IO.File]::ReadAllBytes($stage)
        if ($coff[0] -ne 0x64 -or $coff[1] -ne 0x86 -or
            !([Text.Encoding]::ASCII.GetString($coff).Contains($marker, [StringComparison]::Ordinal))) {
            throw 'Windows types object is not AMD64 COFF with the expected source marker.'
        }
        if ($marker -cne (Get-TypesMarker)) { throw 'Windows types inputs changed during compilation.' }
        if ($crossTypes) {
            # The COFF time stamp occupies four little-endian bytes at offset 4.
            [Array]::Clear($coff, 4, 4)
            [IO.File]::WriteAllBytes($stage, $coff)
        }
        # Same-directory replacement. On failure keep the previous object,
        # never replace it by the empty reservation or by a partial /Fo file.
        [IO.File]::Move($stage, $entry.Object, $true)
        $published = $true
        Write-Host "[build-aot-runtime] source marker: $marker"
    } finally {
        if (!$published) { [IO.File]::Delete($stage) }
    }
}

foreach ($entry in $sources) {
    if (-not (Test-Path -LiteralPath $entry.Source)) {
        throw "runtime source missing: $($entry.Source)"
    }
    Write-Host "[build-aot-runtime] compiling $($entry.Source)"
    if ($entry.Source -eq $typesSource) {
        Build-Types $entry
    } else {
        $entryFlags = $clFlags
        if ($entry.Source -eq $syncSource) { $entryFlags += ' /std:c11 /experimental:c11atomics' }
        Invoke-RuntimeCompiler $entry $entryFlags
    }

    if (-not (Test-Path -LiteralPath $entry.Object)) {
        throw "expected object not produced: $($entry.Object)"
    }
    $hash = (Get-FileHash -LiteralPath $entry.Object -Algorithm SHA256).Hash.ToLower()
    $sizeMB = [math]::Round((Get-Item -LiteralPath $entry.Object).Length / 1MB, 2)
    if ($sizeMB -lt 0.01) { $sizeMB = 0.01 }
    Write-Host ("[build-aot-runtime] {0}`n  sha256: {1}`n  size:   {2} MB" -f `
        $entry.Object, $hash, $sizeMB)
}

# Assemble the chkstk intrinsic and merge it into the freestanding runtime obj.
if (!$TypesOnly -and (Test-Path -LiteralPath $chkstkAsm)) {
    $chkstkTmp = Join-Path $env:TEMP ("wang-chkstk-{0}.obj" -f [guid]::NewGuid().ToString('N'))
    if ($ready) {
        & $ml /nologo /c "/Fo$chkstkTmp" $chkstkAsm
        if ($LASTEXITCODE) { throw "ml64 failed for chkstk.asm (exit $LASTEXITCODE)" }
    } else {
        $mergeBat = Join-Path $env:TEMP ("wang-asm-{0}.bat" -f [guid]::NewGuid().ToString('N'))
        $asmScript = "@echo off`r`ncall `"$vcvars`" >nul`r`nml64 /nologo /c /Fo`"$chkstkTmp`" `"$chkstkAsm`"`r`n"
        Set-Content -LiteralPath $mergeBat -Value $asmScript -Encoding ASCII
        try {
            $asmOut = & cmd /C $mergeBat
            if ($LASTEXITCODE -ne 0) {
                $asmOut | ForEach-Object { Write-Host $_ }
                throw "ml64 failed for chkstk.asm (exit $LASTEXITCODE)"
            }
        } finally {
            Remove-Item -LiteralPath $mergeBat -Force -ErrorAction SilentlyContinue
        }
    }

    $merger = Join-Path $repoRoot 'scripts\merge_chkstk.py'
    $mergeOut = & python $merger $fsObj $chkstkTmp $fsObj 2>&1
    if ($LASTEXITCODE -ne 0) {
        $mergeOut | ForEach-Object { Write-Host $_ }
        throw "chkstk COFF merge failed (exit $LASTEXITCODE)"
    }
    $mergeOut | ForEach-Object { Write-Host "  $_" }
    Remove-Item -LiteralPath $chkstkTmp -Force -ErrorAction SilentlyContinue

    $hash = (Get-FileHash -LiteralPath $fsObj -Algorithm SHA256).Hash.ToLower()
    $sizeMB = [math]::Round((Get-Item -LiteralPath $fsObj).Length / 1MB, 2)
    if ($sizeMB -lt 0.01) { $sizeMB = 0.01 }
    Write-Host ("[build-aot-runtime] merged chkstk into {0}`n  sha256: {1}`n  size:   {2} MB" -f `
        $fsObj, $hash, $sizeMB)
}

Write-Host '[build-aot-runtime] done.'
