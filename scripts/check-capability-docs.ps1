#Requires -Version 7.3
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Wang,
    [string] $Foundation = (Join-Path $PSScriptRoot '../docs/foundation.md')
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$cli = (Resolve-Path -LiteralPath $Wang).Path
$doc = Get-Content -LiteralPath $Foundation -Raw -Encoding utf8
$report = & $cli capabilities --json | ConvertFrom-Json -AsHashtable
if ($report.format -cne 'wang-capabilities/1' -or $report.contracts.Count -ne 24 -or
    @($report.contracts | Where-Object priority -CEQ 'P0').Count -ne 21) {
    throw 'Unexpected Wang foundation capabilities/1 catalog'
}
$seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
foreach ($c in $report.contracts) {
    if ([string]::IsNullOrWhiteSpace($c.id) -or !$seen.Add($c.id) -or
        [string]::IsNullOrWhiteSpace($c.scope)) {
        throw 'Invalid or duplicate Wang capability id/scope'
    }
    if (!$doc.Contains($c.scope, [StringComparison]::Ordinal)) {
        throw "Wang foundation docs do not describe capability '$($c.id)' with its current scope"
    }
}
Write-Host 'Wang foundation capability scopes match the docs.'
