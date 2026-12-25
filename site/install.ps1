# Wang installer for Windows.
# Keeps every installed version under C:\Languages\wang\versions and switches
# the "current" junction. Supports update and rollback without reinstalling.
#
# Entrypoints:
#   - install.cmd (next to this script in a release/site package): double-click
#     or run from CMD; it launches this script with -ExecutionPolicy Bypass.
#   - PowerShell 7 (`pwsh`) or Windows PowerShell 5.1 one-liner that bypasses
#     the default Restricted policy:
#       pwsh -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
#       powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
#   - `-Use vX.Y.Z` or its alias `-Rollback vX.Y.Z` switches to an installed
#     version without downloading; `-List` lists installed versions.
#
# A Restricted/AllSigned policy blocks the script at load time, before any line
# below runs; that block cannot be undone from inside this script.
[CmdletBinding()]
param(
    [string]$Version = "latest",
    [ValidateSet("auto", "github", "ghfast", "ghproxy")]
    [string]$Mirror = "auto",
    [string]$Prefix = (Join-Path $env:SystemDrive "Languages\wang"),
    [switch]$List,
    [Alias("Rollback")]
    [string]$Use,
    [switch]$Force,
    [string]$OfflineReleaseRoot
)

$ErrorActionPreference = "Stop"
$offline = $PSBoundParameters.ContainsKey("OfflineReleaseRoot")
if ($offline) {
    if ($List -or $Use -or $Force -or $PSBoundParameters.ContainsKey("Mirror")) {
        throw "-OfflineReleaseRoot 不能与 -List、-Use、-Force 或 -Mirror 同用。"
    }
} else {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
}

# --- ExecutionPolicy self-check ---------------------------------------------
# If we got here, this process was allowed to load the script. Still surface the
# policy so a user whose own shell refuses can copy the one-line bypass. The
# Security module can fail to autoload under some hosts; skip the hint then.
$EffectivePolicy = ""
try { $EffectivePolicy = (Get-ExecutionPolicy -ErrorAction Stop) } catch { $EffectivePolicy = "" }
if (-not $offline -and $EffectivePolicy -in @("Restricted", "AllSigned")) {
    Write-Host ""
    Write-Host "[wang] PowerShell ExecutionPolicy is '$EffectivePolicy'." -ForegroundColor Yellow
    Write-Host "Directly running .\install.ps1 is blocked before the script starts." -ForegroundColor Yellow
    Write-Host ""
    Write-Host "Run it with a one-shot bypass instead:" -ForegroundColor Yellow
    Write-Host '  powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1' -ForegroundColor Green
    Write-Host ""
    Write-Host "Or download and run in one line:" -ForegroundColor Yellow
    Write-Host '  powershell -NoProfile -ExecutionPolicy Bypass -Command "irm https://wang.neko233.com/install.ps1 -OutFile install.ps1; .\install.ps1"' -ForegroundColor Green
    Write-Host ""
}

if (-not $offline) {
    $Repo = "neko233-com/wang"
    $Api = "https://api.github.com/repos/$Repo/releases"
    $Headers = @{ "User-Agent" = "wang-installer"; "Accept" = "application/vnd.github+json" }
    if ($env:GITHUB_TOKEN) {
        $Headers["Authorization"] = "Bearer $($env:GITHUB_TOKEN)"
    }
}
$VersionsDir = Join-Path $Prefix "versions"
$CurrentLink = Join-Path $Prefix "current"
$BinDir = Join-Path $env:LOCALAPPDATA "Microsoft\WindowsApps"

function Normalize-Version([string]$Value) {
    if ([string]::IsNullOrWhiteSpace($Value)) { return "" }
    return $Value.Trim().TrimStart("v", "V")
}

function Get-InstalledVersions {
    if (-not (Test-Path -LiteralPath $VersionsDir)) { return @() }
    Get-ChildItem -LiteralPath $VersionsDir -Directory |
        Sort-Object Name -Descending |
        ForEach-Object { $_.Name.TrimStart("v", "V") }
}

