#requires -Version 7.4
<#
.SYNOPSIS
Advisory production compile scope and compact status; never executes anything.
.EXAMPLE
./scripts/plan-windows-dev-compile.ps1 -Candidate $commit -Tree $tree -ChangedPath crates/wang-core/src/driver.rs
.EXAMPLE
./scripts/plan-windows-dev-compile.ps1 -Candidate $commit -Tree $tree -ChangedPath $paths -Json
.NOTES
Paths and source identity are caller assertions. Optional ReceiptJson is the
unaltered BOM-free UTF-8 metadata-bank summary text obtained by the caller;
ReceiptSha256 is the independently supplied file digest, never taken from
the summary itself. ReceiptCandidateRoot is the caller's independently known
checkout root. Reported outcomes are aggregate claims, not independently
verified subreceipts. This is not an admission, process or release validator.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Candidate,
    [Parameter(Mandatory)][string]$Tree,
    [Parameter(Mandatory)][AllowEmptyCollection()][string[]]$ChangedPath,
    [string]$ReceiptJson,
    [string]$ReceiptSha256,
    [string]$ReceiptCandidateRoot,
    [switch]$Json
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ordinal = [StringComparer]::Ordinal
$ignoreCase = [StringComparer]::OrdinalIgnoreCase

function Need([bool]$Condition, [string]$Reason) { if (!$Condition) { throw $Reason } }
function IsOid([string]$Value) { $Value -cmatch '\A[0-9a-f]{40}\z' -and $Value -cne ('0' * 40) }
function IsSha([string]$Value) { $Value -cmatch '\A[0-9A-Fa-f]{64}\z' -and $Value -cne ('0' * 64) }

function SafePath([string]$Path) {
    if ($Path.Length -gt 240 -or $Path -cnotmatch '\A[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)*\z') { return $false }
    foreach ($part in $Path.Split('/')) {
        if ($part.Length -gt 96 -or $part.EndsWith('.') -or $part -ieq '.git' -or
            $part -match '\A(?:con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\.|\z)') { return $false }
    }
    return $true
}

Need ((IsOid $Candidate) -and (IsOid $Tree)) 'Expected an exact candidate commit and tree.'
Need ($ChangedPath.Count -le 128) 'At most 128 asserted changed paths.'
$seen = [Collections.Generic.HashSet[string]]::new($ignoreCase)
$paths = [Collections.Generic.SortedSet[string]]::new($ordinal)
foreach ($path in $ChangedPath) {
    Need ((SafePath $path) -and $seen.Add($path)) 'Unsafe, repeated or case-ambiguous changed path.'
    [void]$paths.Add($path)
}
$cli = [Collections.Generic.List[string]]::new()
$review = [Collections.Generic.List[object]]::new()

function Review([string]$Path, [string]$Reason) {
    $review.Add([ordered]@{path=$Path; reason=$Reason})
}

foreach ($path in $paths) {
    if ($path -cmatch '\A(?:Cargo\.(?:toml|lock)|rust-toolchain(?:\.toml)?|\.cargo/config(?:\.toml)?)\z') {
        $cli.Add($path)
        Review $path 'workspace-config-other-targets-not-covered'
        continue
    }
    if ($path -cmatch '\A(?:crates/(?:wang-cli|wang-core|wang-aot)/(?:src/.+|Cargo\.toml|build\.rs)|crates/wang-aot/(?:assets|build_support)/.+)\z') {
        $cli.Add($path)
        if ($path -cmatch '\Acrates/wang-core/') { Review $path 'core-consumers-outside-stock-cli-not-covered' }
        if ($path -cmatch '\Acrates/wang-aot/.+\.(?:c|h|asm|obj)\z') {
            Review $path 'metadata-does-not-qualify-native-runtime'
        }
        continue
    }
    if ($path -cmatch '\Acrates/wang-embed/(?:src/.+|Cargo\.toml|build\.rs)\z') {
        Review $path 'ordinary-embed-not-covered'
        continue
    }
    if ($path -cmatch '\A(?:crates/[^/]+/(?:tests|benches|examples)/|(?:docs|openspec|tests)/|[^/]+\.md\z)') { continue }
    Review $path 'outside-reviewed-production-scope'
}

# These are labels and suggested argv only. The external compiler owner still
# checks graph, feature/profile, source custody, environment and authorization.
$targets = [ordered]@{
    cli = [ordered]@{
        package='wang-cli'; target='bin:wang'; features=@(); paths=$cli.ToArray()
        dependency_packages=@('wang-core','wang-aot')
        argv=@('check','-p','wang-cli','--bin','wang','--locked','--offline','-j1','--message-format=json')
    }
}
$units = @{
    cli = @(
        @('core','wang-core','src/lib.rs',''),
        @('aot','wang-aot','src/lib.rs',''),
        @('stock_cli','wang-cli','src/main.rs','')
    )
}

