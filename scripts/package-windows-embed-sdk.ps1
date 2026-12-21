#Requires -Version 7.4
# Offline Windows x64 Wang C SDK packaging. No compiler or DLL is executed.
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory)][string]$InputDir,
    [Parameter(Mandatory)][string]$ApprovedInputs,
    [Parameter(Mandatory)][ValidatePattern('^[A-F0-9]{64}$')][string]$ApprovedInputsSha256,
    [Parameter(Mandatory)][string]$OutputDir,
    [ValidateSet("Embed", "HostSession")][string]$Flavor = "Embed"
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Get-LocalSdkItem([string]$Path, [bool]$Directory) {
    if ($Path -cnotmatch '^[A-Za-z]:[\\/]' -or $Path.Substring(2).Contains(':')) {
        throw 'SDK paths must be absolute local drive paths without alternate streams.'
    }
    $full = [IO.Path]::GetFullPath($Path)
    if ([IO.DriveInfo]::new([IO.Path]::GetPathRoot($full)).DriveType -ne [IO.DriveType]::Fixed) {
        throw 'SDK paths must be on fixed local drives.'
    }
    $item = Get-Item -LiteralPath $full -Force
    if ($item.PSIsContainer -ne $Directory -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Expected a regular SDK file or directory, not a reparse point.'
    }
    $parent = if ($Directory) { $item.Parent } else { $item.Directory }
    while ($parent) {
        if ($parent.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'SDK path crosses a reparse point.' }
        $parent = $parent.Parent
    }
    $item
}

function Get-SdkSha([byte[]]$Bytes) {
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($Bytes))
}

function Read-SdkPinned([string]$Path, [string]$Sha, [int]$Limit) {
    $item = Get-LocalSdkItem $Path $false
    $stream = [IO.File]::Open($item.FullName, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        if ($stream.Length -lt 1 -or $stream.Length -gt $Limit) { throw ('Unexpected SDK input length: ' + $item.Name) }
        $bytes = [byte[]]::new([int]$stream.Length)
        $stream.ReadExactly($bytes, 0, $bytes.Length)
        if ((Get-SdkSha $bytes) -cne $Sha) { throw ('SDK SHA-256 mismatch: ' + $item.Name) }
        ,$bytes
    } finally { $stream.Dispose() }
}

function Get-SdkProps([Text.Json.JsonElement]$Object, [string[]]$Fields) {
    if ($Object.ValueKind -ne [Text.Json.JsonValueKind]::Object) { throw 'Expected SDK pin object.' }
    $props = [ordered]@{}
    foreach ($p in $Object.EnumerateObject()) {
        if ($p.Name -cnotin $Fields -or $props.Contains($p.Name)) { throw 'Unknown or repeated SDK pin field.' }
        $props[$p.Name] = $p.Value
    }
    if ($props.Count -ne $Fields.Count) { throw 'Missing SDK pin field.' }
    $props
}

function Read-SdkPins([byte[]]$Bytes, [string[]]$Names, [string]$Format) {
    $text = [Text.UTF8Encoding]::new($false, $true).GetString($Bytes)
    $doc = [Text.Json.JsonDocument]::Parse($text)
    try {
        $p = Get-SdkProps $doc.RootElement @('format', 'source', 'version', 'target', 'abi_version', 'sha256')
        if ($p.format.GetString() -cne $Format -or
            $p.source.GetString() -cnotmatch '^[0-9a-f]{40}$' -or
            $p.version.GetString() -cnotmatch '^(?:0|[1-9][0-9]{0,8})(?:\.(?:0|[1-9][0-9]{0,8})){2}$' -or
            $p.target.GetString() -cne 'x86_64-pc-windows-msvc' -or $p.abi_version.GetRawText() -cne '2') {
            throw 'Unsupported SDK source, release version, target, or ABI.'
        }
        $shas = Get-SdkProps $p.sha256 $Names
        $pins = [ordered]@{ source = $p.source.GetString(); version = $p.version.GetString(); files = [ordered]@{} }
        foreach ($name in $Names) {
            $v = $shas[$name].GetString()
            if ($v -cnotmatch '^[A-F0-9]{64}$') { throw 'Invalid SDK SHA-256 pin.' }
            $pins.files[$name] = $v
        }
        $pins
    } finally { $doc.Dispose() }
}

