#requires -Version 7.5
# Build or install one native executable. Package acquisition stays in Wang.
[CmdletBinding(DefaultParameterSetName='Build')]
param(
    [Parameter(ParameterSetName='Build')][string]$WangExe=$env:WANG_EXE,
    [Parameter(ParameterSetName='Build')][string]$CacheDir,
    [Parameter(ParameterSetName='Binary',Mandatory)][string]$Binary,
    [Parameter(ParameterSetName='Binary',Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$Sha256,
    [Parameter(ParameterSetName='Binary',Mandatory)]
    [Parameter(ParameterSetName='Build')][string]$OutDir
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$root=Split-Path $PSScriptRoot
$project=Join-Path $root 'tools/wang-fetch'
$name=if ($IsWindows) {'wang-fetch.exe'} else {'wang-fetch'}
$platform=if ($IsWindows) {'windows'} elseif ($IsMacOS) {'macos'} elseif ($IsLinux) {'linux'} else {throw 'Unsupported desktop host'}
$arch=[Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture.ToString().ToLowerInvariant()
$target="$platform-$arch"

function Resolve-FetchPath([string]$Path) {
    $full=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    $item=$full
    while ($item) {
        if ([IO.Path]::Exists($item) -and ([IO.File]::GetAttributes($item) -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Linked WangFetch path: $item"
        }
        $item=[IO.Path]::GetDirectoryName($item)
    }
    $full
}

function Get-FetchDigest([string]$File) {
    $entry=Get-Item -LiteralPath (Resolve-FetchPath $File) -Force
    if ($entry.PSIsContainer -or $entry.Length -lt 1 -or (!$IsWindows -and $entry.UnixStat.ItemType -ne 'File')) {
        throw "Expected a regular file: $File"
    }
    (Get-FileHash -LiteralPath $entry.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Invoke-FetchCompiler([string[]]$Arguments) {
    $config=[Diagnostics.ProcessStartInfo]::new($compiler)
    $config.WorkingDirectory=$project
    $config.UseShellExecute=$false
    $config.RedirectStandardOutput=$true
    $config.RedirectStandardError=$true
    if ($null -ne $config.PSObject.Properties['KillOnParentExit']) { $config.KillOnParentExit=$true }
    foreach ($arg in $Arguments) { $config.ArgumentList.Add($arg) }
    $proc=[Diagnostics.Process]::Start($config)
    try {
        $stdout=$proc.StandardOutput.ReadToEndAsync()
        $stderr=$proc.StandardError.ReadToEndAsync()
        if (!$proc.WaitForExit(180000)) { throw 'WangFetch compilation timed out' }
        if ($proc.ExitCode) { throw ($stdout.Result+$stderr.Result).Trim() }
    } finally {
        if (!$proc.HasExited) { $proc.Kill($true);$null=$proc.WaitForExit(3000) }
        $proc.Dispose()
    }
}

function Get-FetchBuildKey {
    # Zlib is embedded in this exact compiler. Never scan tests, release
    # output or a package cache.
    $entries=@("$project/wang.toml",$compiler,$PSCommandPath)
    if ([IO.File]::Exists("$project/wang.lock")) { $entries+="$project/wang.lock" }
    $units=@(Get-ChildItem -LiteralPath (Resolve-FetchPath "$project/src") -File -Recurse -Force -Filter '*.wang' |
        Sort-Object FullName -CaseSensitive)
    $lines=@($target,[Runtime.InteropServices.RuntimeInformation]::OSArchitecture,$env:CC,$env:SDKROOT,($options -join ' '))
    foreach ($file in $entries+$units.FullName) { $lines+="$file $(Get-FetchDigest $file)" }
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes(($lines -join [char]10)))).ToLowerInvariant()
}

function Copy-FetchBinary([string]$From,[string]$Dest,[string]$Digest,[bool]$Replace) {
    $pending="$Dest.new-$([guid]::NewGuid().ToString('N'))"
    [IO.File]::Copy($From,$pending,$false)
    try {
        if ((Get-FetchDigest $pending) -cne $Digest) { throw 'WangFetch copy digest mismatch' }
        if (!$IsWindows) { [IO.File]::SetUnixFileMode($pending,[IO.UnixFileMode]'UserRead,UserWrite,UserExecute,GroupRead,GroupExecute,OtherRead,OtherExecute') }
        [IO.File]::Move($pending,$Dest,$Replace)
    } finally { [IO.File]::Delete($pending) }
}

$hit=$false
if ($PSCmdlet.ParameterSetName -eq 'Binary') {
    $app=Resolve-FetchPath $Binary
    $digest=Get-FetchDigest $app
    if ($digest -cne $Sha256.ToLowerInvariant()) {throw 'Trusted WangFetch digest mismatch'}
} else {
    if (!$WangExe) {
        $leaf=if ($IsWindows) {'wang.exe'} else {'wang'}
        $WangExe=Join-Path $root "target/release/$leaf"
        if (![IO.File]::Exists($WangExe)) { throw "Missing current Release compiler. Build wang-cli --release or set WANG_EXE explicitly." }
    }
    $link=(Get-Item -LiteralPath $WangExe).ResolveLinkTarget($true)
    if ($link) { $WangExe=$link.FullName }
    $compiler=Resolve-FetchPath $WangExe
    $options=@('build-bin','src/main.wang','--backend','native','--no-plugins')
    if ($target -ceq 'windows-x64') { $options+='--incremental' }
    if (!$CacheDir) { $CacheDir=Join-Path $root "target/wang-fetch/$target" }
    $cache=Resolve-FetchPath $CacheDir
    $null=[IO.Directory]::CreateDirectory($cache)
    $app=Resolve-FetchPath "$cache/$name"
    $receipt=Resolve-FetchPath "$cache/build.json"
    $leaseFile=Resolve-FetchPath "$cache/.build.lock"
    $wait=[Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        try { $lock=[IO.File]::Open($leaseFile,'OpenOrCreate','ReadWrite','None');break }
        catch [IO.IOException] {
            if ($wait.Elapsed.TotalSeconds -gt 45) { throw }
            Start-Sleep -Milliseconds 100
        }
    }
    try {
        $key=Get-FetchBuildKey
        if ([IO.File]::Exists($receipt)) {
            if (([IO.FileInfo]$receipt).Length -gt 512) { throw 'Unexpected WangFetch cache metadata' }
            $saved=Get-Content -LiteralPath $receipt -Raw | ConvertFrom-Json
            if ($saved.format -cne 'wang-fetch/build-1') { throw 'Expected an isolated WangFetch cache' }
            if ($saved.key -ceq $key -and [IO.File]::Exists($app) -and ([IO.FileInfo]$app).Length -gt 0 -and
                ($IsWindows -or ([IO.File]::GetUnixFileMode($app) -band [IO.UnixFileMode]::UserExecute))) {
                $digest=Get-FetchDigest $app
                $hit=$saved.sha256 -ceq $digest
            }
        } elseif ([IO.Path]::Exists($app)) {throw 'Choose an empty WangFetch cache directory'}
        if (!$hit) {
            $stage=New-Item -ItemType Directory -Path "$cache/build-$([guid]::NewGuid().ToString('N'))"
            try {
                Invoke-FetchCompiler @('check','src/main.wang','--ownership')
                Invoke-FetchCompiler ($options+@('-o',"$($stage.FullName)/native"))
                $built="$($stage.FullName)/native/$name"
                $digest=Get-FetchDigest $built
                if ((Get-FetchBuildKey) -cne $key) {throw 'WangFetch build inputs changed, retry'}
                $info=[ordered]@{format='wang-fetch/build-1';key=$key;sha256=$digest}
                [IO.File]::WriteAllText("$($stage.FullName)/build.json",($info | ConvertTo-Json -Compress))
                Copy-FetchBinary $built $app $digest $true
                [IO.File]::Move("$($stage.FullName)/build.json",$receipt,$true)
            } finally { [IO.Directory]::Delete($stage.FullName,$true) }
        }
    } finally { $lock.Dispose() }
}
if ($OutDir) {
    $dir=Resolve-FetchPath $OutDir
    $dest=Resolve-FetchPath "$dir/$name"
    $null=[IO.Directory]::CreateDirectory($dir)
    if ([IO.Path]::Exists($dest)) {
        if ((Get-FetchDigest $dest) -cne $digest) {throw "Different executable already exists: $dest"}
    } else { Copy-FetchBinary $app $dest $digest $false }
    $app=$dest
}
[ordered]@{ok=$true;executable=$app;sha256=$digest;cacheHit=$hit;source=$PSCmdlet.ParameterSetName} | ConvertTo-Json -Compress
