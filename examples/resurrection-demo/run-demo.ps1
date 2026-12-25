$ErrorActionPreference = 'Stop'
Write-Host '1. Search both modules for the retired identifiers'
$matchesFound = Select-String -Path "$PSScriptRoot/src/*.py" -Pattern 'cash_on_delivery|collectCash|PAY_AT_DOOR'
if ($matchesFound) { throw "Unexpected regex match: $matchesFound" }
Write-Host 'Select-String (grep equivalent): 0 matches'

Write-Host '2. Check the behavior with MultilingualE5Small'
$report = & repo-radar check $PSScriptRoot --json
$status = $LASTEXITCODE
Write-Host $report
Write-Host "repo-radar check exited $status"
if ($status -ne 1) { throw 'Expected check to exit 1' }
$result = $report | ConvertFrom-Json
if ($result.violations.Count -ne 1 -or
    $result.violations[0].path -ne 'src/legacy_billing_fallback.py' -or
    $result.violations[0].tag -ne 'sem') {
    throw 'Expected a semantic violation only in the rewritten module.'
}
exit 0