function Get-CurrentVersion {
    if (-not (Test-Path -LiteralPath $CurrentLink)) { return $null }
    $item = Get-Item -LiteralPath $CurrentLink -Force
    if ($item.Target) {
        return (Split-Path -Leaf ([string]$item.Target)).TrimStart("v", "V")
    }
    return $null
}

function Get-WangPathItem([string]$Path) {
    try { Get-Item -LiteralPath $Path -Force -ErrorAction Stop }
    catch { if ($_.CategoryInfo.Category -ne 'ObjectNotFound') { throw } }
}

function Resolve-WangActivationDirectory([string]$Path) {
    if ($Path -notmatch '\A[A-Za-z]:[\\/]' -or $Path -match '[%;"\r\n]' -or $Path.IndexOf(':', 2) -ge 0) {
        throw "激活目录须为可安全加入 PATH 的本机绝对目录。"
    }
    $full = [IO.Path]::GetFullPath($Path)
    $root = [IO.Path]::GetPathRoot($full)
    if ([IO.DriveInfo]::new($root).DriveType -ne [IO.DriveType]::Fixed) { throw "激活目录须位于本机固定磁盘。" }
    $cursor = Get-OfflineEntry $root $true "激活目录"
    foreach ($part in ($full.Substring($root.Length) -split '[\\/]')) {
        if ($part) { $cursor = Get-OfflineEntry (Join-Path $cursor.FullName $part) $true "激活目录" }
    }
    return $cursor.FullName
}

function Enter-WangActivationLock([string]$File) {
    $item = Get-WangPathItem $File
    if ($item -and ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint))) {
        throw "激活锁不是普通文件：$File"
    }
    try { [IO.File]::Open($File, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None) }
    catch { throw [InvalidOperationException]::new("无法获取独占激活锁：$File", $_.Exception) }
    # Never delete a lock file: another process may already be opening that name.
}

function Resolve-WangInstalledTarget([string]$Versions, [string]$Dir) {
    $normalized = [IO.Path]::GetFullPath($Dir)
    if ([IO.Path]::GetDirectoryName($normalized) -ine $Versions -or
        [IO.Path]::GetFileName($normalized) -cnotmatch '\Av[0-9A-Za-z](?:[0-9A-Za-z.+_-]{0,77}[0-9A-Za-z+_-])?\z') {
        throw "当前或目标版本不是受管 versions 目录下的直接版本。"
    }
    $item = Get-OfflineEntry $normalized $true "安装版本目录"
    $null = Get-OfflineEntry (Join-Path $item.FullName "wang.exe") $false "安装版本 wang.exe"
    return $item.FullName
}

function Get-WangOwnedJunction([string]$Path, [string]$Versions) {
    $item = Get-WangPathItem $Path
    if (-not $item) { return $null }
    if (-not $item.PSIsContainer -or -not ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        $item.LinkType -cne 'Junction' -or @($item.Target).Count -ne 1) {
        throw "拒绝改动不是已知 Wang 联接的路径：$Path"
    }
    $raw = [string]$item.Target
    if ($raw.StartsWith('\\?\', [StringComparison]::Ordinal) -or $raw.StartsWith('\??\', [StringComparison]::Ordinal)) {
        $raw = $raw.Substring(4)
    }
    if ($raw -cnotmatch '\A[A-Za-z]:[\\/]' -or $raw.IndexOf(':', 2) -ge 0) {
        throw "拒绝改动目标不明的 Wang 联接：$Path"
    }
    return Resolve-WangInstalledTarget $Versions $raw
}

function Remove-WangOwnedJunction([string]$Path, [string]$Versions, [string]$Target) {
    $link = Get-WangOwnedJunction $Path $Versions
    if ($link) {
        if ($link -ine $Target) { throw "未删除目标不同的联接：$Path" }
        [IO.Directory]::Delete($Path, $false)
    }
}

function Read-WangUserPath {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $false)
    if (-not $key) { throw "当前用户的 Environment 注册表项不可读取。" }
    try {
        if ($key.GetValueNames() -notcontains 'Path') {
            return [pscustomobject]@{ Exists = $false; Kind = $null; Value = $null }
        }
        $kind = $key.GetValueKind('Path')
        $value = $key.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        if ($kind -notin @([Microsoft.Win32.RegistryValueKind]::String, [Microsoft.Win32.RegistryValueKind]::ExpandString) -or
            $value -isnot [string]) { throw "当前用户 PATH 不是可安全保留的字符串类型。" }
        return [pscustomobject]@{ Exists = $true; Kind = $kind; Value = $value }
    } finally { $key.Dispose() }
}