function RejectDuplicateKeys([Text.Json.JsonElement]$Node) {
    if ($Node.ValueKind -eq [Text.Json.JsonValueKind]::Object) {
        $keys = [Collections.Generic.HashSet[string]]::new($ignoreCase)
        foreach ($member in $Node.EnumerateObject()) {
            Need ($keys.Add($member.Name)) 'Duplicate or case-ambiguous summary key.'
            RejectDuplicateKeys $member.Value
        }
    } elseif ($Node.ValueKind -eq [Text.Json.JsonValueKind]::Array) {
        foreach ($child in $Node.EnumerateArray()) { RejectDuplicateKeys $child }
    }
}

function Get-Field([Text.Json.JsonElement]$Object, [string]$Name, [string]$Kind) {
    $value = [Text.Json.JsonElement]::new()
    Need ($Object.ValueKind -eq [Text.Json.JsonValueKind]::Object -and $Object.TryGetProperty($Name,[ref]$value) -and
        $value.ValueKind.ToString() -ceq $Kind) 'Unexpected compiler summary field.'
    return $value
}

function Flag([Text.Json.JsonElement]$Object, [string]$Name) {
    $value = [Text.Json.JsonElement]::new()
    Need ($Object.ValueKind -eq [Text.Json.JsonValueKind]::Object -and $Object.TryGetProperty($Name,[ref]$value) -and
        $value.ValueKind -in @([Text.Json.JsonValueKind]::True,[Text.Json.JsonValueKind]::False)) 'Expected a summary boolean.'
    return $value.GetBoolean()
}

function Number([Text.Json.JsonElement]$Object, [string]$Name) {
    $value = 0L
    $element = Get-Field $Object $Name 'Number'
    Need ($element.TryGetInt64([ref]$value)) 'Expected a summary integer.'
    return $value
}

function Text([Text.Json.JsonElement]$Object, [string]$Name) { return (Get-Field $Object $Name 'String').GetString() }

