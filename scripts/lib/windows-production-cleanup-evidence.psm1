# Read-only receipt comparison. This module cannot create an owner or retire anything.
Set-StrictMode -Version Latest

function Exact-Object($Value, [string[]]$Names) {
    if ($Value.ValueKind -ne [Text.Json.JsonValueKind]::Object) { throw 'object expected' }
    $map = [Collections.Generic.Dictionary[string,Text.Json.JsonElement]]::new([StringComparer]::Ordinal)
    foreach ($field in $Value.EnumerateObject()) {
        if ($field.Name -cnotin $Names -or !$map.TryAdd($field.Name, $field.Value)) {
            throw 'unexpected or duplicate field'
        }
    }
    if ($map.Count -ne $Names.Count) { throw 'missing field' }
    return ,$map
}

function Need([bool]$Condition) {
    if (!$Condition) { throw 'evidence mismatch' }
}

function Json-String($Value) {
    Need ($Value.ValueKind -eq [Text.Json.JsonValueKind]::String)
    return $Value.GetString()
}

function Json-Int($Value) {
    Need ($Value.ValueKind -eq [Text.Json.JsonValueKind]::Number)
    return $Value.GetInt64()
}

function Json-True($Value) {
    Need ($Value.ValueKind -eq [Text.Json.JsonValueKind]::True)
}

function Json-Strings($Value, [int]$Limit) {
    Need ($Value.ValueKind -eq [Text.Json.JsonValueKind]::Array -and $Value.GetArrayLength() -le $Limit)
    foreach ($v in $Value.EnumerateArray()) { Json-String $v }
}

function Is-PinnedSha([string]$Value) {
    return ($Value -cmatch '\A[A-F0-9]{64}\z' -and $Value -cne ('0' * 64))
}

function Open-Receipt([byte[]]$Bytes, [string]$Sha, [int]$Limit) {
    Need ($null -ne $Bytes -and $Bytes.Length -ge 2 -and $Bytes.Length -le $Limit)
    Need (Is-PinnedSha $Sha)
    # Snapshot after the bounds check so callers cannot change what is parsed after hashing.
    $copy = [byte[]]$Bytes.Clone()
    Need ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($copy)) -ceq $Sha)
    Need (!($copy.Length -ge 3 -and $copy[0] -eq 239 -and $copy[1] -eq 187 -and $copy[2] -eq 191))
    $strict = [Text.UTF8Encoding]::new($false, $true)
    $options = [Text.Json.JsonDocumentOptions]::new()
    $options.MaxDepth = 12
    return [Text.Json.JsonDocument]::Parse($strict.GetString($copy), $options)
}

