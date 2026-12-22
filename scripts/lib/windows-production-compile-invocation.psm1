# Fixed request data for a separately admitted Windows production check owner.
# No owner, launcher, file access, or authority is provided by this module.
Set-StrictMode -Version Latest

function New-WangProductionCompileInvocation {
    [CmdletBinding()]
    param(
        [string]$Candidate,
        [string]$Tree,
        [string]$Base,
        [string]$BaseTree,
        [string]$Scope,
        [string]$RawDeltaSha256,
        [string]$OwnerBindingSha256,
        [string]$JobLiteralSha256,
        [string]$TailPolicySha256,
        [string]$CaptureLiteralSha256
    )

    if ($Scope -cne 'CLI') {
        return [pscustomobject]@{ Status='HOLD'; Reason='scope'; CanExecute=$false }
    }
    foreach ($oid in @($Candidate,$Tree,$Base,$BaseTree)) {
        if ($oid -cnotmatch '\A[0-9a-f]{40}\z' -or $oid -ceq ('0' * 40)) {
            return [pscustomobject]@{ Status='HOLD'; Reason='git_identity'; CanExecute=$false }
        }
    }
    if ($Candidate -ceq $Base -or $Tree -ceq $BaseTree) {
        return [pscustomobject]@{ Status='HOLD'; Reason='no_new_candidate_content'; CanExecute=$false }
    }
    $pins = [ordered]@{
        raw_delta_sha256=$RawDeltaSha256
        owner_binding_sha256=$OwnerBindingSha256
        job_literal_sha256=$JobLiteralSha256
        tail_policy_sha256=$TailPolicySha256
        capture_literal_sha256=$CaptureLiteralSha256
    }
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($sha in $pins.Values) {
        if ($sha -cnotmatch '\A[A-F0-9]{64}\z' -or $sha -ceq ('0' * 64) -or !$seen.Add($sha)) {
            return [pscustomobject]@{ Status='HOLD'; Reason='binding_pin'; CanExecute=$false }
        }
    }
    $roles = @('cli')
    $request = [ordered]@{
        schema='wang-windows-production-compile-invocation/1'
        candidate=$Candidate
        tree=$Tree
        base=$Base
        base_tree=$BaseTree
        scope=$Scope
        sequence=$roles
        profile='locked_offline_dev_metadata'
        bindings=$pins
        launch_authorized=$false
    }
    # All fields are fixed tokens or validated hex. Data stays separate from code.
    $utf8 = [Text.UTF8Encoding]::new($false, $true)
    $bytes = $utf8.GetBytes((ConvertTo-Json -InputObject $request -Compress -Depth 5))
    return [pscustomobject]@{
        Status='REVIEWED_OWNER_REQUIRED'
        Reason='request_rendered_only'
        CanExecute=$false
        RequestBytes=$bytes
        RequestSha256=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
    }
}

Export-ModuleMember -Function New-WangProductionCompileInvocation
