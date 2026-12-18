<#
  Guided live test of the real keyboard hook - the one thing the automatic tests cannot cover.

  Why manual? Windows marks every programmatically sent keystroke as "injected", and lmswitch ignores
  those on purpose (otherwise it would react to its own typing). Only a real keyboard produces events
  the hook accepts, so a human has to type. This script makes that quick and objective:

    1. Start the daemon (the test window is hosted by powershell.exe, which the normal config
       excludes, so use the test config that only excludes password managers):
           daemon\target\release\lmswitch.exe --debug --config scripts\manual-test.config.toml
    2. Run this script:       powershell -STA -File scripts\manual-test.ps1
    3. Follow the prompt for each step: set the layout it names, do what it says, click "Check".

  The script never sends keys itself. It only reads what ended up in its own text box and, for the
  clipboard steps, compares the clipboard before and after. Steps marked (look) ask you a yes/no
  question, because a menu bar that flashes or a chime is something only a person can judge.
  NOTE: the clipboard steps replace whatever is on your clipboard with a test value.
#>
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

# Is the daemon running, and with the test config?
$daemon = @(Get-CimInstance Win32_Process -Filter "Name = 'lmswitch.exe'" -ErrorAction SilentlyContinue)
if ($daemon.Count -eq 0) {
  [void][Windows.Forms.MessageBox]::Show("lmswitch.exe is not running.`r`n`r`nStart it first:`r`n  lmswitch.exe --debug --config scripts\manual-test.config.toml", 'lmswitch guided test')
  return
}
if (-not ($daemon | Where-Object { $_.CommandLine -match 'manual-test\.config' })) {
  $answer = [Windows.Forms.MessageBox]::Show("lmswitch is running, but not with scripts\manual-test.config.toml.`r`n`r`nThis window lives in powershell.exe, which the normal config EXCLUDES, so every step would fail.`r`n`r`nContinue anyway?", 'lmswitch guided test', 'YesNo', 'Warning')
  if ($answer -ne 'Yes') { return }
}