function Confirm-SdkDll([byte[]]$Bytes) {
    if ($Bytes.Length -lt 512 -or [BitConverter]::ToUInt16($Bytes, 0) -ne 0x5A4D) { throw 'SDK DLL must be AMD64 PE32+.' }
    $pe = [long][BitConverter]::ToUInt32($Bytes, 60)
    if ($pe -lt 64 -or $pe + 24 -gt $Bytes.Length -or [BitConverter]::ToUInt32($Bytes, $pe) -ne 0x4550 -or
        [BitConverter]::ToUInt16($Bytes, $pe + 4) -ne 0x8664) { throw 'SDK DLL must be AMD64 PE32+.' }
    $opt = [BitConverter]::ToUInt16($Bytes, $pe + 20)
    $flags = [BitConverter]::ToUInt16($Bytes, $pe + 22)
    if ($opt -lt 112 -or $pe + 24 + $opt -gt $Bytes.Length -or
        [BitConverter]::ToUInt16($Bytes, $pe + 24) -ne 0x20B -or ($flags -band 0x2002) -ne 0x2002) {
        throw 'SDK DLL must have the AMD64 PE32+ executable DLL role.'
    }
}

function Get-SdkDeclaredImports([string]$Header, [string]$Prefix = "wang_embed_") {
    # This is a check for our authenticated, size-bounded public SDK header,
    # not a C parser. Every wang_embed_ identifier must be a recognized
    # public declaration using the v1 header's existing return shapes.
    $regex = [Text.RegularExpressions.RegexOptions]::CultureInvariant
    $timeout = [TimeSpan]::FromSeconds(1)
    $source = [regex]::Replace($Header, '/\*[\s\S]*?\*/|//[^\r\n]*', ' ', $regex, $timeout)
    $pattern = '(?m)^[ \t]*(?:u?int(?:32|64)_t|WangEngine[ \t]*\*|void)[ \t]+(' + $Prefix + '[a-z0-9_]+)[ \t]*\([^;{}]*\)[ \t]*;[ \t]*\r?$'
    $declared = [Collections.Generic.List[string]]::new()
    $unique = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($match in [regex]::Matches($source, $pattern, $regex, $timeout)) {
        $symbol = $match.Groups[1].Value
        if (!$unique.Add($symbol)) { throw 'Duplicate Wang public SDK declaration.' }
        $declared.Add($symbol)
    }
    $mentions = [regex]::Matches($source, '\b' + $Prefix + '[A-Za-z0-9_]*\b', $regex, $timeout)
    if (!$declared.Count -or $mentions.Count -ne $declared.Count) {
        throw 'Unsupported Wang public SDK declaration format.'
    }
    foreach ($match in $mentions) {
        if (!$unique.Contains($match.Value)) { throw 'Unrecognized Wang public SDK declaration.' }
    }
    ,$declared.ToArray()
}

