#Requires -Version 7.4
# Uses inert header/archive data only. No DLL/EXE is loaded, linked, or run.
[CmdletBinding(PositionalBinding = $false)]
param([Parameter(Mandatory)][string]$ScratchRoot)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or $ScratchRoot -cnotmatch '^[A-Za-z]:[\\/]' -or $ScratchRoot.Substring(2).Contains(':')) {
    throw 'Provide a fresh private Windows scratch path.'
}
$scratch = [IO.Path]::GetFullPath($ScratchRoot)
if (Test-Path -LiteralPath $scratch) { throw 'Refuse pre-existing scratch.' }
$ancestor = Get-Item -LiteralPath ([IO.Path]::GetDirectoryName($scratch)) -Force
if (!$ancestor.PSIsContainer -or [IO.DriveInfo]::new([IO.Path]::GetPathRoot($scratch)).DriveType -ne [IO.DriveType]::Fixed) {
    throw 'Private scratch must be below an existing fixed local directory.'
}
while ($ancestor) {
    if ($ancestor.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Scratch crosses a reparse point.' }
    $ancestor = $ancestor.Parent
}
[void](New-Item -ItemType Directory -Path $scratch)
$tool = Join-Path $PSScriptRoot '..\scripts\package-windows-embed-sdk.ps1'
$repo = Split-Path -Parent $PSScriptRoot
$inputDir = Join-Path $scratch 'inputs'
$outA = Join-Path $scratch 'a'
$outB = Join-Path $scratch 'b'
$outReject = Join-Path $scratch 'rejections'
[void](New-Item -ItemType Directory -Path $inputDir,$outA,$outB,$outReject)
$pin = Join-Path $scratch 'pins.json'
$utf8 = [Text.UTF8Encoding]::new($false,$true)
$ascii = [Text.Encoding]::ASCII
$fixtureSource = '0123456789abcdef0123456789abcdef01234567'
# Independent fixture contract for the checked-in header; do not generate
# these short-import names with the packager's declaration reader.
$required = @(
    'wang_embed_abi_version', 'wang_embed_init_checked', 'wang_embed_shutdown',
    'wang_embed_eval', 'wang_embed_load_bytecode', 'wang_embed_call', 'wang_embed_register_host_fn',
    'wang_embed_hot_reload', 'wang_embed_set_error_cb',
    'wang_embed_record_preflight', 'wang_embed_record_export', 'wang_embed_record_migrate', 'wang_embed_record_import',
    'wang_embed_value_new_list', 'wang_embed_value_new_map', 'wang_embed_value_new_obj',
    'wang_embed_value_kind', 'wang_embed_value_len', 'wang_embed_value_get_index', 'wang_embed_value_get_key',
    'wang_embed_value_retain_index', 'wang_embed_value_retain_key', 'wang_embed_value_set_index',
    'wang_embed_value_set_key', 'wang_embed_value_push', 'wang_embed_value_next', 'wang_embed_value_release',
    'wang_embed_result_handle'
)
$fixed = @('LICENSE','wang_embed.dll','wang_embed.dll.lib','wang_embed.h')

function Eq($A,$B,[string]$Label) {
    if ($A -cne $B) { throw "$Label differs" }
}
function Sha([byte[]]$Bytes) { [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($Bytes)) }
function Set8([byte[]]$Bytes,[int]$At,[byte[]]$From) { [Array]::Copy($From,0,$Bytes,$At,$From.Length) }

function InertPe([UInt16]$Machine) {
    $b = [byte[]]::new(512)
    Set8 $b 0 ([BitConverter]::GetBytes([uint16]0x5A4D))
    Set8 $b 60 ([BitConverter]::GetBytes([uint32]64))
    Set8 $b 64 ([BitConverter]::GetBytes([uint32]0x4550))
    Set8 $b 68 ([BitConverter]::GetBytes($Machine))
    Set8 $b 84 ([BitConverter]::GetBytes([uint16]240))
    Set8 $b 86 ([BitConverter]::GetBytes([uint16]0x2002))
    Set8 $b 88 ([BitConverter]::GetBytes([uint16]0x20B))
    ,$b
}

function ArMember([IO.MemoryStream]$Stream,[string]$Name,[byte[]]$Body) {
    $head = $Name.PadRight(16) + (' ' * 32) + $Body.Length.ToString([Globalization.CultureInfo]::InvariantCulture).PadRight(10) + [char]96 + [char]10
    $Stream.Write($ascii.GetBytes($head),0,60)
    $Stream.Write($Body,0,$Body.Length)
    if ($Body.Length % 2) { $Stream.WriteByte(10) }
}

function InertImport([string]$Provider = 'wang_embed.dll',[switch]$Static) {
    $a = [IO.MemoryStream]::new()
    try {
        $magic=$ascii.GetBytes('!<arch>' + [char]10)
        $a.Write($magic,0,$magic.Length)
        ArMember $a '/' ([byte[]]@(0))
        ArMember $a '/' ([byte[]]@(0))
        $descriptor = [byte[]]::new(20)
        Set8 $descriptor 0 ([BitConverter]::GetBytes([uint16]0x8664))
        if ($Static) {
            ArMember $a 'plain.obj/' $descriptor
        } else {
            foreach ($i in 1..3) { ArMember $a 'wang_embed.dll/' $descriptor }
            foreach ($symbol in $required) {
                $names = $ascii.GetBytes($symbol + [char]0 + $Provider + [char]0)
                $body = [byte[]]::new(20 + $names.Length)
                Set8 $body 2 ([BitConverter]::GetBytes([uint16]0xFFFF))
                Set8 $body 6 ([BitConverter]::GetBytes([uint16]0x8664))
                Set8 $body 12 ([BitConverter]::GetBytes([uint32]$names.Length))
                Set8 $body 20 $names
                ArMember $a 'wang_embed.dll/' $body
            }
        }
        ,$a.ToArray()
    } finally { $a.Dispose() }
}

function UpdatePins {
    $shas=[ordered]@{}
    foreach($name in $fixed){$shas[$name]=(Get-FileHash -LiteralPath (Join-Path $inputDir $name)).Hash}
    $p=[ordered]@{format='wang-embed-sdk-inputs/1';source=$fixtureSource;version='1.2.3';target='x86_64-pc-windows-msvc';abi_version=2;sha256=$shas}
    [IO.File]::WriteAllText($pin,($p | ConvertTo-Json -Compress -Depth 5),$utf8)
    (Get-FileHash -LiteralPath $pin).Hash
}

function InvokePack([string]$PinHash,[string]$Destination) {
    & $tool -InputDir $inputDir -ApprovedInputs $pin -ApprovedInputsSha256 $PinHash -OutputDir $Destination
}

function Refuse([string]$PinHash,[string]$Destination,[string]$Message) {
    $reject = $null
    try { [void](InvokePack $PinHash $Destination) } catch { $reject = $_.Exception.Message }
    if (!$reject -or !$reject.Contains($Message,[StringComparison]::Ordinal)) { throw "Expected refusal: $Message; received: $reject" }
    Eq @(Get-ChildItem -LiteralPath $outReject -Force).Count 0 'No output for rejected inputs'
}

$dll = Join-Path $inputDir 'wang_embed.dll'
$import = Join-Path $inputDir 'wang_embed.dll.lib'
$h = Join-Path $inputDir 'wang_embed.h'
[IO.File]::Copy((Join-Path $repo 'LICENSE'),(Join-Path $inputDir 'LICENSE'),$false)
[IO.File]::Copy((Join-Path (Join-Path $repo 'examples\embed') 'wang_embed.h'),$h,$false)
[byte[]]$header = [IO.File]::ReadAllBytes($h)
[IO.File]::WriteAllBytes($dll,(InertPe 0x8664))
[IO.File]::WriteAllBytes($import,(InertImport))
$pinSha = UpdatePins
$a = (InvokePack $pinSha $outA) | ConvertFrom-Json
[IO.File]::SetLastWriteTimeUtc($h,[DateTime]::new(2014,4,7,0,0,0,[DateTimeKind]::Utc))
$b = (InvokePack $pinSha $outB) | ConvertFrom-Json
Eq $a.format 'wang-embed-sdk-result/1' 'Output schema'
Eq $a.archive 'wang-embed-sdk-1.2.3-x86_64-pc-windows-msvc.zip' 'Fixed SDK filename'
$zipA = Join-Path $outA $a.archive
$zipB = Join-Path $outB $b.archive
Eq $a.sha256 ((Get-FileHash -LiteralPath $zipA).Hash) 'Output A digest'
Eq $b.sha256 ((Get-FileHash -LiteralPath $zipB).Hash) 'Output B digest'
Eq $a.sha256 $b.sha256 'Repeat packaging from the same approved bytes'
'PASS deterministic bytes and input timestamp independence'

$zip = [IO.Compression.ZipFile]::OpenRead($zipA)
try {
    Eq ($zip.Entries.FullName -join '|') (($fixed + @('manifest.json')) -join '|') 'Entry order/only fixed basenames'
    foreach ($entry in $zip.Entries) {
        Eq ($entry.LastWriteTime.ToString('yyyy-MM-dd HH:mm:ss',[Globalization.CultureInfo]::InvariantCulture)) '2000-01-01 00:00:00' 'ZIP date'
        Eq $entry.ExternalAttributes 0 'ZIP attributes'
        $stream = $entry.Open()
        $ms = [IO.MemoryStream]::new()
        try {
            $stream.CopyTo($ms)
            $out = $ms.ToArray()
            if ($entry.FullName -ceq 'manifest.json') {
                $m=$utf8.GetString($out) | ConvertFrom-Json -AsHashtable
                Eq $m.format 'wang-embed-sdk/1' 'Manifest format'
                Eq $m.source $fixtureSource 'Exact independent source'
                Eq $m.version '1.2.3' 'Version'
                Eq $m.abi_version 2 'ABI'
                Eq $m.target 'x86_64-pc-windows-msvc' 'Target'
                Eq $m.license 'MIT' 'License family'
                Eq ($m.files.Keys -join '|') ($fixed -join '|') 'Manifest payload order'
                foreach ($key in $fixed) {
                    $f=Get-Item -LiteralPath (Join-Path $inputDir $key)
                    Eq $m.files[$key].bytes $f.Length 'Manifest input length'
                    Eq $m.files[$key].sha256 ((Get-FileHash -LiteralPath $f.FullName).Hash) 'Manifest input pin'
                }
            } else { Eq (Sha $out) ((Get-FileHash -LiteralPath (Join-Path $inputDir $entry.FullName)).Hash) 'Unchanged payload bytes' }
        } finally { $ms.Dispose(); $stream.Dispose() }
    }
} finally { $zip.Dispose() }
'PASS fixed entries, checked ABI manifest, and exact MIT notice'

Refuse $pinSha $outA 'SDK output already exists'
Eq (Get-FileHash -LiteralPath $zipA).Hash $a.sha256 'Existing SDK never replaced'
Eq @(Get-ChildItem -LiteralPath $outA -Force).Count 1 'No temp residue on refusal'
'PASS no replacement'

Refuse ('0' * 64) $outReject 'SDK SHA-256 mismatch: pins.json'
'PASS mandatory reviewed pin digest'
$originalPins = [IO.File]::ReadAllText($pin)
[IO.File]::WriteAllText($pin,($originalPins.Insert(1,'"format":"wang-embed-sdk-inputs/1",')),$utf8)
Refuse ((Get-FileHash -LiteralPath $pin).Hash) $outReject 'Unknown or repeated SDK pin field'
'PASS duplicate pin refused'
$pinSha = UpdatePins
[IO.File]::WriteAllBytes($h,[byte[]](21,22,23))
Refuse $pinSha $outReject 'SDK SHA-256 mismatch: wang_embed.h'
[IO.File]::WriteAllBytes($h,$header)
'PASS stale header refused'
[IO.File]::WriteAllBytes($dll,(InertPe 0xAA64))
Refuse (UpdatePins) $outReject 'SDK DLL must be AMD64 PE32+'
[IO.File]::WriteAllBytes($dll,(InertPe 0x8664))
'PASS other architecture refused'
[IO.File]::WriteAllBytes($import,(InertImport -Static))
Refuse (UpdatePins) $outReject 'the static .lib is not supported'
'PASS renamed static archive refused'
[IO.File]::WriteAllBytes($import,(InertImport -Provider 'not_embed.dll'))
Refuse (UpdatePins) $outReject 'SDK import member targets a different DLL'
[IO.File]::WriteAllBytes($import,(InertImport))
'PASS different provider refused'
[IO.File]::WriteAllText((Join-Path $inputDir 'unexpected.txt'),'not an SDK input',$utf8)
Refuse (UpdatePins) $outReject 'SDK input directory must contain only'
'PASS arbitrary sibling refused'