function Local-Name([string]$Path) {
    # Pure spelling check: not a claim about the physical drive or reparse state.
    Need ($Path.Length -le 240 -and $Path -cmatch '\A[A-Z]:\\[A-Za-z0-9_. -]+(?:\\[A-Za-z0-9_. -]+)*\z')
    foreach ($name in $Path.Substring(3).Split('\')) {
        Need ($name.Trim() -ceq $name -and !$name.EndsWith('.') -and
            $name -notmatch '\A(?:CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\.|\z)')
    }
    return $Path
}

function Disjoint-Names([string[]]$Paths) {
    for ($i = 0; $i -lt $Paths.Count; $i++) {
        for ($j = $i + 1; $j -lt $Paths.Count; $j++) {
            $a = $Paths[$i]; $b = $Paths[$j]
            Need (!($a -ieq $b -or $a.StartsWith($b + '\', [StringComparison]::OrdinalIgnoreCase) -or
                $b.StartsWith($a + '\', [StringComparison]::OrdinalIgnoreCase)))
        }
    }
}

function Check-Targets($Node, [string]$Stage, [string]$Warm) {
    $layout = @{ core = @('wang-core', 'lib.rs', ''); aot = @('wang-aot', 'lib.rs', '');
        stock_cli = @('wang-cli', 'main.rs', '') }
    $rows = Exact-Object $Node @($layout.Keys)
    foreach ($key in $layout.Keys) {
        $row = Exact-Object $rows[$key] @('manifest','source','features','fresh','profile_test','filenames')
        $package, $leaf, $feature = $layout[$key]
        $root = $Stage + '\crates\' + $package
        Need ((Json-String $row['manifest']) -ceq ($root + '\Cargo.toml') -and
            (Json-String $row['source']) -ceq ($root + '\src\' + $leaf))
        $got = @(Json-Strings $row['features'] 1)
        if ($feature) { Need ($got.Count -eq 1 -and $got[0] -ceq $feature) }
        else { Need ($got.Count -eq 0) }
        Need ($row['fresh'].ValueKind -in @([Text.Json.JsonValueKind]::True,[Text.Json.JsonValueKind]::False) -and
            $row['profile_test'].ValueKind -eq [Text.Json.JsonValueKind]::False)
        $files = @(Json-Strings $row['filenames'] 4)
        Need ($files.Count -ge 1)
        foreach ($item in $files) {
            $name = Local-Name ($item.Replace('/','\'))
            Need ($name.StartsWith($Warm + '\debug\', [StringComparison]::Ordinal) -and
                $name.EndsWith('.rmeta', [StringComparison]::Ordinal))
        }
    }
}

function ConvertTo-WangProductionCleanupEvidence {
    [CmdletBinding()]
    param(
        [byte[]]$SetupBytes,       [string]$SetupSha256,
        [byte[]]$TerminalBytes,    [string]$TerminalSha256,
        [byte[]]$OwnerBytes,       [string]$OwnerSha256,
        [byte[]]$HistoricalArtifactBytes, [string]$HistoricalArtifactSha256
    )
    $ErrorActionPreference = 'Stop'
    $setupDoc = $null; $terminalDoc = $null; $ownerDoc = $null; $historicalDoc = $null
    $phase = 'receipt_bytes'
    try {
        $setupDoc = Open-Receipt $SetupBytes $SetupSha256 16384
        $terminalDoc = Open-Receipt $TerminalBytes $TerminalSha256 65536
        $ownerDoc = Open-Receipt $OwnerBytes $OwnerSha256 16384
        $historicalDoc = Open-Receipt $HistoricalArtifactBytes $HistoricalArtifactSha256 16384

        $phase = 'source_scope'
        $setup = Exact-Object $setupDoc.RootElement @('source','tree','official','worktree','worktree_id','dirs','only_detached_source')
        $term = Exact-Object $terminalDoc.RootElement @('source','tree','official','prior_linked_preserved','terminal','no_test_no_linked_product_no_runtime')
        $owner = Exact-Object $ownerDoc.RootElement @('schema','source','tree','official','setup_sha256','terminal_sha256',
            'historical_artifacts_sha256','worktree_parent','receipt_parent','bank','warm_target','ntfs_volume','directory_ids','absent_pids',
            'terminal_roles','protected_images','boundary')
        Need ((Json-String $owner['schema']) -ceq 'wang-windows-production-cleanup-observation/1')
        foreach ($key in @('source','tree','official')) {
            $value = Json-String $setup[$key]
            Need ($value -cmatch '\A[0-9a-f]{40}\z' -and $value -cne ('0' * 40) -and
                (Json-String $term[$key]) -ceq $value -and (Json-String $owner[$key]) -ceq $value)
        }
        Need ((Json-String $setup['source']) -cne (Json-String $setup['official']) -and
            (Json-String $owner['setup_sha256']) -ceq $SetupSha256 -and (Json-String $owner['terminal_sha256']) -ceq $TerminalSha256 -and
            (Json-String $owner['historical_artifacts_sha256']) -ceq $HistoricalArtifactSha256)
        Json-True $setup['only_detached_source']
        Json-True $term['no_test_no_linked_product_no_runtime']

        $phase = 'owned_directories'
        $stage = Local-Name (Json-String $setup['worktree'])
        $stageParent = Local-Name (Json-String $owner['worktree_parent'])
        $receiptParent = Local-Name (Json-String $owner['receipt_parent'])
        $bank = Local-Name (Json-String $owner['bank'])
        $warm = Local-Name (Json-String $owner['warm_target'])
        Disjoint-Names @($stageParent, $receiptParent, $warm)
        Need ($stage.Substring(0, $stage.LastIndexOf('\')) -ceq $stageParent -and
            $bank.Substring(0, $bank.LastIndexOf('\')) -ceq $receiptParent -and
            $stage[0] -ceq $bank[0] -and $stage[0] -ceq $warm[0])
        $volume = Json-String $owner['ntfs_volume']
        Need ($volume -cmatch '\A[A-F0-9]{8}\z' -and $volume -cne '00000000')
        $leafPaths = @($bank, ($bank + '\tmp'), ($bank + '\empty-hooks'), ($bank + '\cli'))
        $logicalDirs = @('bank','tmp','empty_hooks','cli_receipts')
        $recordedDirs = Exact-Object $setup['dirs'] $leafPaths
        $currentDirs = Exact-Object $owner['directory_ids'] @('worktree','bank','tmp','empty_hooks','cli_receipts')
        $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
        $stageID = Json-String $setup['worktree_id']
        Need ($stageID -cmatch '\A[A-F0-9]{32}\z' -and $stageID -cne ('0' * 32) -and
            (Json-String $currentDirs['worktree']) -ceq $stageID -and $seen.Add($stageID))
        for ($i = 0; $i -lt $leafPaths.Count; $i++) {
            $ntfs = Json-String $recordedDirs[$leafPaths[$i]]
            Need ($ntfs -cmatch '\A[A-F0-9]{32}\z' -and $ntfs -cne ('0' * 32) -and
                (Json-String $currentDirs[$logicalDirs[$i]]) -ceq $ntfs -and $seen.Add($ntfs))
        }

        $phase = 'retired_jobs'
        $roles = Exact-Object $term['terminal'] @('cli')
        $ownerRoles = Exact-Object $owner['terminal_roles'] @('cli')
        $pids = [Collections.Generic.HashSet[long]]::new()
        foreach ($name in @('cli')) {
            $r = Exact-Object $roles[$name] @('pid','exit','run_after_containment','natural','ancillary_pid','active','dual_eof',
                'wall_ms','cache_delta_bytes','job_sha','targets','fresh_units','rebuilt_units','receipt_sha')
            $o = Exact-Object $ownerRoles[$name] @('job_sha','receipt_sha','terminal_class')
            foreach ($field in @('job_sha','receipt_sha')) {
                $digest = Json-String $r[$field]
                Need ((Is-PinnedSha $digest) -and (Json-String $o[$field]) -ceq $digest)
            }
            Json-True $r['run_after_containment']; Json-True $r['dual_eof']
            Need ((Json-Int $r['exit']) -eq 0 -and (Json-Int $r['active']) -eq 0 -and (Json-Int $r['wall_ms']) -gt 0 -and
                (Json-Int $r['fresh_units']) -ge 0 -and (Json-Int $r['rebuilt_units']) -ge 0)
            [void](Json-Int $r['cache_delta_bytes'])
            $processId = Json-Int $r['pid']
            Need ($processId -gt 0 -and $processId -le [uint32]::MaxValue -and $pids.Add($processId))
            if ($r['natural'].ValueKind -eq [Text.Json.JsonValueKind]::True) {
                Need ($r['ancillary_pid'].ValueKind -eq [Text.Json.JsonValueKind]::Null -and
                    (Json-String $o['terminal_class']) -ceq 'natural')
            } else {
                Need ($name -ceq 'cli' -and $r['natural'].ValueKind -eq [Text.Json.JsonValueKind]::False -and
                    (Json-String $o['terminal_class']) -ceq 'qualified_owned_vctip_only')
                $auxId = Json-Int $r['ancillary_pid']
                Need ($auxId -gt 0 -and $auxId -le [uint32]::MaxValue -and $pids.Add($auxId))
            }
            Check-Targets $r['targets'] $stage $warm
        }
        $absent = $owner['absent_pids']
        Need ($absent.ValueKind -eq [Text.Json.JsonValueKind]::Array -and $absent.GetArrayLength() -eq $pids.Count)
        foreach ($p in $absent.EnumerateArray()) { Need ($pids.Remove((Json-Int $p))) }
        Need ($pids.Count -eq 0)

        $phase = 'protected_images'
        $names = @('stock','refactor_rename','internal_package_workspace')
        $saved = Exact-Object $term['prior_linked_preserved'] $names
        $protected = Exact-Object $owner['protected_images'] $names
        $hist = Exact-Object $historicalDoc.RootElement @('source','tree','units','fresh_other_units','rebuilt_units',
            'build_job_sha','no_selector_exec','cap2_not_compiled')
        foreach ($f in @('source','tree')) {
            $oid = Json-String $hist[$f]
            Need ($oid -cmatch '\A[0-9a-f]{40}\z' -and $oid -cne ('0' * 40))
        }
        Need ((Is-PinnedSha (Json-String $hist['build_job_sha'])) -and
            (Json-Int $hist['fresh_other_units']) -ge 0 -and (Json-Int $hist['rebuilt_units']) -ge 0)
        Json-True $hist['no_selector_exec']; Json-True $hist['cap2_not_compiled']
        $previous = Exact-Object $hist['units'] $names
        $historicalStock = $Warm + '\debug\wang.exe'
        $historicalTestRoot = $Warm + '\debug\build\wang-cli\'
        $fileIds = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
        foreach ($name in $names) {
            $a = Exact-Object $saved[$name] @('sha','id','bytes')
            $b = Exact-Object $protected[$name] @('sha','id','bytes')
            $bytes = Json-Int $a['bytes']; $identity = Json-String $a['id']; $digest = Json-String $a['sha']
            $keys = @('p','sha','id','size','package','features','source','profile_test','actual_cargo_fresh_bit')
            if ($name -cne 'stock') { $keys += 'embedded_stock_cli_literal' }
            $prior = Exact-Object $previous[$name] $keys
            $expectedPath = Local-Name ((Json-String $prior['p']).Replace('/','\'))
            if ($name -ceq 'stock') {
                Need ($expectedPath -ceq $historicalStock -and $prior['profile_test'].ValueKind -eq [Text.Json.JsonValueKind]::False)
            } else {
                Need ($expectedPath.StartsWith($historicalTestRoot, [StringComparison]::Ordinal))
                $relative = $expectedPath.Substring($historicalTestRoot.Length)
                # The directory and filename hashes come from different role records; do not equate them.
                Need ($relative -cmatch ('\A[0-9a-f]{16}\\out\\' + $name + '-[0-9a-f]{16}\.exe\z'))
                Need (((Json-String $prior['embedded_stock_cli_literal']).Replace('/','\')) -ceq $historicalStock)
                Json-True $prior['profile_test']
            }
            Need ($bytes -gt 0 -and (Is-PinnedSha $digest) -and
                (Json-Int $b['bytes']) -eq $bytes -and (Json-String $b['id']) -ceq $identity -and
                (Json-String $b['sha']) -ceq $digest -and (Json-Int $prior['size']) -eq $bytes -and
                (Json-String $prior['id']) -ceq $identity -and (Json-String $prior['sha']) -ceq $digest)
            $parts = $identity.Split('|')
            Need ($parts.Count -eq 6 -and $parts[0] -ceq ('\\?\' + $expectedPath) -and
                $parts[1] -cmatch ('\A' + $volume + ':[A-F0-9]{16}\z') -and
                !$parts[1].EndsWith(':0000000000000000', [StringComparison]::Ordinal) -and $fileIds.Add($parts[1]) -and
                $parts[2] -cmatch '\A[1-9][0-9]*\z' -and $parts[3] -ceq ('{0:X16}' -f $bytes) -and
                $parts[4] -cmatch '\A[A-F0-9]{16}\z' -and $parts[5] -cmatch '\A[A-F0-9]{8}\z')
            [void](Local-Name ($parts[0].Substring(4)))
        }

        $phase = 'owner_boundary'
        $checks = @('same_fixed_ntfs_volume','ordinary_ancestors','exclusive_producer_lease_held','warm_lock_idle_held',
            'physical_main_and_tracking_clean_exact','detached_stage_clean_including_ignored','registered_worktree_exact',
            'tmp_and_hooks_empty','retirement_slot_absent','protected_images_read_held')
        $bounds = Exact-Object $owner['boundary'] $checks
        foreach ($check in $checks) { Json-True $bounds[$check] }
        return [pscustomobject]@{ status='READY_FOR_OWNER'; reason='evidence_consistent'; cleanup_authorized=$false }
    } catch {
        return [pscustomobject]@{ status='HOLD'; reason=$phase; cleanup_authorized=$false }
    } finally {
        foreach ($doc in @($setupDoc,$terminalDoc,$ownerDoc,$historicalDoc)) { if ($null -ne $doc) { $doc.Dispose() } }
    }
}

Export-ModuleMember -Function ConvertTo-WangProductionCleanupEvidence