function Confirm-SdkImportLibrary([byte[]]$Bytes, [string[]]$Declared, [string]$Dll = "wang_embed.dll", [string]$Prefix = "wang_embed_", [string[]]$Exact = @()) {
    $ascii = [Text.Encoding]::ASCII
    if ($Bytes.Length -lt 68 -or $ascii.GetString($Bytes, 0, 8) -cne ('!<arch>' + [char]10)) {
        throw 'SDK .dll.lib must be an AMD64 MSVC import archive.'
    }
    $i = [long]8
    $members = 0
    $linker = 0
    $descriptors = 0
    $symbols = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    while ($i -lt $Bytes.Length) {
        $members += 1
        if ($members -gt 4096 -or $i + 60 -gt $Bytes.Length -or $Bytes[$i + 58] -ne 96 -or $Bytes[$i + 59] -ne 10) {
            throw 'Invalid SDK import archive member header.'
        }
        $name = $ascii.GetString($Bytes, [int]$i, 16).TrimEnd()
        $raw = $ascii.GetString($Bytes, [int]$i + 48, 10).Trim()
        if ($raw -cnotmatch '^[0-9]{1,9}$') { throw 'Invalid SDK import member size.' }
        $len = [long]$raw
        $at = $i + 60
        $end = $at + $len
        if ($end -gt $Bytes.Length -or $len -lt 1 -or
            (($len -band 1) -and ($end -ge $Bytes.Length -or $Bytes[$end] -ne 10))) {
            throw 'SDK import member is outside its archive.'
        }
        if ($name -ceq '/' -and $members -le 2) { $linker += 1 }
        elseif ($name -ceq ($Dll + '/') -and $len -ge 20) {
            if ([BitConverter]::ToUInt16($Bytes, $at) -eq 0x8664) {
                if ($symbols.Count) { throw 'Unexpected SDK import descriptor order.' }
                $descriptors += 1
            } else {
                if ([BitConverter]::ToUInt16($Bytes, $at) -ne 0 -or [BitConverter]::ToUInt16($Bytes, $at + 2) -ne 0xFFFF -or
                    [BitConverter]::ToUInt16($Bytes, $at + 4) -ne 0 -or [BitConverter]::ToUInt16($Bytes, $at + 6) -ne 0x8664 -or
                    [long][BitConverter]::ToUInt32($Bytes, $at + 12) -ne $len - 20) {
                    throw 'SDK import member does not name an AMD64 short-import object.'
                }
                $symbolStart = [int]($at + 20)
                $split = [Array]::IndexOf($Bytes, [byte]0, $symbolStart, [int]($end - $symbolStart))
                if ($split -le $symbolStart -or $end - $split -ne ($Dll.Length + 2) -or
                    $Bytes[$end - 1] -ne 0 -or $ascii.GetString($Bytes, $split + 1, $Dll.Length) -cne $Dll) {
                    throw 'SDK import member targets a different DLL.'
                }
                $symbol = $ascii.GetString($Bytes, $symbolStart, $split - $symbolStart)
                if ($symbol -cnotmatch ('^' + $Prefix + '[a-z0-9_]+$') -or !$symbols.Add($symbol)) {
                    throw 'Unexpected or repeated Wang embed import symbol.'
                }
                if ($Exact.Count) {
                    # IMPORT_OBJECT_HEADER: CODE=0, NAME/NO_PREFIX/UNDECORATE=1/2/3
                    # in bits 2..4; all reserved bits must be zero. Our already
                    # checked host symbol syntax starts with w and has no @, so
                    # the two name transformations provably preserve its bytes.
                    $typeInfo = [BitConverter]::ToUInt16($Bytes, $at + 18)
                    if ($typeInfo -notin @(4, 8, 12)) {
                        throw 'Host SDK requires an exact named AMD64 code import; ordinal, alias, data and reserved forms are unsupported.'
                    }
                }
            }
        } else { throw 'Unexpected SDK import archive member; the static .lib is not supported.' }
        $i = $end + ($len -band 1)
    }
    if ($linker -ne 2 -or $descriptors -ne 3 -or $i -ne $Bytes.Length) { throw 'Expected MSVC Wang embed import descriptors.' }
    if ($Exact.Count) {
        if (!$symbols.SetEquals([string[]]$Exact)) { throw 'Unexpected or missing Wang host SDK import.' }
    } else {
        foreach ($required in @('wang_embed_abi_version', 'wang_embed_init_checked', 'wang_embed_eval', 'wang_embed_call',
            'wang_embed_register_host_fn', 'wang_embed_shutdown')) {
            if (!$symbols.Contains($required)) { throw ('SDK import library lacks ' + $required) }
        }
    }
    foreach ($symbol in $Declared) {
        if (!$symbols.Contains($symbol)) { throw ('SDK import library lacks declared C entry point ' + $symbol) }
    }
}

