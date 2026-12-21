#requires -Version 7.7
# Fixed-role ordinary App C consumer of independently admitted grouped artifacts.
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory)][string]$Plan,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9A-F]{64}\z')][string]$PlanSha256,
    [Parameter(Mandatory)][string]$ScratchRoot,
    [switch]$VerifyPreparedOnly
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture -ne 'X64') {
    throw 'Ordinary App C assay requires Win64.'
}
$lf = [string][char]10
$utf8 = [Text.UTF8Encoding]::new($false,$true)
$helperRoot=$PSScriptRoot

$holds=[Collections.Generic.List[object]]::new()
# Two independently pinned raw byte identities per helper: exact canonical
# Git UTF-8/LF and its exact uniform UTF-8/CRLF checkout form. Never normalize.
$helpers=[ordered]@{
    'lib/windows-job-evidence.psm1'=@{
        lf='7B79B0ABA684E271B05DD8D648237EF6D66B5F643773E3B87BC5BAC8309A930D'
        crlf='EEC78F2F972E6B083085FFC7F017DC03062796090E1254235C227BA6E3098418'
    }
    'verify-windows-focused-matrix.ps1'=@{
        lf='13D43279741CDCF4BF21191BDE7239ECB6E57E7A1A6FA1F5A50A4EFD10683023'
        crlf='F64BECC6D167FF74FDEF6045AE63921CA2491814046EC032052C7493AABCBC8F'
    }
    'verify-windows-resumable-tasks.ps1'=@{
        lf='921F626310CAA5380C6B36B55BC6FE56C95497C5162FAB5F6EBBC7947D26ED9A'
        crlf='691BA29C7E512C24E0D8C3D2412A802C12C0FA07776E9ECB0B3D3EC846E8C559'
    }
}
$usedHelpers=[ordered]@{}
function Read-Helper([string]$Leaf) {
    # Canonical reviewed source bytes; the module remains held through import.
    $path=Join-Path $helperRoot $Leaf
    $stream=[IO.File]::Open($path,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
    $holds.Add($stream)
    if ($stream.Length -lt 1 -or $stream.Length -gt 65536) { throw "Wrong helper size: $Leaf" }
    $raw=[byte[]]::new([int]$stream.Length)
    $stream.ReadExactly($raw,0,$raw.Length)
    $rawSha=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($raw))
    $pin=$helpers[$Leaf]
    $form=if ($rawSha -ceq $pin.lf) { 'lf' } elseif ($rawSha -ceq $pin.crlf) { 'crlf' }
        else { throw "Wrong helper byte identity: $Leaf" }
    $source=$utf8.GetString($raw)
    $parsedSha=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($utf8.GetBytes($source)))
    if ($parsedSha -cne $rawSha) { throw "Helper UTF-8 round-trip changed bytes: $Leaf" }
    $usedHelpers[$Leaf]=[ordered]@{
        path=$path; raw_sha256=$rawSha; parsed_source_sha256=$parsedSha
        raw_length=$raw.Length; form=$form; definitions=[ordered]@{}
    }
    [pscustomobject]@{Path=$path; Text=$source}
}
function Read-Definitions([string]$Leaf,[string[]]$Names) {
    $verified=Read-Helper $Leaf
    $tokens=$null; $parseErrors=$null
    $ast=[Management.Automation.Language.Parser]::ParseInput($verified.Text,[ref]$tokens,[ref]$parseErrors)
    if (@($parseErrors).Count) { throw "Cannot parse pinned helper: $Leaf" }
    foreach ($name in $Names) {
        $defs=@($ast.EndBlock.Statements | Where-Object {
            $_ -is [Management.Automation.Language.FunctionDefinitionAst] -and $_.Name -ceq $name
        })
        if ($defs.Count -ne 1) { throw "Missing exact pinned definition: $name" }
        $exact=$defs[0].Extent.Text
        $usedHelpers[$Leaf].definitions[$name]=[Convert]::ToHexString(
            [Security.Cryptography.SHA256]::HashData($utf8.GetBytes($exact)))
        [scriptblock]::Create($exact)
    }
}