# layout    : EN / RU = layout to select before starting.
# keys      : what to press (display only).  <Pause> = the Pause/Break key.
# expect    : what the box must contain afterwards (case-sensitive).
# seed      : text placed in the box before the step; you select it and press the hotkey.
# rich      : use a RichTextBox. Its window class is not a plain Edit, so selection actions take the
#             clipboard route (Ctrl+C, convert, type, restore) instead of reading the control directly.
# clip      : prepare the clipboard first: canary (a known text) | image | rtf (bold text + plain text),
#             and verify it afterwards.
# ask       : (look) step: no text check, you answer a yes/no question instead.
$steps = @(
  @{ title = 'Wrong layout, Russian word';   layout = 'EN'; keys = 'ghbdtn ';          expect = 'привет ';
     hint = 'Type the letters g h b d t n then Space. The word should turn into привет and the layout should flip to RU.' }
  @{ title = 'Wrong layout, English word';   layout = 'RU'; keys = 'hello ';           expect = 'hello ';
     hint = 'Select the RU layout and press the keys h e l l o then Space (they print руддщ). It should become hello.' }
  @{ title = 'IT terms stay untouched';      layout = 'EN'; keys = 'docker nginx yaml sudo '; expect = 'docker nginx yaml sudo ';
     hint = 'Type the four words with Space after each. Nothing may change.' }
  @{ title = 'Contractions stay untouched';  layout = 'EN'; keys = "it's don't i'm ";    expect = "it's don't i'm ";
     hint = 'Type exactly this. Nothing may change.' }
  @{ title = 'Two words, second needs no fix'; layout = 'EN'; keys = 'ghbdtn vbh ';    expect = 'привет мир ';
     hint = 'After the first word flips the layout, the second is typed correctly on its own (vbh -> мир).' }
  @{ title = 'Caps Lock on';                 layout = 'EN'; keys = 'GHBDTN ';          expect = 'ПРИВЕТ ';
     hint = 'Turn Caps Lock ON first, then type the letters (or hold Shift for no Caps Lock). Turn it OFF afterwards.' }
  @{ title = 'Undo with Pause';              layout = 'EN'; keys = 'ghbdtn <Pause>';   expect = 'ghbdtn ';
     hint = 'Type ghbdtn then Space (it becomes привет), then press the Pause/Break key: it must go back to ghbdtn.' }
  @{ title = 'Pause converts a short word';  layout = 'EN'; keys = 'rfr <Pause>';      expect = 'как ';
     hint = 'rfr is only 3 letters, so it is NOT converted by itself. Type rfr then Space, then press Pause: it must become как.' }
  @{ title = 'Code-like text is never touched'; layout = 'EN'; keys = 'ghbdtn123 P@ssw0rd! '; expect = 'ghbdtn123 P@ssw0rd! ';
     hint = 'Type exactly this. Nothing may change.' }

  # ---- LayoutFix features: actions on selected text -------------------------------------------
  @{ title = 'Selection: convert layout';    layout = 'EN'; keys = 'Ctrl+A, then Shift+Pause'; seed = 'ghbdtn vbh'; expect = 'привет мир';
     hint = 'The box already contains ghbdtn vbh. Click in it, press Ctrl+A to select everything, then Shift+Pause.' }
  @{ title = 'Selection: transliterate';     layout = 'EN'; keys = 'Ctrl+A, then Alt+ScrollLock'; seed = 'привет мир Щука'; expect = 'privet mir Shchuka';
     hint = 'Click in the box, Ctrl+A, then Alt+ScrollLock (Cyrillic becomes Latin).' }
  @{ title = 'Selection: case, lower to UPPER';  layout = 'EN'; keys = 'Ctrl+A, then Alt+Pause'; seed = 'hello world'; expect = 'HELLO WORLD';
     hint = 'Click in the box, Ctrl+A, then Alt+Pause.' }
  @{ title = 'Selection: case, UPPER to Title';  layout = 'EN'; keys = 'Ctrl+A, then Alt+Pause'; seed = 'HELLO WORLD'; expect = 'Hello World';
     hint = 'Click in the box, Ctrl+A, then Alt+Pause.' }
  @{ title = 'Selection: case, Title to lower';  layout = 'EN'; keys = 'Ctrl+A, then Alt+Pause'; seed = 'Hello World'; expect = 'hello world';
     hint = 'Click in the box, Ctrl+A, then Alt+Pause.' }
  @{ title = 'Rich box (clipboard route) + your clipboard comes back'; layout = 'EN'; keys = 'Ctrl+A, then Shift+Pause'; seed = 'ghbdtn vbh'; expect = 'привет мир';
     rich = $true; clip = 'canary';
     hint = 'This box is a RichTextBox, so the daemon copies the selection through the clipboard. A test text was put on your clipboard first; it must still be there afterwards.' }
  @{ title = 'Rich box: an IMAGE on the clipboard survives'; layout = 'EN'; keys = 'Ctrl+A, then Alt+Pause'; seed = 'hello world'; expect = 'HELLO WORLD';
     rich = $true; clip = 'image';
     hint = 'A small image was put on your clipboard. After the conversion it must still be an image of the same size.' }
  @{ title = 'Paste without formatting';     layout = 'EN'; keys = 'Ctrl+Alt+V'; seed = ''; expect = 'BOLD';
     rich = $true; clip = 'rtf';
     hint = 'The clipboard holds the word BOLD in bold. Click in the box and press Ctrl+Alt+V: BOLD must appear WITHOUT bold.' }

  # ---- things only a person can judge ---------------------------------------------------------
  @{ title = '(look) Alt hotkeys do not open menus'; layout = 'EN'; keys = 'in Notepad: select text, press Alt+Pause'; ask = 'In Notepad (not here): type a few words, select them, press Alt+Pause. Then Alt+ScrollLock. Did the Notepad MENU BAR stay quiet both times (no highlighted File, no underlined letters)?';
     hint = 'Open Notepad. An Alt press without another key normally activates the menu bar; lmswitch masks that.' }
  @{ title = '(look) Tray icon shows EN / RU'; layout = 'EN'; keys = 'switch layouts with Win+Space'; ask = 'Look at the tray icon while you switch layouts. Blue EN for English, red RU for Russian, within about a quarter of a second? Does hovering show "lmswitch - active | EN" (or RU)?';
     hint = 'The icon follows the layout of the window you are typing in. Pausing in the tray menu turns it grey.' }
  @{ title = '(look) Chime after auto-correct'; layout = 'EN'; keys = 'ghbdtn <Space>'; ask = 'Type ghbdtn and Space in any normal program. Did you hear a short soft two-note chime? Then tray menu -> "Sound on auto-correct" off: no chime any more?';
     hint = 'The chime plays only after an AUTOMATIC correction, not after a hotkey.' }
  @{ title = '(look) Hotkeys dialog'; layout = 'EN'; keys = 'tray menu -> Hotkeys...'; ask = 'Tray menu -> Hotkeys... Click "Cycle selection case", press Ctrl+Alt+K, Save. Does Ctrl+Alt+K now cycle case (try it here after Ctrl+A) and Alt+Pause no longer? Then open it again and press Defaults + Save. Back to normal?';
     hint = 'Saved hotkeys go to scripts\manual-test.hotkeys.txt (not your real hotkeys.txt). Duplicates and bare letters must be refused with a message.' }
  @{ title = '(look) Start with Windows'; layout = 'EN'; keys = 'tray menu -> Start with Windows'; ask = 'Tray menu -> Start with Windows: tick it. Does Settings > Apps > Startup (or: reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v lmswitch) now list lmswitch? Untick it: is it gone again? Then tick it, open Task Manager > Startup apps, set lmswitch to Disabled and reopen the tray menu: the tick must be gone. (Leave it UNticked at the end if you started the daemon with the test config.)';
     hint = 'The entry is a per-user Run value holding the full command line of this daemon. If a Task Scheduler task named lmswitch exists you get an explanation instead.' }
  @{ title = 'Auto-correct toggle'; layout = 'EN'; keys = 'tray: untick "Auto-correct on Space", then ghbdtn <Pause>'; expect = 'привет ';
     hint = 'Untick Auto-correct on Space in the tray menu. Type ghbdtn then Space: nothing may change. Then press Pause: it becomes привет. Tick the option again afterwards.' }
)