function Get-HostSdkRva([byte[]]$Bytes, [long]$Table, [int]$Count, [long]$Rva, [long]$Size, [switch]$Executable) {
    if ($Rva -le 0 -or $Size -lt 1 -or $Rva + $Size -gt 4294967296L) { throw 'Invalid host DLL RVA.' }
    $found = -1L
    for ($index = 0; $index -lt $Count; $index++) {
        $at = $Table + 40 * $index
        $address = [long][BitConverter]::ToUInt32($Bytes, $at + 12)
        $rawSize = [long][BitConverter]::ToUInt32($Bytes, $at + 16)
        $virtualSize = [long][BitConverter]::ToUInt32($Bytes, $at + 8)
        $raw = [long][BitConverter]::ToUInt32($Bytes, $at + 20)
        $delta = $Rva - $address
        if ($delta -lt 0 -or $delta -ge $rawSize) { continue }
        if ($found -ge 0 -or $raw -lt $Table + 40L * $Count -or
            $raw + $rawSize -gt $Bytes.Length -or $Size -gt [Math]::Min($rawSize, $virtualSize) - $delta) {
            throw 'Unsupported or ambiguous host DLL RVA mapping.'
        }
        if ($Executable -and !([BitConverter]::ToUInt32($Bytes, $at + 36) -band 0x20000000)) {
            throw 'Host DLL export must refer to executable section data.'
        }
        $found = $raw + $delta
    }
    if ($found -lt 0) { throw 'Host DLL RVA does not map to initialized section data.' }
    $found
}

function Get-HostSdkExportString([byte[]]$Bytes, [long]$Table, [int]$Count, [long]$Rva) {
    # Only bounded, unforwarded ASCII identities are part of this SDK role.
    for ($n = 1; $n -le 96; $n++) {
        $at = Get-HostSdkRva $Bytes $Table $Count $Rva $n
        $next = $Bytes[$at + $n - 1]
        if ($next -eq 0 -and $n -gt 1) {
            return [Text.Encoding]::ASCII.GetString($Bytes, $at, $n - 1)
        }
        if ($next -lt 33 -or $next -gt 126) { throw 'Invalid host DLL export identity.' }
    }
    throw 'Host DLL export identity is too long.'
}

function Confirm-HostSdkExports([byte[]]$Bytes, [string[]]$Expected) {
    # Confirm-SdkDll has already checked PE32+, AMD64, the optional-header
    # extent and DLL characteristics. This adds exact named entry points.
    $pe = [long][BitConverter]::ToUInt32($Bytes, 60)
    $optional = $pe + 24
    $optSize = [BitConverter]::ToUInt16($Bytes, $pe + 20)
    $count = [BitConverter]::ToUInt16($Bytes, $pe + 6)
    $table = $optional + $optSize
    if ($optSize -lt 120 -or $count -lt 1 -or $count -gt 96 -or $table + 40L * $count -gt $Bytes.Length -or
        [BitConverter]::ToUInt32($Bytes, $optional + 108) -lt 1) {
        throw 'Unsupported host DLL section or export layout.'
    }
    $exportRva = [long][BitConverter]::ToUInt32($Bytes, $optional + 112)
    $exportSize = [long][BitConverter]::ToUInt32($Bytes, $optional + 116)
    if ($exportSize -lt 40) { throw 'Host DLL lacks its export directory.' }
    $dir = Get-HostSdkRva $Bytes $table $count $exportRva $exportSize
    if ([BitConverter]::ToUInt32($Bytes, $dir + 20) -ne $Expected.Length -or
        [BitConverter]::ToUInt32($Bytes, $dir + 24) -ne $Expected.Length -or
        (Get-HostSdkExportString $Bytes $table $count ([BitConverter]::ToUInt32($Bytes, $dir + 12))) -cne 'wang_host.dll') {
        throw 'Host DLL export role differs from the pinned SDK roster.'
    }
    $functions = Get-HostSdkRva $Bytes $table $count ([BitConverter]::ToUInt32($Bytes, $dir + 28)) (4 * $Expected.Length)
    $names = Get-HostSdkRva $Bytes $table $count ([BitConverter]::ToUInt32($Bytes, $dir + 32)) (4 * $Expected.Length)
    $ordinals = Get-HostSdkRva $Bytes $table $count ([BitConverter]::ToUInt32($Bytes, $dir + 36)) (2 * $Expected.Length)
    $unique = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $ord = [Collections.Generic.HashSet[int]]::new()
    $previous = ''
    for ($i = 0; $i -lt $Expected.Length; $i++) {
        $name = Get-HostSdkExportString $Bytes $table $count ([BitConverter]::ToUInt32($Bytes, $names + $i * 4))
        $position = [int][BitConverter]::ToUInt16($Bytes, $ordinals + $i * 2)
        if ($name -cnotin $Expected -or !$unique.Add($name) -or $position -ge $Expected.Length -or !$ord.Add($position)) {
            throw 'Unexpected or repeated host DLL export name or ordinal.'
        }
        # The PE loader locates a named export by binary search of the
        # lexical name-pointer table. This roster is strictly ASCII.
        if ($i -gt 0 -and [StringComparer]::Ordinal.Compare($previous, $name) -ge 0) {
            throw 'Host DLL name-pointer table is not in strict ASCII lexical order.'
        }
        $previous = $name
        $function = [long][BitConverter]::ToUInt32($Bytes, $functions + 4 * $position)
        if ($function -ge $exportRva -and $function -lt $exportRva + $exportSize) {
            throw 'Host SDK does not admit forwarded exports.'
        }
        $null = Get-HostSdkRva $Bytes $table $count $function 1 -Executable
    }
}