function Hold([string]$Path,[string]$Sha,[long]$Cap,[switch]$ReadBytes) {
    PlainDirectory ([IO.Path]::GetDirectoryName($Path))
    $info=[IO.FileInfo]::new($Path)
    Need ($info.Exists -and $info.Length -gt 0 -and $info.Length -le $Cap) "Held input outside assay size bound: $Path"
    $owner=Open-WangHeldFile -Path $Path -Sha256 $Sha -ReadBytes:$ReadBytes
    $holds.Add($owner.Stream)
    Need ($owner.Length -gt 0 -and $owner.Length -le $Cap) "Measured input outside assay size bound: $Path"
    return $owner
}


# Corroborate the measured DLL/library/header trio against the held output
# manifest from the separately admitted SDK package producer.
function Confirm-PreparedSdk($Files,[string]$Source) {
    $sdk=ReadHeldJson $Files.sdk_manifest
    ExactKeys $sdk @('format','source','version','target','abi_version','license','files') 'Embed SDK manifest'
    Need ($sdk.format -is [string] -and $sdk.format -ceq 'wang-embed-sdk/1' -and
        $sdk.source -is [string] -and $sdk.source -ceq $Source -and
        $sdk.version -is [string] -and $sdk.version -cmatch '\A(?:0|[1-9][0-9]{0,8})(?:\.(?:0|[1-9][0-9]{0,8})){2}\z' -and
        $sdk.target -is [string] -and $sdk.target -ceq 'x86_64-pc-windows-msvc' -and
        ($sdk.abi_version -is [int] -or $sdk.abi_version -is [long]) -and $sdk.abi_version -eq 2 -and
        $sdk.license -is [string] -and $sdk.license -ceq 'MIT') 'Expected the same-source public Win64 Embed ABI 2 SDK'
    ExactKeys $sdk.files @('LICENSE','wang_embed.dll','wang_embed.dll.lib','wang_embed.h') 'Embed SDK file roster'
    foreach ($leaf in $sdk.files.Keys) {
        $row=$sdk.files[$leaf]
        ExactKeys $row @('sha256','bytes') "SDK manifest file $leaf"
        Need ($row.sha256 -is [string] -and $row.sha256 -cmatch '\A[0-9A-F]{64}\z' -and
            ($row.bytes -is [int] -or $row.bytes -is [long]) -and $row.bytes -gt 0) "Malformed SDK file receipt: $leaf"
    }
    foreach ($role in @('embed','import','header')) {
        $held=$Files[$role]
        $row=$sdk.files[[IO.Path]::GetFileName($held.Path)]
        Need ($row.sha256 -ceq $held.Sha256 -and $row.bytes -eq $held.Length) "Mixed SDK artifact: $role"
    }
}

# This is an exact fixture-payload comparison, not an alternative Wang
# validator. The VM still decodes/checks each App during the separate run.
function Confirm-PreparedArchive($Archive,$Main,$Logic) {
    [byte[]]$raw=$Archive.Bytes
    $magic=([Text.Encoding]::ASCII.GetBytes('WANGLIB') + [byte]1)
    Need ($raw.Length -gt $magic.Length) 'Truncated App archive'
    for ($i=0;$i -lt $magic.Length;$i++) {
        Need ($raw[$i] -eq $magic[$i]) 'Expected ordinary WANGLIB magic'
    }
    $json=ReadHeldJson ([pscustomobject]@{Bytes=[byte[]]$raw[$magic.Length..($raw.Length-1)]})
    ExactKeys $json @('format','abi','name','version','package_version','entry','target','files','links','required','policy') 'ordinary App header'
    Need ($json.format -is [string] -and $json.format -ceq 'wanglib/1' -and
        ($json.abi -is [int] -or $json.abi -is [long]) -and $json.abi -eq 2 -and
        $json.entry -is [string] -and $json.entry -ceq 'main.wang' -and
        $json.target -is [string] -and $json.target -ceq 'app' -and
        $json.name -is [string] -and $json.name.Length -gt 0 -and $json.version -is [string] -and
        $json.package_version -is [string] -and $json.files -is [array] -and $json.files.Count -eq 2 -and
        $json.links -is [array] -and $json.links.Count -eq 0 -and $json.required -is [array]) 'Not the exact two-source ordinary App fixture shape'
    foreach ($capability in $json.required) {
        Need ($capability -is [string]) 'Malformed ordinary capability list'
    }
    ExactKeys $json.policy @('allow','deny','profiles') 'ordinary App default module policy'
    Need ($json.policy.allow -is [array] -and $json.policy.allow.Count -eq 0 -and
        $json.policy.deny -is [array] -and $json.policy.deny.Count -eq 0 -and
        $json.policy.profiles -is [Collections.IDictionary] -and $json.policy.profiles.Count -eq 0) 'Unexpected nondefault App fixture policy'
    $expected=[Collections.Generic.Dictionary[string,string]]::new([StringComparer]::Ordinal)
    $expected.Add('main.wang',$utf8.GetString($Main.Bytes))
    $expected.Add('logic.wang',$utf8.GetString($Logic.Bytes))
    foreach ($file in $json.files) {
        ExactKeys $file @('name','source') 'App fixture source member'
        Need ($file.name -is [string] -and $file.source -is [string] -and
            $expected.ContainsKey($file.name) -and
            [string]::Equals($file.source,$expected[$file.name],[StringComparison]::Ordinal)) 'Archive source differs from the held authored fixture'
        [void]$expected.Remove($file.name)
    }
    Need ($expected.Count -eq 0) 'Missing authored App source'
}

