<#
  Start lmswitch at logon (current user, no admin rights needed) with a Task Scheduler task.
    .\scripts\install-startup.ps1            # install / update
    .\scripts\install-startup.ps1 -Remove    # uninstall
  Run it as the same (non-elevated) user you type as: a daemon started elevated would still not
  be able to correct text in elevated windows, and one started by another user cannot see yours.
#>
param([switch]$Remove, [string]$Exe = '')
$name = 'lmswitch'
if ($Remove) { Unregister-ScheduledTask -TaskName $name -Confirm:$false -ErrorAction SilentlyContinue; "removed"; return }
# Packaged layout (dist\lmswitch\lmswitch.exe + scripts\) first, then the repository's release build.
if (-not $Exe) {
  $Exe = @((Join-Path $PSScriptRoot '..\lmswitch.exe'), (Join-Path $PSScriptRoot '..\daemon\target\release\lmswitch.exe')) |
         Where-Object { Test-Path $_ } | Select-Object -First 1
  if (-not $Exe) { throw 'lmswitch.exe not found - build it (cargo build --release) or pass -Exe <path>' }
}
$exe = (Resolve-Path $Exe).Path
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$cfg  = Join-Path $root 'config.toml'
# Pass the config explicitly so it is found no matter where the exe lives.
$action  = New-ScheduledTaskAction -Execute $exe -Argument "--config `"$cfg`"" -WorkingDirectory $root
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$set     = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero)
Register-ScheduledTask -TaskName $name -Action $action -Trigger $trigger -Settings $set -RunLevel Limited -Force | Out-Null
"installed: starts '$exe' at every logon"
