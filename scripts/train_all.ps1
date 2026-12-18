<#
  Rebuild everything from scratch (two stages), then test and build the daemon.
  Run from anywhere:   .\scripts\train_all.ps1

    Stage 1  train on ~85% of the words into models\heldout, then evaluate on the words it never saw:
             this picks the thresholds (models\heldout\meta.json) and gives honest error rates.
    Stage 2  train the shipped models on ALL words (so frequent words that happened to be held out are
             not unknown to them), re-using stage 1's calibration offset; copy meta.json next to them.
    Then     golden reference for the Rust parity test, cargo test, cargo build --release.

  After it finishes, copy the thresholds from models\meta.json into config.toml (and the length margins
  into length_margin() in daemon\src\decision.rs if you changed them).

  The word lists are FrequencyWords (OpenSubtitles) "word count" files:
    https://github.com/hermitdave/FrequencyWords  (content/2018/en/en_full.txt, ru/ru_full.txt)
  Pass -EnList / -RuList to point at them (default: .\train\data\en_full.txt, ru_full.txt).
#>
param(
  [string]$EnList = (Join-Path $PSScriptRoot '..\train\data\en_full.txt'),
  [string]$RuList = (Join-Path $PSScriptRoot '..\train\data\ru_full.txt'),
  [int]$Steps = 6000
)
$ErrorActionPreference = 'Stop'
$root  = Resolve-Path (Join-Path $PSScriptRoot '..')
$train = Join-Path $root 'train'
$py    = Join-Path $train '.venv\Scripts\python.exe'
if (-not (Test-Path $py)) { throw "No venv at $py - see train\requirements.txt" }
function Run([string[]]$cmd) { & $py @cmd; if ($LASTEXITCODE -ne 0) { throw "failed: $py $cmd" } }

$common = @('--wordlist-en', $EnList, '--wordlist-ru', $RuList)
$fit    = @('--steps', $Steps, '--pool', 2000000, '--batch', 1024, '--threads', 4, '--log-every', 250)

Push-Location $train
try {
  Write-Host "`n== Stage 1: held-out models + evaluation ==" -ForegroundColor Cyan
  Run (@('train.py', '--lang', 'both') + $common + $fit + @('--out', '..\models\heldout'))
  Run (@('evaluate.py', '--models', '..\models\heldout', '--write-meta') + $common)

  Write-Host "`n== Stage 2: shipped models (all words) ==" -ForegroundColor Cyan
  Run (@('train.py', '--lang', 'both', '--train-all', '--offset-from', '..\models\heldout') + $common + $fit + @('--out', '..\models'))
  Copy-Item ..\models\heldout\meta.json ..\models\meta.json -Force
  Run @('make_reference.py')
} finally { Pop-Location }

Push-Location (Join-Path $root 'daemon')
try {
  cargo test
  if ($LASTEXITCODE -ne 0) { throw 'cargo test failed' }
  cargo build --release
  if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
} finally { Pop-Location }
Write-Host "`nDone: daemon\target\release\lmswitch.exe (models are baked in)." -ForegroundColor Green
Write-Host "Thresholds to put in config.toml: models\meta.json  ->  thresholds"
