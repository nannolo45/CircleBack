# Used by CircleBack Setup and its uninstaller. Finds CircleBack windows
# started from the install folder (and only those), and with -Close asks them
# to close like the window's X does, then ends any that are still there.
# Exit code: 0 = none running, 10 = some were running (and are now closed).
param([Parameter(Mandatory = $true)][string]$Dir, [switch]$Close)

$prefix = $Dir.TrimEnd('\') + '\'
$procs = @(Get-Process -Name CircleBack -ErrorAction SilentlyContinue | Where-Object {
    $_.Path -and $_.Path.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)
})
if ($procs.Count -eq 0) { exit 0 }
if (-not $Close) { exit 10 }

foreach ($p in $procs) { [void]$p.CloseMainWindow() }
$procs | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
foreach ($p in $procs) {
    $p.Refresh()
    if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
}
$procs | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
exit 10