# The generic Launch helper inherits stdin. This fixed-role adapter
# instead uses its pre-exec Job, stream, completion and stop primitives.
function Start-OrdinaryApp($Files,[string]$Cwd,$Environment,[string]$Mode = 'rollback') {
    $si=[Diagnostics.ProcessStartInfo]::new($Files.consumer.Path)
    $si.WorkingDirectory=$Cwd
    $si.UseShellExecute=$false
    $si.CreateNoWindow=$true
    $si.StartSuspended=$true
    $kill=[Diagnostics.ProcessStartInfo].GetProperty('KillOnParentExit')
    if (!$kill -or !$kill.CanRead -or !$kill.CanWrite -or !$kill.SetMethod.IsPublic -or
        $kill.SetMethod.IsStatic -or $kill.PropertyType -ne [bool]) {
        throw 'App assay requires writable parent-exit protection during suspended enrollment.'
    }
    $si.KillOnParentExit=$true
    Need ($si.KillOnParentExit) 'Failed to configure parent-exit protection'
    $si.RedirectStandardInput=$true
    $si.RedirectStandardOutput=$true
    $si.RedirectStandardError=$true
    $si.StandardOutputEncoding=[Text.Encoding]::UTF8
    $si.StandardErrorEncoding=[Text.Encoding]::UTF8
    $si.Environment.Clear()
    foreach ($name in $Environment.Keys) { $si.Environment[$name]=$Environment[$name] }
    # Only two restart argv projections besides the original rollback.
    # No caller-provided argument vector can enter this launch boundary.
    if ($Mode -ceq 'rollback') {
        $argv=@($Files.first.Path,$Files.second.Path,$Files.rejected.Path,$Files.embed.Path)
        $stage='ordinary-app-c'
    } elseif ($Mode -ceq 'restart-write') {
        $argv=@('write',$Files.first.Path,$Files.second.Path,$Files.embed.Path)
        $stage='ordinary-app-restart-write'
    } elseif ($Mode -ceq 'restart-read') {
        $argv=@('read',$Files.second.Path,$Files.embed.Path)
        $stage='ordinary-app-restart-read'
    } else { throw 'Unsupported ordinary App Job role.' }
    foreach ($arg in $argv) { $si.ArgumentList.Add($arg) }

    $job=[WangResumableJob]::new()
    $timer=[Diagnostics.Stopwatch]::StartNew()
    $process=$null; $outReader=$null; $errReader=$null
    try {
        $initial=$job.Active
        Need ($initial -eq 0 -and $Files.consumer.Stream.CanRead) 'Expected fresh empty Job and held image'
        $process=$job.Start($si)
        Need ($job.Contains($process)) 'App assay root did not enter its private Job'
        $image=[WangResumableJob]::Image($process.SafeHandle)
        Need ([string]::Equals($image,$Files.consumer.Path,[StringComparison]::OrdinalIgnoreCase)) 'Suspended image differs from held PE'
        $created=$process.StartTime.ToUniversalTime().ToString('o',[Globalization.CultureInfo]::InvariantCulture)
        $process.StandardInput.Close()
        $outTap=[WangEvidencePipe]::new($process.StandardOutput.BaseStream)
        $errTap=[WangEvidencePipe]::new($process.StandardError.BaseStream)
        $outReader=[IO.StreamReader]::new($outTap,[Text.Encoding]::UTF8,$true)
        $errReader=[IO.StreamReader]::new($errTap,[Text.Encoding]::UTF8,$true)
        $stderr=$errReader.ReadToEndAsync()
        Need ($timer.ElapsedMilliseconds -lt 10000) 'App deadline expired before resume'
        $child=[pscustomobject]@{
            Job=$job; Process=$process; Stage=$stage; BudgetMs=10000
            Timer=$timer; OutReader=$outReader; ErrReader=$errReader; ErrorOutput=$stderr
            OutTap=$outTap; ErrTap=$errTap; InitialActive=$initial; HeldEvidenceImage=$Files.consumer
            CreatedUtc=$created; BeforeExecution=$true; Arguments=$argv
        }
        $process.SafeHandle.Resume()
        return $child
    } catch {
        try {
            $job.Stop(5000)
            if ($process -and !$process.WaitForExit(5000)) { throw 'Could not confirm App root exit after start error.' }
        } finally {
            if ($outReader) { $outReader.Dispose() }
            if ($errReader) { $errReader.Dispose() }
            $job.Dispose()
            if ($process) { $process.Dispose() }
        }
        throw
    }
}

