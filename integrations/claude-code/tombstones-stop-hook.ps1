[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
try {
    $eventData = [Console]::In.ReadToEnd() | ConvertFrom-Json -ErrorAction Stop
    if ($eventData.stop_hook_active -or !$eventData.cwd) { exit 0 }
    $config = Join-Path $eventData.cwd '.repo-radar-tombstones.toml'
    if (!(Test-Path -LiteralPath $config -PathType Leaf)) { exit 0 }

    $report = (& repo-radar check $eventData.cwd) -join "`n"
    if ($LASTEXITCODE -eq 1) {
        @{ decision = 'block'; reason = $report } | ConvertTo-Json -Compress
    } elseif ($LASTEXITCODE -ne 0) {
        [Console]::Error.WriteLine($report)
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
}
exit 0