function Write-WangUserPath($State) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    if (-not $key) { throw "当前用户的 Environment 注册表项不可写入。" }
    try {
        if ($State.Exists) { $key.SetValue('Path', $State.Value, $State.Kind) }
        else { $key.DeleteValue('Path', $false) }
    } finally { $key.Dispose() }
}

function Test-WangPathState($A, $B) {
    $A.Exists -eq $B.Exists -and $A.Kind -eq $B.Kind -and [string]::Equals($A.Value, $B.Value, [StringComparison]::Ordinal)
}

function Test-WangPathEntry([string]$Text, [string]$Current) {
    foreach ($entry in ($Text -split ';')) {
        if ($entry.Trim().Trim('"').TrimEnd('\') -ieq $Current.TrimEnd('\')) { return $true }
    }
    return $false
}

# Internal adapters: production supplies only fixed operations; the fixture
# imports this function's AST and supplies scratch-only operations.
function Invoke-WangActivation([string]$Root, [string]$Ver, [scriptblock]$ReadPath, [scriptblock]$WritePath, [scriptblock]$MoveLink) {
    $versions = Get-OfflineEntry (Join-Path $Root "versions") $true "安装版本目录"
    if ($Ver -cnotmatch '\A[0-9A-Za-z](?:[0-9A-Za-z.+_-]{0,77}[0-9A-Za-z+_-])?\z') { throw "无效的版本名。" }
    $target = Resolve-WangInstalledTarget $versions.FullName (Join-Path $versions.FullName ("v" + $Ver))
    $current = Join-Path $Root "current"
    $oldTarget = Get-WangOwnedJunction $current $versions.FullName
    $oldPath = & $ReadPath
    $pathChanged = -not (Test-WangPathEntry $oldPath.Value $current)
    $newPath = $oldPath
    if ($pathChanged) {
        $raw = if ($oldPath.Value) { $oldPath.Value + ';' + $current } else { $current }
        if ($raw.Length -gt 32766) { throw "当前用户 PATH 过长，未切换版本。" }
        $kind = if ($oldPath.Exists) { $oldPath.Kind } else { [Microsoft.Win32.RegistryValueKind]::String }
        $newPath = [pscustomobject]@{ Exists = $true; Kind = $kind; Value = $raw }
    }
    $tag = [guid]::NewGuid().ToString("N")
    $stage = Join-Path $Root (".wang-current-next-" + $tag)
    $backup = Join-Path $Root (".wang-current-prior-" + $tag)
    $stageOwned = $false
    $parkAttempt = $false
    $promoteAttempt = $false
    $pathAttempt = $false
    try {
        if ($oldTarget -ine $target) {
            if ((Get-WangPathItem $stage) -or (Get-WangPathItem $backup)) { throw "激活暂存路径已存在。" }
            New-Item -ItemType Junction -Path $stage -Target $target -ErrorAction Stop | Out-Null
            $stageOwned = $true
            if ((Get-WangOwnedJunction $stage $versions.FullName) -ine $target) { throw "无法核验新版本暂存联接。" }
            if ($oldTarget) {
                $parkAttempt = $true
                & $MoveLink $current $backup
                if ((Get-WangOwnedJunction $backup $versions.FullName) -ine $oldTarget) { throw "无法核验原版本备份联接。" }
            }
            $promoteAttempt = $true
            & $MoveLink $stage $current
            if (Get-WangPathItem $stage) { throw "新版本暂存联接未完成移动。" }
        }
        if ((Get-WangOwnedJunction $current $versions.FullName) -ine $target) { throw "无法核验当前版本联接。" }
        if ($pathChanged) {
            if (-not (Test-WangPathState (& $ReadPath) $oldPath)) { throw "当前用户 PATH 已被其他操作更改，未覆盖。" }
            $pathAttempt = $true
            & $WritePath $newPath
            if (-not (Test-WangPathState (& $ReadPath) $newPath)) { throw "当前用户 PATH 写入无法核验。" }
        }
    } catch {
        $first = $_
        $problems = [Collections.Generic.List[string]]::new()
        if ($parkAttempt -or $promoteAttempt) {
            try {
                $active = Get-WangOwnedJunction $current $versions.FullName
                if ($promoteAttempt -and $active -ieq $target -and -not (Get-WangPathItem $stage)) {
                    & $MoveLink $current $stage
                    $active = Get-WangOwnedJunction $current $versions.FullName
                }
                if (-not $active -and $oldTarget) {
                    if ((Get-WangOwnedJunction $backup $versions.FullName) -ine $oldTarget) { throw "原版本备份无法核验：$backup" }
                    & $MoveLink $backup $current
                }
                if ((Get-WangOwnedJunction $current $versions.FullName) -ine $oldTarget -or (Get-WangPathItem $backup)) {
                    throw "原版本联接未恢复；保留未改动的备份位置：$backup"
                }
            } catch { $problems.Add("联接：$($_.Exception.Message)；备份：$backup") }
        }
        if ($pathAttempt) {
            try {
                $found = & $ReadPath
                if (Test-WangPathState $found $newPath) { & $WritePath $oldPath }
                if (-not (Test-WangPathState (& $ReadPath) $oldPath)) { throw "当前用户 PATH 改变，未覆盖外部值。" }
            } catch { $problems.Add("PATH：$($_.Exception.Message)") }
        }
        if ($stageOwned) {
            try { Remove-WangOwnedJunction $stage $versions.FullName $target }
            catch { $problems.Add("暂存联接：$($_.Exception.Message)") }
        }
        if ($problems.Count) {
            throw [InvalidOperationException]::new("$($first.Exception.Message) 恢复未完成：$($problems -join '；')", $first.Exception)
        }
        throw $first
    }

    # Activation is committed. Cleanup or later shell notifications cannot
    # undo it; leave a known backup in place if we cannot remove just its link.
    if ($parkAttempt) {
        try { Remove-WangOwnedJunction $backup $versions.FullName $oldTarget }
        catch { Write-Warning "版本已切换，但保留了备份联接：$backup；$($_.Exception.Message)" }
    }
    [pscustomobject]@{ Current = $current; PathChanged = $pathChanged }
}

function Send-WangPathNotification {
    if (-not ('Wang.InstallPathNotify' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
namespace Wang {
    public static class InstallPathNotify {
        [DllImport("user32.dll")]
        private static extern IntPtr GetShellWindow();
        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint msg, UIntPtr wp, string lp,
                                                         uint flags, uint timeout, out UIntPtr result);
        public static bool NotifyShell() {
            var shell = GetShellWindow();
            if (shell == IntPtr.Zero) return false;
            UIntPtr result;
            return SendMessageTimeout(shell, 0x001A, UIntPtr.Zero, "Environment", 0x0003, 500, out result) != IntPtr.Zero;
        }
    }
}
'@
    }
    return [Wang.InstallPathNotify]::NotifyShell()
}

function Switch-Current([string]$Ver) {
    $activationRoot = Resolve-WangActivationDirectory $Prefix
    $profileRoot = Resolve-WangActivationDirectory $env:LOCALAPPDATA
    # Fixed order: all installs in this user profile serialize their PATH first,
    # then serialize the installation prefix (also across cooperating users).
    $pathLock = Enter-WangActivationLock (Join-Path $profileRoot '.wang-install-user-path.lock')
    try {
        $prefixLock = Enter-WangActivationLock (Join-Path $activationRoot '.wang-activation.lock')
        try {
            $done = Invoke-WangActivation $activationRoot $Ver { Read-WangUserPath } { param($state) Write-WangUserPath $state } {
                param($from, $to)
                [IO.Directory]::Move($from, $to)
            }
        } finally { $prefixLock.Dispose() }
    } finally { $pathLock.Dispose() }

    if (-not (Test-WangPathEntry $env:Path $done.Current)) { $env:Path = "$env:Path;$($done.Current)" }
    Write-Host "[wang] current -> v$Ver" -ForegroundColor Green
    if ($done.PathChanged) {
        try {
            if (-not (Send-WangPathNotification)) { Write-Warning "用户 PATH 已保存；如新终端未刷新，请重新登录。" }
        } catch { Write-Warning "用户 PATH 已保存；无法通知桌面刷新，请重新登录。" }
    }
}

function Show-Versions {
    $current = Get-CurrentVersion
    $versions = Get-InstalledVersions
    if (-not $versions) {
        Write-Host "没有已安装的版本。运行 install.ps1 安装最新版。" -ForegroundColor Yellow
        return
    }
    foreach ($v in $versions) {
        $mark = if ($v -eq $current) { "*" } else { " " }
        Write-Host ("{0} v{1}" -f $mark, $v)
    }
    Write-Host "`n使用 -Use vX.Y.Z 切换版本。" -ForegroundColor DarkGray
}

function Resolve-Release([string]$Requested) {
    if ($Requested -eq "latest") {
        return Invoke-RestMethod -Uri "$Api/latest" -Headers $Headers -UseBasicParsing
    }
    $v = Normalize-Version $Requested
    return Invoke-RestMethod -Uri "$Api/tags/v$v" -Headers $Headers -UseBasicParsing
}

function Mirror-Urls([string]$Url) {
    switch ($Mirror) {
        "github"  { return @($Url) }
        "ghfast"  { return @("https://ghfast.top/$Url") }
        "ghproxy" { return @("https://gh-proxy.com/$Url") }
        default   { return @($Url, "https://ghfast.top/$Url", "https://gh-proxy.com/$Url") }
    }
}

function Download-File([string]$Url, [string]$OutFile) {
    $errors = @()
    foreach ($candidate in (Mirror-Urls $Url)) {
        try {
            Write-Host "[wang] downloading $candidate" -ForegroundColor DarkGray
            Invoke-WebRequest -Uri $candidate -OutFile $OutFile -UseBasicParsing -TimeoutSec 120
            if ((Test-Path -LiteralPath $OutFile) -and (Get-Item -LiteralPath $OutFile).Length -gt 0) {
                return $candidate
            }
        } catch {
            $errors += "$candidate : $($_.Exception.Message)"
            Remove-Item -LiteralPath $OutFile -Force -ErrorAction SilentlyContinue
        }
    }
    throw "下载失败。尝试过：`n$($errors -join "`n")"
}


# Offline input is an explicitly trusted local filesystem directory, not URL
# metadata. Never use a path from the checksum table to open a file.
function Get-OfflineEntry([string]$Path, [bool]$Directory, [string]$Label) {
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
    if (-not $item -or $item.PSIsContainer -ne $Directory -or
        ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "$Label 缺失、类型不符或是重解析点。"
    }
    return $item
}

function Resolve-OfflineRelease([string]$Root, [string]$Requested, [string]$Target) {
    $verMatch = [regex]::Match($Requested, '\Av?(?<ver>(?:0|[1-9][0-9]{0,4})(?:\.(?:0|[1-9][0-9]{0,4})){2})\z')
    if (-not $verMatch.Success) { throw "离线安装必须指定精确的 -Version X.Y.Z，不能选择 latest。" }
    if ($Target -cnotin @("x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc")) {
        throw "离线安装不支持当前 Windows 架构。"
    }
    if ([string]::IsNullOrWhiteSpace($Root) -or $Root -notmatch '\A[A-Za-z]:[\\/]' -or $Root.IndexOf(':', 2) -ge 0) {
        throw "-OfflineReleaseRoot 必须是本机固定磁盘上的绝对目录。"
    }
    $full = [IO.Path]::GetFullPath($Root)
    $driveRoot = [IO.Path]::GetPathRoot($full)
    if ([IO.DriveInfo]::new($driveRoot).DriveType -ne [IO.DriveType]::Fixed) {
        throw "-OfflineReleaseRoot 不接受网络盘或其他非固定磁盘。"
    }
    # Check each existing parent before discovering any of its children.
    $dir = Get-OfflineEntry $driveRoot $true "离线发布根目录"
    foreach ($segment in ($full.Substring($driveRoot.Length) -split '[\\/]')) {
        if ($segment) { $dir = Get-OfflineEntry (Join-Path $dir.FullName $segment) $true "离线发布根目录" }
    }
    $ver = $verMatch.Groups["ver"].Value
    $tag = "v$ver"
    $selected = Get-OfflineEntry (Join-Path $dir.FullName $tag) $true "离线发布 $tag"
    if ($selected.Name -cne $tag) { throw "离线发布目录名须精确匹配 $tag。" }
    $assetName = "wang-$ver-$Target.msi"
    $sum = Get-OfflineEntry (Join-Path $selected.FullName "SHA256SUMS") $false "离线 SHA256SUMS"
    $asset = Get-OfflineEntry (Join-Path $selected.FullName $assetName) $false "离线包 $assetName"
    if ($sum.Name -cne "SHA256SUMS" -or $asset.Name -cne $assetName) {
        throw "离线发布文件名须精确匹配 SHA256SUMS 和 $assetName。"
    }
    [pscustomobject]@{
        tag_name = $tag
        is_offline = $true
        assets = @(
            [pscustomobject]@{ name = "SHA256SUMS"; local_file = $sum.FullName }
            [pscustomobject]@{ name = $assetName; local_file = $asset.FullName }
        )
    }
}

function Copy-OfflineReleaseFile([string]$Source, [string]$Destination, [long]$Limit) {
    $null = Get-OfflineEntry $Source $false "离线输入"
    $inputStream = [IO.File]::Open($Source, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        if ($inputStream.Length -lt 1 -or $inputStream.Length -gt $Limit) { throw "离线输入为空或超过大小上限。" }
        $output = [IO.File]::Open($Destination, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        try { $inputStream.CopyTo($output) } finally { $output.Dispose() }
    } finally {
        $inputStream.Dispose()
    }
}

function Get-OfflineChecksumEntry([string]$FileName, [string[]]$Rows) {
    $digests = [Collections.Generic.Dictionary[string, string]]::new([StringComparer]::OrdinalIgnoreCase)
    $selected = $null
    foreach ($line in $Rows) {
        if ($line.Length -eq 0) { continue }
        $entry = [regex]::Match($line, '\A(?<hash>[0-9A-Fa-f]{64})[ \t]+(?<name>[A-Za-z0-9][A-Za-z0-9._-]{0,159})\z')
        if (-not $entry.Success) { throw "离线 SHA256SUMS 包含格式无效的行。" }
        $name = $entry.Groups["name"].Value
        $digest = $entry.Groups["hash"].Value.ToLowerInvariant()
        if ($digests.ContainsKey($name) -and $digests[$name] -cne $digest) { throw "离线 SHA256SUMS 中 $name 的摘要冲突。" }
        $digests[$name] = $digest
        if ($name -ceq $FileName) { $selected = $digest }
    }
    if (-not $selected) { throw "离线 SHA256SUMS 中没有 $FileName。" }
    return $selected
}

# Do not copy into an existing version. The staging directory is a sibling of
# the destination; only a fully extracted, named pair can become a new version.
function Publish-OfflinePayload([string]$Extract, [string]$Versions, [string]$Target) {
    $null = Get-OfflineEntry $Extract $true "离线解包根目录"
    $null = Get-OfflineEntry (Join-Path $Extract "Languages") $true "离线解包 Languages"
    $payload = Get-OfflineEntry (Join-Path $Extract "Languages\wang") $true "离线解包 Languages\wang"
    $exe = Get-OfflineEntry (Join-Path $payload.FullName "wang.exe") $false "离线解包 wang.exe"
    $dll = Get-OfflineEntry (Join-Path $payload.FullName "wang_host.dll") $false "离线解包 wang_host.dll"
    if (Get-Item -LiteralPath $Target -Force -ErrorAction SilentlyContinue) {
        throw "离线版本目录已存在，不会覆盖；请使用 -Use 切换该版本。"
    }
    New-Item -ItemType Directory -Force -Path $Versions | Out-Null
    $null = Get-OfflineEntry $Versions $true "安装版本目录"
    $stage = Join-Path $Versions (".wang-stage-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $stage | Out-Null
    try {
        [IO.File]::Copy($exe.FullName, (Join-Path $stage "wang.exe"), $false)
        [IO.File]::Copy($dll.FullName, (Join-Path $stage "wang_host.dll"), $false)
        [IO.Directory]::Move($stage, $Target)
    } finally {
        if ([IO.Directory]::Exists($stage)) {
            [IO.File]::Delete((Join-Path $stage "wang.exe"))
            [IO.File]::Delete((Join-Path $stage "wang_host.dll"))
            [IO.Directory]::Delete($stage, $false)
        }
    }
}

function Get-ReleaseChecksum([string]$FileName, $Release, [string]$SumFile) {
    $sumAsset = $Release.assets | Where-Object { $_.name -eq "SHA256SUMS" } | Select-Object -First 1
    if (-not $sumAsset -or (-not $Release.is_offline -and [string]::IsNullOrWhiteSpace($sumAsset.browser_download_url))) {
        throw "所选 Release 缺少可下载的 SHA256SUMS，不能安装或切换。请用 -Use 切换已安装版本。"
    }
    try {
        try {
            if ($Release.is_offline) {
                Copy-OfflineReleaseFile $sumAsset.local_file $SumFile 1MB
            } else {
                Download-File $sumAsset.browser_download_url $SumFile | Out-Null
            }
        } catch {
            if ($Release.is_offline) { throw "无法暂存离线 SHA256SUMS：$($_.Exception.Message)" }
            throw "无法下载所选 Release 的 SHA256SUMS：$($_.Exception.Message)"
        }
        try {
            $rows = Get-Content -LiteralPath $SumFile -ErrorAction Stop
        } catch {
            if ($Release.is_offline) { throw "无法读取离线 SHA256SUMS：$($_.Exception.Message)" }
            throw "无法读取所选 Release 的 SHA256SUMS：$($_.Exception.Message)"
        }

        if ($Release.is_offline) { return Get-OfflineChecksumEntry $FileName $rows }

        $escaped = [regex]::Escape($FileName)
        $selected = @($rows | Where-Object { $_ -match "\s$escaped\s*$" })
        if ($selected.Count -eq 0) { throw "SHA256SUMS 中没有 $FileName" }
        $digests = @(
            foreach ($line in $selected) {
                $entry = [regex]::Match($line, "^(?<hash>[0-9a-f]{64})\s+$escaped\s*$", "IgnoreCase")
                if (-not $entry.Success) { throw "SHA256SUMS 中 $FileName 的摘要格式无效" }
                $entry.Groups["hash"].Value.ToLowerInvariant()
            }
        )
        $unique = @($digests | Sort-Object -Unique)
        if ($unique.Count -ne 1) { throw "SHA256SUMS 中 $FileName 的摘要冲突" }
        return $unique[0]
    } finally {
        Remove-Item -LiteralPath $SumFile -Force -ErrorAction SilentlyContinue
    }
}

function Verify-PackageChecksum([string]$File, [string]$Expected) {
    $actual = (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($Expected -ne $actual) { throw "SHA256 校验失败：期望 $Expected，实际 $actual" }
    Write-Host "[wang] sha256 ok" -ForegroundColor Green
}

if ($List) { Show-Versions; return }
if ($Use) {
    $v = Normalize-Version $Use
    if ((Get-InstalledVersions) -notcontains $v) { throw "版本 v$v 未安装。先运行 install.ps1 -Version v$v" }
    Switch-Current $v
    return
}

$arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
if ($arch -eq [System.Runtime.InteropServices.Architecture]::Arm64) {
    $target = "aarch64-pc-windows-msvc"
} else {
    $target = "x86_64-pc-windows-msvc"
}
if ($offline) {
    if ($arch -ne [System.Runtime.InteropServices.Architecture]::X64 -and
        $arch -ne [System.Runtime.InteropServices.Architecture]::Arm64) {
        throw "离线安装不支持当前 Windows 架构。"
    }
    $release = Resolve-OfflineRelease $OfflineReleaseRoot $Version $target
} else {
    $release = Resolve-Release $Version
}
$ver = Normalize-Version $release.tag_name
if ([string]::IsNullOrWhiteSpace($ver)) { throw "无法解析 Release 版本" }
$assetName = "wang-$ver-$target.msi"
$asset = $release.assets | Where-Object { $_.name -eq $assetName } | Select-Object -First 1
$assetKind = "msi"
if (-not $offline -and -not $asset -and $arch -eq [System.Runtime.InteropServices.Architecture]::Arm64) {
    Write-Host "[wang] 该版本没有 Windows ARM64 资产，回退到 x64（Windows ARM64 通过 x64 仿真运行）。" -ForegroundColor Yellow
    $target = "x86_64-pc-windows-msvc"
    $assetName = "wang-$ver-$target.msi"
    $asset = $release.assets | Where-Object { $_.name -eq $assetName } | Select-Object -First 1
}
if (-not $offline -and -not $asset) {
    # Historical releases before the MSI switch shipped a zip. Keep them usable.
    $assetName = "wang-$ver-$target.zip"
    $asset = $release.assets | Where-Object { $_.name -eq $assetName } | Select-Object -First 1
    $assetKind = "zip"
}
if (-not $asset) {
    $available = ($release.assets | ForEach-Object { $_.name }) -join ", "
    throw "Release v$ver 没有 $assetName。现有文件：$available"
}

# Release-driven activation requires a usable manifest even for an
# already installed version. The explicit local -Use route stays above.
$sumFile = Join-Path ([System.IO.Path]::GetTempPath()) ("wang-sums-" + [guid]::NewGuid().ToString("N") + ".txt")
$expectedChecksum = Get-ReleaseChecksum $assetName $release $sumFile

$targetDir = Join-Path $VersionsDir ("v" + $ver)
if ($offline -and (Get-Item -LiteralPath $targetDir -Force -ErrorAction SilentlyContinue)) {
    throw "离线版本目录已存在，不会覆盖；请使用 -Use 切换该版本。"
}
if (-not $offline -and (Test-Path -LiteralPath (Join-Path $targetDir "wang.exe")) -and -not $Force) {
    Write-Host "[wang] v$ver 已安装，切换 current。" -ForegroundColor Yellow
    Switch-Current $ver
    & (Join-Path $CurrentLink "wang.exe") version
    return
}

if (-not $offline) { New-Item -ItemType Directory -Force -Path $VersionsDir | Out-Null }
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("wang-install-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
try {
    $package = Join-Path $tmp $assetName
    if ($offline) {
        Copy-OfflineReleaseFile $asset.local_file $package 1GB
    } else {
        Download-File $asset.browser_download_url $package | Out-Null
    }
    Verify-PackageChecksum $package $expectedChecksum
    if ($assetKind -eq "msi") {
        $extract = Join-Path $tmp "extract"
        New-Item -ItemType Directory -Force -Path $extract | Out-Null
        $msiArgs = @("/a", "`"$package`"", "/qn", "TARGETDIR=`"$extract`"")
        $proc = Start-Process -FilePath "msiexec.exe" -ArgumentList $msiArgs -Wait -PassThru
        if ($proc.ExitCode -ne 0) {
            throw "msiexec /a 解包失败，退出码 $($proc.ExitCode)"
        }
    } else {
        Expand-Archive -LiteralPath $package -DestinationPath $tmp -Force
    }
    if ($offline) {
        Publish-OfflinePayload $extract $VersionsDir $targetDir
    } else {
        $exe = Get-ChildItem -LiteralPath $tmp -Filter "wang.exe" -Recurse | Select-Object -First 1
        if (-not $exe) { throw "安装包中没有 wang.exe" }
        New-Item -ItemType Directory -Force -Path $targetDir | Out-Null
        Copy-Item -LiteralPath $exe.FullName -Destination (Join-Path $targetDir "wang.exe") -Force
        $hostDll = Get-ChildItem -LiteralPath $tmp -Filter "wang_host.dll" -Recurse | Select-Object -First 1
        if ($hostDll) {
            Copy-Item -LiteralPath $hostDll.FullName -Destination (Join-Path $targetDir "wang_host.dll") -Force
        }
    }
    Switch-Current $ver
    Write-Host "[wang] installed v$ver to $targetDir" -ForegroundColor Green
    if (-not $offline) { & (Join-Path $CurrentLink "wang.exe") version }
    Write-Host "`n可用版本：`n" -ForegroundColor DarkGray
    Show-Versions
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