function Write-SdkZip([IO.DirectoryInfo]$Output, [string]$Name, $Files) {
    $dest = Join-Path $Output.FullName $Name
    if (Test-Path -LiteralPath $dest) { throw 'SDK output already exists; no replacement.' }
    $temp = Join-Path $Output.FullName ('.wang-sdk-' + [Guid]::NewGuid().ToString('N') + '.partial')
    $reserved = $false
    try {
        $out = [IO.File]::Open($temp, [IO.FileMode]::CreateNew, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
        $reserved = $true
        try {
            $zip = [IO.Compression.ZipArchive]::new($out, [IO.Compression.ZipArchiveMode]::Create, $true, [Text.Encoding]::UTF8)
            try {
                $stamp = [DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
                foreach ($leaf in $Files.Keys) {
                    $entry = $zip.CreateEntry($leaf, [IO.Compression.CompressionLevel]::NoCompression)
                    $entry.LastWriteTime = $stamp
                    $entry.ExternalAttributes = 0
                    $body = $entry.Open()
                    try { $body.Write($Files[$leaf], 0, $Files[$leaf].Length) } finally { $body.Dispose() }
                }
            } finally { $zip.Dispose() }
            $out.Flush($true)
            $out.Position = 0
            $zipSha = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($out))
        } finally { $out.Dispose() }
        # Same-directory non-replacing publication; another output is never removed.
        [IO.File]::Move($temp, $dest)
        $reserved = $false
        $zipSha
    } finally {
        if ($reserved) {
            try { [IO.File]::Delete($temp) } catch { Write-Warning 'Could not remove the owned SDK staging file.' }
        }
    }
}

if (!$IsWindows -or ![BitConverter]::IsLittleEndian) { throw 'This SDK packager only runs on Windows.' }
$limits = [ordered]@{ 'LICENSE' = 131072; 'wang_embed.dll' = 67108864; 'wang_embed.dll.lib' = 2097152; 'wang_embed.h' = 131072 }
$variant = 'wang-embed-sdk'
if ($Flavor -eq 'HostSession') {
    $variant = 'wang-host-session-sdk'
    $limits = [ordered]@{ 'LICENSE' = 131072; 'wang_host.dll' = 67108864; 'wang_host.dll.lib' = 2097152; 'wang_host_session.h' = 131072 }
}
$names = [string[]]@($limits.Keys)
$inputRoot = Get-LocalSdkItem $InputDir $true
$output = Get-LocalSdkItem $OutputDir $true
$approved = Get-LocalSdkItem $ApprovedInputs $false
if ($inputRoot.FullName.TrimEnd('\') -ieq $output.FullName.TrimEnd('\')) { throw 'SDK input and output directories must be distinct.' }
$children = @(Get-ChildItem -LiteralPath $inputRoot.FullName -Force)
if ($children.Count -ne $names.Length -or @($children | Where-Object { $_.Name -cnotin $names }).Count) {
    throw 'SDK input directory must contain only the DLL, import library, public header, and original LICENSE.'
}
$pins = Read-SdkPins (Read-SdkPinned $approved.FullName $ApprovedInputsSha256 8192) $names ($variant + '-inputs/1')
$name = $variant + '-' + $pins.version + '-x86_64-pc-windows-msvc.zip'
if (Test-Path -LiteralPath (Join-Path $output.FullName $name)) { throw 'SDK output already exists; no replacement.' }

$payload = [ordered]@{}
$records = [ordered]@{}
foreach ($leaf in $names) {
    $payload[$leaf] = Read-SdkPinned (Join-Path $inputRoot.FullName $leaf) $pins.files[$leaf] $limits[$leaf]
    $records[$leaf] = [ordered]@{ sha256 = $pins.files[$leaf]; bytes = $payload[$leaf].Length }
}
$utf8 = [Text.UTF8Encoding]::new($false, $true)
if ($Flavor -eq 'HostSession') {
    $session = [string[]]@('wang_host_session_abi_version', 'wang_host_session_create', 'wang_host_session_tick',
        'wang_host_session_apply', 'wang_host_session_drop')
    $all = [string[]](@('wang_host_abi_version', 'wang_host_run', 'wang_host_run_watch') + $session)
    Confirm-SdkDll $payload['wang_host.dll']
    Confirm-HostSdkExports $payload['wang_host.dll'] $all
    $header = $utf8.GetString($payload['wang_host_session.h'])
    if ($header -cnotmatch '(?m)^#define WANG_HOST_SESSION_H\r?$' -or
        $header -cnotmatch '(?m)^typedef uint64_t wang_host_session;\r?$') {
        throw 'Expected the standalone Wang host-session C header.'
    }
    $declared = Get-SdkDeclaredImports $header 'wang_host_session_'
    if ($declared.Length -ne $session.Length -or @($declared | Where-Object { $_ -cnotin $session }).Count) {
        throw 'Host SDK header does not declare the exact session API.'
    }
    Confirm-SdkImportLibrary $payload['wang_host.dll.lib'] $declared 'wang_host.dll' 'wang_host_' $all
} else {
    Confirm-SdkDll $payload['wang_embed.dll']
    $header = $utf8.GetString($payload['wang_embed.h'])
    if ($header -cnotmatch '(?m)^#define WANG_EMBED_ABI_VERSION 2\r?$' -or
        $header -cnotmatch '(?m)^int32_t wang_embed_init_checked\(') { throw 'Expected the public checked Wang C ABI v2 header.' }
    Confirm-SdkImportLibrary $payload['wang_embed.dll.lib'] (Get-SdkDeclaredImports $header)
}
$license = $utf8.GetString($payload['LICENSE'])
if (!$license.StartsWith('MIT License',[StringComparison]::Ordinal) -or
    !$license.Contains('The above copyright notice and this permission notice',[StringComparison]::Ordinal)) {
    throw 'Expected the repository MIT license notice.'
}
$manifest = [ordered]@{ format = ($variant + '/1'); source = $pins.source; version = $pins.version;
    target = 'x86_64-pc-windows-msvc'; abi_version = 2; license = 'MIT'; files = $records }
$payload['manifest.json'] = $utf8.GetBytes(($manifest | ConvertTo-Json -Compress -Depth 6) + [char]10)
$digest = Write-SdkZip $output $name $payload
[ordered]@{ format = ($variant + '-result/1'); archive = $name; sha256 = $digest } | ConvertTo-Json -Compress
