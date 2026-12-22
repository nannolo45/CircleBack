# CI check that opening something while CircleBack runs goes to that
# CircleBack (src/single.rs) instead of starting another one.
# The runner has no GPU: the first one may only get as far as its "could not
# start" message, which is enough, since it listens before it makes a window.
#   pwsh packaging/windows/test-open.ps1 target\release\circleback.exe
param([Parameter(Mandatory)][string]$Exe)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
$log = "$env:LOCALAPPDATA\CircleBack\circleback.log"
$mark = 'opening a request from another program in this window'

function Check($cond, $what) {
    if (-not $cond) { throw "FAILED: $what" }
    Write-Host "ok: $what"
}

$zip = Join-Path $env:TEMP 'a download.zip'
Set-Content $zip 'x'
Remove-Item $log -ErrorAction SilentlyContinue
$first = Start-Process $Exe -PassThru
try {
    Start-Sleep 5
    Check (-not $first.HasExited) 'the first CircleBack is running'
    foreach ($a in "`"$zip`"", "--extract `"$zip`"", "`"$env:TEMP`"") {
        $p = Start-Process $Exe -ArgumentList $a -PassThru
        $null = $p.Handle
        $done = $p.WaitForExit(15000)
        if (-not $done) { $p.Kill() }
        Check ($done -and $p.ExitCode -eq 0) "handed over: $a"
    }
    Check (-not $first.HasExited) 'the first CircleBack is still running'
    Check (@(Select-String -Path $log -SimpleMatch $mark).Count -eq 3) 'it took all three requests'
} finally {
    if (-not $first.HasExited) { $first.Kill() }
    if (Test-Path $log) { Get-Content $log }
}