$script:index = -1
$script:results = @()
$script:canary = $null
$script:imageSize = $null

$form = New-Object Windows.Forms.Form
$form.Text = 'lmswitch - guided live test'
$form.Size = New-Object Drawing.Size(720, 520)
$form.StartPosition = 'CenterScreen'
$form.Font = New-Object Drawing.Font('Segoe UI', 10)

$title = New-Object Windows.Forms.Label
$title.Location = '12,10'; $title.Size = '680,24'; $title.Font = New-Object Drawing.Font('Segoe UI', 12, [Drawing.FontStyle]::Bold)
$layout = New-Object Windows.Forms.Label
$layout.Location = '12,40'; $layout.Size = '680,24'
$keys = New-Object Windows.Forms.Label
$keys.Location = '12,66'; $keys.Size = '680,24'
$hint = New-Object Windows.Forms.Label
$hint.Location = '12,94'; $hint.Size = '680,64'
$box = New-Object Windows.Forms.TextBox
$box.Location = '12,166'; $box.Size = '680,100'; $box.Multiline = $true; $box.Font = New-Object Drawing.Font('Consolas', 13)
$rbox = New-Object Windows.Forms.RichTextBox
$rbox.Location = '12,166'; $rbox.Size = '680,100'; $rbox.Font = New-Object Drawing.Font('Consolas', 13); $rbox.Visible = $false
$status = New-Object Windows.Forms.Label
$status.Location = '12,276'; $status.Size = '680,60'; $status.Font = New-Object Drawing.Font('Segoe UI', 11, [Drawing.FontStyle]::Bold)
$check = New-Object Windows.Forms.Button
$check.Text = 'Check'; $check.Location = '12,385'; $check.Size = '120,36'
$skip = New-Object Windows.Forms.Button
$skip.Text = 'Skip step'; $skip.Location = '142,385'; $skip.Size = '120,36'
$log = New-Object Windows.Forms.Label
$log.Location = '12,430'; $log.Size = '680,50'; $log.ForeColor = 'DimGray'
$form.Controls.AddRange(@($title, $layout, $keys, $hint, $box, $rbox, $status, $check, $skip, $log))

function Get-Box { if ($rbox.Visible) { return $rbox } else { return $box } }

function Prepare-Clipboard($kind) {
  $script:canary = $null; $script:imageSize = $null
  switch ($kind) {
    'canary' {
      $script:canary = 'lmswitch-canary-' + [guid]::NewGuid().ToString('N').Substring(0, 8)
      [Windows.Forms.Clipboard]::SetText($script:canary)
    }
    'image' {
      $bmp = New-Object Drawing.Bitmap 40, 30
      $g = [Drawing.Graphics]::FromImage($bmp); $g.Clear([Drawing.Color]::CornflowerBlue); $g.Dispose()
      [Windows.Forms.Clipboard]::SetImage($bmp)
      $script:imageSize = '40x30'
    }
    'rtf' {
      $data = New-Object Windows.Forms.DataObject
      $data.SetData([Windows.Forms.DataFormats]::Rtf, '{\rtf1\ansi {\b BOLD}}')
      $data.SetData([Windows.Forms.DataFormats]::UnicodeText, 'BOLD')
      [Windows.Forms.Clipboard]::SetDataObject($data, $true)
    }
  }
}

