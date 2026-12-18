<#
  Build a ready-to-use folder + zip:  dist\lmswitch\  and  dist\lmswitch-<version>.zip

    .\scripts\package.ps1              builds the release exe first
    .\scripts\package.ps1 -SkipBuild   reuse daemon\target\release

  The folder is self-contained: the models are baked into lmswitch.exe, config.toml and exceptions.txt
  sit next to it. Unzip anywhere, edit config.toml, run lmswitch.exe (tray icon appears), and optionally
  run install-startup.ps1 to start it at logon.
#>
param([switch]$SkipBuild)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..')
$daemon = Join-Path $root 'daemon'

if (-not $SkipBuild) {
  Push-Location $daemon
  try { cargo build --release; if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' } } finally { Pop-Location }
}
$exe = Join-Path $daemon 'target\release\lmswitch.exe'
if (-not (Test-Path $exe)) { throw "missing $exe - build first" }

$version = (Select-String -Path (Join-Path $daemon 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
$dist = Join-Path $root 'dist'
$out = Join-Path $dist 'lmswitch'
if (Test-Path $out) { Remove-Item $out -Recurse -Force }   # only ever our own, freshly generated folder
New-Item -ItemType Directory -Force $out | Out-Null

Copy-Item $exe $out
Copy-Item (Join-Path $daemon 'target\release\lmscore.exe') $out
Copy-Item (Join-Path $root 'config.toml') $out
Copy-Item (Join-Path $root 'exceptions.txt') $out
Copy-Item (Join-Path $root 'README.md') $out
Copy-Item (Join-Path $root 'ROADMAP.md') $out
$scripts = Join-Path $out 'scripts'
New-Item -ItemType Directory -Force $scripts | Out-Null
Copy-Item (Join-Path $PSScriptRoot 'install-startup.ps1') $scripts
Copy-Item (Join-Path $PSScriptRoot 'manual-test.ps1') $scripts
Copy-Item (Join-Path $PSScriptRoot 'manual-test.config.toml') $scripts

# The packaged copy must work from where it lies. lmswitch.exe is a GUI-subsystem program, so PowerShell would not
# wait for it or capture its exit code with `&`; Start-Process -Wait does both.
$log = Join-Path ([IO.Path]::GetTempPath()) "lmswitch-selftest-$PID.txt"
$p = Start-Process -FilePath (Join-Path $out 'lmswitch.exe') -ArgumentList '--selftest' -Wait -PassThru -NoNewWindow -RedirectStandardOutput $log
$report = Get-Content $log -ErrorAction SilentlyContinue
Remove-Item $log -Force -ErrorAction SilentlyContinue
if ($p.ExitCode -ne 0 -or -not ($report -match '0 case\(s\) failed')) { $report | Write-Host; throw "self-test of the packaged exe failed (exit $($p.ExitCode))" }
Write-Host ($report | Select-Object -Last 1) '(packaged exe, config found next to it)'

$zip = Join-Path $dist "lmswitch-$version.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path $out -DestinationPath $zip
'{0}  ({1:N0} KiB)' -f $zip, ((Get-Item $zip).Length / 1KB) | Write-Host
Write-Host "Package folder: $out"
