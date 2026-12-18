# CI check for CircleBack Setup (run on a Windows runner, as administrator):
# installs just for the user, updates over a running "CircleBack", uninstalls,
# then does the same for everyone (Program Files).
#   pwsh packaging/windows/test-installer.ps1 dist\CircleBack-Setup-x.y.z.exe target\release\circleback.exe
param([Parameter(Mandatory)][string]$Setup, [Parameter(Mandatory)][string]$Exe)
$ErrorActionPreference = 'Stop'
$Setup = (Resolve-Path $Setup).Path
$want = (Get-FileHash (Resolve-Path $Exe).Path).Hash
$ukey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\CircleBack'

function Check($cond, $what) {
    if (-not $cond) { throw "FAILED: $what" }
    Write-Host "ok: $what"
}

function Run-Setup([string[]]$a) {
    # WaitForExit, not -Wait: -Wait also waits for CircleBack, which a
    # silent update starts again.
    $p = Start-Process -FilePath $Setup -ArgumentList ($a -join ' ') -PassThru
    $null = $p.Handle; $p.WaitForExit()
    Check ($p.ExitCode -eq 0) "Setup $a exits 0 (got $($p.ExitCode))"
}

function Test-Mode([string]$flag, [string]$hive, [string]$dir, [string]$lnk) {
    Write-Host "== $flag"
    Run-Setup @('/S', $flag)
    $exe = Join-Path $dir 'CircleBack.exe'
    Check (Test-Path $exe) "exe in $dir"
    Check ((Get-FileHash $exe).Hash -eq $want) 'exe is the built one'
    Check (Test-Path (Join-Path $dir 'Uninstall CircleBack.exe')) 'uninstaller'
    Check (Test-Path $lnk) "Start menu shortcut $lnk"
    $u = Get-ItemProperty "${hive}:\$ukey"
    Check ($u.InstallLocation -eq $dir) 'uninstall entry InstallLocation'
    Check ($u.UninstallString -like "*$flag*") 'uninstall string keeps the mode'
    $cmd = (Get-ItemProperty "${hive}:\Software\Classes\CircleBack.Archive\shell\open\command").'(default)'
    Check ($cmd -eq "`"$exe`" --extract `"%1`"") "Open with command: $cmd"
    Check ((Get-ItemProperty "${hive}:\Software\Classes\.zip\OpenWithProgids").PSObject.Properties.Name -contains 'CircleBack.Archive') '.zip Open with'
    Check ((Get-ItemProperty "${hive}:\Software\Classes\.7z\OpenWithProgids").PSObject.Properties.Name -contains 'CircleBack.Archive') '.7z Open with'

    # Update over a running copy: a stand-in process named CircleBack.exe
    # (CI has no GPU for the real window) that holds the exe open.
    Copy-Item "$env:WINDIR\System32\ping.exe" $exe -Force
    $fake = Start-Process -FilePath $exe -ArgumentList '-n', '600', '127.0.0.1' -PassThru -WindowStyle Hidden
    Start-Sleep 1
    Check (-not $fake.HasExited) 'stand-in CircleBack is running'
    Run-Setup @('/S')   # no mode flag: finds the installed copy
    Check ($fake.HasExited) 'Setup closed the running CircleBack'
    Check ((Get-FileHash $exe).Hash -eq $want) 'update replaced the exe in place'
    Get-Process CircleBack -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep 1

    # Uninstall (_?= makes it run in place and wait).
    $p = Start-Process -FilePath (Join-Path $dir 'Uninstall CircleBack.exe') -ArgumentList "/S $flag _?=$dir" -PassThru
    $null = $p.Handle; $p.WaitForExit()
    Check ($p.ExitCode -eq 0) "uninstall exits 0 (got $($p.ExitCode))"
    Check (-not (Test-Path $exe)) 'uninstall removed the exe'
    Check (-not (Test-Path $lnk)) 'uninstall removed the shortcut'
    Check (-not (Test-Path "${hive}:\$ukey")) 'uninstall removed the Settings > Apps entry'
    Check (-not (Test-Path "${hive}:\Software\Classes\CircleBack.Archive")) 'uninstall removed Open with'
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}

Test-Mode '/CURRENTUSER' 'HKCU' "$env:LOCALAPPDATA\Programs\CircleBack" "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\CircleBack.lnk"
Test-Mode '/ALLUSERS' 'HKLM' "$env:ProgramFiles\CircleBack" "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\CircleBack.lnk"
Write-Host 'installer checks passed'