function Show-Step {
  $script:index++
  if ($script:index -ge $steps.Count) { Finish; return }
  $s = $steps[$script:index]
  $n = $script:index + 1
  $title.Text = "Step $n of $($steps.Count): $($s.title)"
  $layout.Text = "1) Select the $($s.layout) layout (Win+Space), click into the box below."
  $keys.Text = "2) Press the keys:   $($s.keys)"
  $hint.Text = $s.hint
  $rich = [bool]$s.rich
  $rbox.Visible = $rich; $box.Visible = -not $rich
  $c = Get-Box
  $c.Text = if ($s.seed) { $s.seed } else { '' }
  if ($s.clip) { Prepare-Clipboard $s.clip }
  $status.Text = ''
  if ($s.ask) { $box.Visible = $false; $rbox.Visible = $false; $hint.Text = $s.ask } else { $c.Focus() | Out-Null }
}

function Finish {
  $pass = ($script:results | Where-Object { $_.ok }).Count
  $failed = $script:results | Where-Object { -not $_.ok -and -not $_.skipped }
  $title.Text = "Done: $pass of $($script:results.Count) steps passed"
  $layout.Text = ''; $keys.Text = ''; $hint.Text = ''
  $check.Enabled = $false; $skip.Enabled = $false
  $summary = ($script:results | ForEach-Object { '{0}  {1}' -f $(if ($_.skipped) { 'SKIP' } elseif ($_.ok) { 'PASS' } else { 'FAIL' }), $_.title }) -join "`r`n"
  $box.Visible = $true; $rbox.Visible = $false
  $box.Text = $summary
  if ($failed) {
    $status.ForeColor = 'Firebrick'
    $status.Text = "$(@($failed).Count) step(s) failed - see README 'What is verified, and what is not'. Run lmswitch with --debug and look at the verdict / 'hotkey result' lines."
  } else {
    $status.ForeColor = 'SeaGreen'; $status.Text = 'All attempted steps passed.'
  }
  Write-Host $summary
}

function Test-Step($s) {
  # returns @(ok, message)
  if ($s.ask) {
    $a = [Windows.Forms.MessageBox]::Show($s.ask, $s.title, 'YesNo', 'Question')
    return @(($a -eq 'Yes'), 'you answered ' + $a)
  }
  $c = Get-Box
  $problems = @()
  if ($c.Text -cne $s.expect) { $problems += "expected [$($s.expect)] but the box contains [$($c.Text)]" }
  if ($s.clip -eq 'canary') {
    $now = if ([Windows.Forms.Clipboard]::ContainsText()) { [Windows.Forms.Clipboard]::GetText() } else { '<no text>' }
    if ($now -cne $script:canary) { $problems += 'your clipboard text was NOT restored' }
  }
  if ($s.clip -eq 'image') {
    if (-not [Windows.Forms.Clipboard]::ContainsImage()) { $problems += 'the clipboard image is gone' }
    else {
      $img = [Windows.Forms.Clipboard]::GetImage()
      if (("$($img.Width)x$($img.Height)") -ne $script:imageSize) { $problems += "the clipboard image changed size ($($img.Width)x$($img.Height))" }
    }
  }
  if ($s.clip -eq 'rtf') {
    $c.SelectAll()
    if ($c.SelectionFont -and $c.SelectionFont.Bold) { $problems += 'the pasted text is still bold' }
  }
  return @(($problems.Count -eq 0), ($problems -join '; '))
}

$check.Add_Click({
  $s = $steps[$script:index]
  $r = Test-Step $s
  $script:results += [pscustomobject]@{ title = $s.title; ok = [bool]$r[0]; skipped = $false }
  if ($r[0]) { $log.Text = "Step $($script:index + 1): PASS" }
  else       { $log.Text = "Step $($script:index + 1): FAIL - $($r[1])" }
  Show-Step
})
$skip.Add_Click({
  $s = $steps[$script:index]
  $script:results += [pscustomobject]@{ title = $s.title; ok = $false; skipped = $true }
  Show-Step
})

Show-Step
[void]$form.ShowDialog()