$case=$null; $child=$null; $attempted=$false; $settled=$false
$scratch=$null; $result=$null; $originalError=$null
try {
    $evidence=Read-Helper 'lib/windows-job-evidence.psm1'
    # Import only the exact immutable bytes already pinned, not a pathname
    # that a directory replacement might make resolve to a different module.
    New-Module -Name WangOrdinaryAppEvidence -ScriptBlock ([scriptblock]::Create($evidence.Text)) | Import-Module -Force
    foreach ($definition in (Read-Definitions 'verify-windows-resumable-tasks.ps1' @(
        'Initialize-ResumableJob','Get-ResumableLaunchMode','Stop-Child','Remaining-Ms','Complete'))) { . $definition }
    foreach ($definition in (Read-Definitions 'verify-windows-focused-matrix.ps1' @(
        'Need','ExactKeys','ReadHeldJson','PlainDirectory','Initialize-FocusedScratch',
        'Get-FocusedScratchDecision','Complete-FocusedScratch'))) { . $definition }
    Need ((Get-ResumableLaunchMode) -ceq 'BeforeExecution' -and
        !('WangResumableJob' -as [type]) -and !('WangEvidencePipe' -as [type])) 'Clean before-execution Job support required'
    PlainDirectory $ScratchRoot
    $spec=ReadHeldJson (Hold $Plan $PlanSha256 8192 -ReadBytes)
    ExactKeys $spec @('schema','source','tree','producer','inputs') 'ordinary App C plan'
    # PowerShell comparisons can filter collections. Check scalar strings
    # before every untrusted identity comparison, regex or typed Hold call.
    Need ($spec.schema -is [string] -and $spec.source -is [string] -and $spec.tree -is [string] -and
        $spec.schema -ceq 'wang-ordinary-app-c-assay/2' -and
        $spec.source -cmatch '\A[0-9a-f]{40}\z' -and $spec.tree -cmatch '\A[0-9a-f]{40}\z') 'Expected exact source and tree'
    ExactKeys $spec.producer @('path','sha256') 'external grouped producer binding'
    Need ($spec.producer.path -is [string] -and $spec.producer.sha256 -is [string] -and
        $spec.producer.sha256 -cmatch '\A[0-9A-F]{64}\z') 'Expected scalar producer location and SHA-256'
    $producer=Hold $spec.producer.path $spec.producer.sha256 8192 -ReadBytes
    $binding=ReadHeldJson $producer
    ExactKeys $binding @('schema','source','tree','target','purpose','roles') 'producer binding'
    Need ($binding.schema -is [string] -and $binding.source -is [string] -and $binding.tree -is [string] -and
        $binding.target -is [string] -and $binding.purpose -is [string] -and
        $binding.schema -ceq 'wang-ordinary-app-c-producer-binding/2' -and
        $binding.source -ceq $spec.source -and $binding.tree -ceq $spec.tree -and
        $binding.target -ceq 'x86_64-pc-windows-msvc' -and
        $binding.purpose -ceq 'ordinary-app-embed-initializer-rollback') 'Wrong external producer binding identity or intent'
    # This is a corroboration of the independently approved plan and held
    # bytes, not compiler attestation. The grouped producer must independently
    # establish C import-linking, PE/ABI role and both real build-lib outputs
    # before its binding can be approved. No ambient checkout is used as
    # proof that any binary was built from source.
    $roles=[ordered]@{
        consumer=@('ordinary-app-c.exe',1MB,'msvc-embed-import-consumer-pe','')
        embed=@('wang_embed.dll',64MB,'ordinary-embed-abi1-dll','')
        import=@('wang_embed.dll.lib',2MB,'same-source-embed-import-library','')
        header=@('wang_embed.h',128KB,'same-source-embed-header','examples/embed/wang_embed.h')
        sdk_manifest=@('manifest.json',8192,'same-source-embed-sdk-package-manifest','')
        first=@('app_a.wanglib',4096,'ordinary-app-a','')
        second=@('app_b.wanglib',4096,'ordinary-app-b','')
        rejected=@('app_rejected.wanglib',4096,'ordinary-app-staged-init-rejection','')
        c_source=@('ordinary_app_rollback.c',8192,'authored-c-consumer','crates/wang-embed/tests/fixtures/ordinary_app_rollback.c')
        main_source=@('main.wang',1024,'authored-app-main','tests/fixtures/d07-client/Main.wang')
        first_source=@('logic-a.wang',1024,'authored-app-logic-a','tests/fixtures/d07-client/LogicA.wang')
        second_source=@('logic-b.wang',1024,'authored-app-logic-b','tests/fixtures/d07-client/LogicB.wang')
        rejected_source=@('OrdinaryAppRollbackLogic.wang',1024,'authored-app-logic-with-init-error','crates/wang-embed/tests/fixtures/OrdinaryAppRollbackLogic.wang')
    }
    ExactKeys $spec.inputs @($roles.Keys) 'input roster'
    $root=[IO.Path]::GetDirectoryName($PSScriptRoot)
    $files=[ordered]@{}
    $unique=[Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    Need ($unique.Add($Plan) -and $unique.Add($producer.Path)) 'Plan and external binding must be distinct'
    ExactKeys $binding.roles @($roles.Keys) 'producer role roster'
    foreach ($role in $roles.Keys) {
        $pin=$spec.inputs[$role]
        ExactKeys $pin @('path','sha256') $role
        Need ($pin.path -is [string] -and $pin.sha256 -is [string] -and
            $pin.sha256 -cmatch '\A[0-9A-F]{64}\z' -and $unique.Add($pin.path) -and
            [IO.Path]::GetFileName($pin.path) -ceq $roles[$role][0]) "Wrong held role: $role"
        if ($roles[$role][3]) {
            $expected=[IO.Path]::GetFullPath((Join-Path $root $roles[$role][3]))
            Need ($pin.path -ceq $expected) "Untracked fixture source/header role: $role"
        }
        $bound=$binding.roles[$role]
        ExactKeys $bound @('kind','sha256') "external producer role $role"
        Need ($bound.kind -is [string] -and $bound.kind -ceq $roles[$role][2] -and
            $bound.sha256 -is [string] -and $bound.sha256 -ceq $pin.sha256) "Producer and independent plan role differ: $role"
        $readBytes=$role -cin @('sdk_manifest','first','second','rejected','main_source',
            'first_source','second_source','rejected_source')
        $files[$role]=Hold $pin.path $pin.sha256 $roles[$role][1] -ReadBytes:$readBytes
    }
    $bin=[IO.Path]::GetDirectoryName($files.consumer.Path)
    Need ($files.embed.Path -ceq (Join-Path $bin 'wang_embed.dll')) 'Consumer must import the pinned sibling Embed DLL'
    $entries=@(Get-ChildItem -LiteralPath $bin -Force)
    Need ($entries.Count -eq 2 -and @($entries.Name) -ccontains 'ordinary-app-c.exe' -and
        @($entries.Name) -ccontains 'wang_embed.dll') 'Expected an isolated PE and DLL directory'
    Need ($files.first.Sha256 -cne $files.second.Sha256 -and $files.first.Sha256 -cne $files.rejected.Sha256 -and
        $files.second.Sha256 -cne $files.rejected.Sha256) 'The three ordinary App archives must differ'

    Confirm-PreparedSdk $files $spec.source
    Confirm-PreparedArchive $files.first $files.main_source $files.first_source
    Confirm-PreparedArchive $files.second $files.main_source $files.second_source
    Confirm-PreparedArchive $files.rejected $files.main_source $files.rejected_source
    if ($VerifyPreparedOnly) {
        $held=[ordered]@{}
        foreach ($role in $roles.Keys) { $held[$role]=$files[$role].Sha256 }
        [ordered]@{
            schema='wang-ordinary-app-c-prepared/1'; plan_sha256=$PlanSha256; source=$spec.source; tree=$spec.tree
            external_producer_binding_sha256=$producer.Sha256; held_sha256=$held; helpers=$usedHelpers
            sdk_manifest_matches=$true; archive_sources_match=$true; process_started=$false
        } | ConvertTo-Json -Depth 10 -Compress
        return
    }

    Initialize-ResumableJob
    Initialize-FocusedScratch
    $local=Join-Path $ScratchRoot ('ordinary-app-c-' + [Guid]::NewGuid().ToString('N'))
    $case=[pscustomobject]@{ Local=$local; Scratch=$null }
    $case.Scratch=[WangFocusedScratch]::Create($local)
    $systemRoot=[Environment]::GetFolderPath([Environment+SpecialFolder]::Windows)
    PlainDirectory $systemRoot
    $childEnv=[ordered]@{SystemRoot=$systemRoot; WINDIR=$systemRoot; TEMP=$local; TMP=$local}
    $attempted=$true
    $child=Start-OrdinaryApp $files $local $childEnv
    $result=Complete $child
    $jobJson=$result.Receipt | ConvertTo-Json -Depth 8 -Compress
    $verified=Read-WangJobEvidence -Bytes ($utf8.GetBytes($jobJson)) -ExpectedStage 'ordinary-app-c' -ExpectedImageSha256 $files.consumer.Sha256 -ExpectedExit 0
    $settled=Get-FocusedScratchDecision $attempted $verified.ActiveFinal $true $result.Receipt.reaped
    Need ($settled -and $verified.Classification -ceq 'Natural' -and $result.RawErr.Length -eq 0 -and
        $utf8.GetString($result.RawOut) -ceq ('ordinary-app-c/1 ticks=42,44,49,54,59' + $lf)) 'App rollback consumer evidence mismatch'
} catch {
    $originalError=$_
} finally {
    try {
        if ($null -ne $child) {
            try { Stop-Child $child; $settled=Get-FocusedScratchDecision $attempted 0 $true $true }
            catch { $settled=$false; throw }
        }
    } finally {
        try {
            if ($null -ne $case) {
                if (!$attempted) { $settled=$true }
                $scratch=Complete-FocusedScratch $case $settled $false
                if ($scratch.status -cne 'removed_empty') { Write-Warning "Preserved scope: $($scratch.path) ($($scratch.status))" }
            }
        } finally {
            for ($i=$holds.Count-1; $i -ge 0; $i--) { $holds[$i].Dispose() }
        }
    }
}
if ($null -ne $originalError) { throw $originalError }
Need ($scratch.status -ceq 'removed_empty' -and $scratch.logical_bytes_after -eq 0) 'Owned empty C cwd did not retire.'
$pins=[ordered]@{}
foreach ($role in $roles.Keys) { $pins[$role]=[ordered]@{path=$files[$role].Path; sha256=$files[$role].Sha256} }
[ordered]@{
    schema='wang-ordinary-app-c-assay-result/1'; plan_sha256=$PlanSha256
    source=$spec.source; tree=$spec.tree; external_producer_binding_sha256=$producer.Sha256
    inputs=$pins; helpers=$usedHelpers; argv=$child.Arguments; cwd=$local; environment=$childEnv
    stdin='closed-before-resume'; execution_budget_ms=10000; job=$result.Receipt; scratch=$scratch
} | ConvertTo-Json -Depth 12 -Compress