function Normalize-LocalDrivePath([string]$Path) {
    Need ($Path.Length -le 480) 'Oversized compiler path.'
    $local = $Path.Replace('\','/')
    if ($local.StartsWith('//?/',[StringComparison]::Ordinal)) { $local = $local.Substring(4) }
    Need ($local -cmatch '\A[A-Za-z]:/[A-Za-z0-9_. -]+(?:/[A-Za-z0-9_. -]+)*\z') 'Not a normal absolute local drive path.'
    foreach ($part in $local.Substring(3).Split('/')) {
        Need ($part.Length -le 96 -and !$part.EndsWith(' ') -and !$part.EndsWith('.') -and
            $part -ine '.git' -and $part -notmatch '\A(?:con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\.|\z)') 'Unsafe compiler path component.'
    }
    return $local.Substring(0,1).ToUpperInvariant() + $local.Substring(1)
}

function Unit(
    [Text.Json.JsonElement]$Row, [string]$CandidateRoot, [string]$Crate, [string]$Source, [string]$Feature
) {
    # The independently supplied candidate root must match every observed
    # fixed crate path. Labels are never opened nor emitted.
    $manifest = Normalize-LocalDrivePath (Text $Row 'manifest')
    $sourceName = Normalize-LocalDrivePath (Text $Row 'source')
    Need ($manifest -ceq "$CandidateRoot/crates/$Crate/Cargo.toml" -and
        $sourceName -ceq "$CandidateRoot/crates/$Crate/$Source" -and
        !(Flag $Row 'profile_test')) 'Wrong candidate root or production target.'
    $features = Get-Field $Row 'features' 'Array'
    $expected = if ($Feature) { 1 } else { 0 }
    Need ($features.GetArrayLength() -eq $expected) 'Unexpected captured feature selection.'
    foreach ($item in $features.EnumerateArray()) {
        Need ($item.ValueKind -eq [Text.Json.JsonValueKind]::String -and $item.GetString() -ceq $Feature) 'Unexpected captured feature.'
    }
}

function Summarize([Text.Json.JsonElement]$Terminal, [string]$Role, [string]$CandidateRoot) {
    $missing = [Text.Json.JsonElement]::new()
    if (!$Terminal.TryGetProperty($Role,[ref]$missing)) { return [ordered]@{status='unrun'} }
    $row = Get-Field $Terminal $Role 'Object'
    $exitCode = Number $row 'exit'
    $compilerPid = Number $row 'pid'
    Need ($compilerPid -gt 0 -and $compilerPid -le [int]::MaxValue -and (IsSha (Text $row 'job_sha')) -and
        (IsSha (Text $row 'receipt_sha'))) 'Missing captured compiler receipt identity.'
    $active = Number $row 'active'
    $natural = Flag $row 'natural'
    $eof = Flag $row 'dual_eof'
    $contained = Flag $row 'run_after_containment'
    $helper = [Text.Json.JsonElement]::new()
    Need ($row.TryGetProperty('ancillary_pid',[ref]$helper)) 'Expected ancillary disposition.'
    $helperPid = if ($helper.ValueKind -eq [Text.Json.JsonValueKind]::Null) { 0 } else { Number $row 'ancillary_pid' }
    if (!$contained -or !$eof -or $active -ne 0 -or
        $helperPid -lt 0 -or $helperPid -gt [int]::MaxValue -or $helperPid -eq $compilerPid -or
        ($natural -and $helperPid -ne 0)) {
        return [ordered]@{status='unattested'}
    }
    if (!$natural -and ($helperPid -eq 0 -or $exitCode -ne 0)) {
        return [ordered]@{status='unattested'}
    }
    $observed = Get-Field $row 'targets' 'Object'
    $count = 0
    foreach ($member in $observed.EnumerateObject()) { $count++ }
    $matched = 0
    foreach ($unit in $units[$Role]) {
        $value = [Text.Json.JsonElement]::new()
        if ($observed.TryGetProperty($unit[0],[ref]$value)) {
            Unit $value $CandidateRoot $unit[1] $unit[2] $unit[3]
            $matched++
        }
    }
    Need ($matched -gt 0 -and $matched -eq $count -and
        ($exitCode -ne 0 -or $matched -eq $units[$Role].Count)) 'Unknown, unbound or incomplete captured target set.'
    if ($exitCode -ne 0) { return [ordered]@{status='reported-fail'; exit=$exitCode} }
    # Even a consistent zero exit and distinct ancillary PID do not prove
    # the separately approved owner exception. Keep it distinct from green.
    if (!$natural) { return [ordered]@{status='reported-qualified'; reason='needs-owner-evidence'} }
    return [ordered]@{status='reported-pass'; exit=0}
}

$reports = @{cli=[ordered]@{status='unrun'}}
$receipt = 'not-supplied'
$hasText = $PSBoundParameters.ContainsKey('ReceiptJson')
$hasDigest = $PSBoundParameters.ContainsKey('ReceiptSha256')
$hasRoot = $PSBoundParameters.ContainsKey('ReceiptCandidateRoot')
if ($hasText -or $hasDigest -or $hasRoot) {
    $document = $null
    try {
        Need ($hasText -and $hasDigest -and $hasRoot -and (IsSha $ReceiptSha256) -and
            $ReceiptJson.Length -ge 1 -and $ReceiptJson.Length -le 32768) 'Expected bounded summary text, independent SHA and candidate root.'
        $expectedRoot = Normalize-LocalDrivePath $ReceiptCandidateRoot
        $bytes = [Text.UTF8Encoding]::new($false,$true).GetBytes($ReceiptJson)
        Need ($bytes.Length -le 32768 -and [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)) -ieq
            $ReceiptSha256) 'Summary size or exact SHA mismatch.'
        $options = [Text.Json.JsonDocumentOptions]::new()
        $options.MaxDepth = 12
        $document = [Text.Json.JsonDocument]::Parse($ReceiptJson,$options)
        $root = $document.RootElement
        RejectDuplicateKeys $root
        Need ((Text $root 'source') -ceq $Candidate -and (Text $root 'tree') -ceq $Tree -and
            (Flag $root 'no_test_no_linked_product_no_runtime')) 'Summary source, tree or execution scope mismatch.'
        $terminal = Get-Field $root 'terminal' 'Object'
        $receipt = 'caller-pinned-compiler-summary'
        foreach ($role in $targets.Keys) {
            if (!$targets[$role].paths.Count) { continue }
            try { $reports[$role] = Summarize $terminal $role $expectedRoot }
            catch { $reports[$role] = [ordered]@{status='unattested'} }
        }
    } catch {
        # Never emit decoder exceptions or caller text, which may contain
        # private paths or credentials. No unknown summary becomes a pass.
        $receipt = 'invalid-or-mismatched'
        foreach ($role in $targets.Keys) { $reports[$role] = [ordered]@{status='unattested'} }
    } finally { if ($null -ne $document) { $document.Dispose() } }
}

$planned = @(foreach ($role in $targets.Keys) {
    if (!$targets[$role].paths.Count) { continue }
    [ordered]@{role=$role; target=$targets[$role]; compile=$reports[$role]}
})
if ($Json) {
    [ordered]@{
        format='wang-windows-dev-compile/1'; candidate=$Candidate; tree=$Tree
        scope='asserted-paths'; paths=@($paths); planned=$planned; review=$review.ToArray()
        receipts=$receipt; executed=$false; release_evidence=$false
    } | ConvertTo-Json -Depth 8 -Compress
} else {
    $status = if ($planned.Count) { ($planned | ForEach-Object { $_.role + '=' + $_.compile.status }) -join ' ' } else { 'no production role' }
    'Compile-only: {0}; {1} changed, {2} review; receipt={3}; no checks run here.' -f $status,$paths.Count,$review.Count,$receipt
}
