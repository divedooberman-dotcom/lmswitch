# lmswitch

Offline, automatic **EN ↔ RU keyboard-layout switching for Windows 11** - a small replacement for
Punto Switcher. You type `ghbdtn` on the English layout, press Space, and it becomes `привет` (and the
layout flips to Russian); `руддщ` on the Russian layout becomes `hello`.

* **No cloud, no dictionary file, no ML runtime.** Two character-level language models (5-layer, 24-wide
  Llama-style transformers, int8 weights) decide whether a word reads more like text in the other layout.
  They are ~33 KB (EN) and ~36 KB (RU), baked into a single ~0.5 MB `lmswitch.exe` written in Rust.
* **Private.** Typed text is never written to disk (one opt-in exception, see [Privacy](#privacy)).
* Tray icon that shows **EN / RU** for the window you are typing in, pause, hot-reloadable exceptions,
  per-program exclusion list, manual override hotkey.
* The Punto Switcher / LayoutFix extras: **convert / transliterate / change case of selected text**, **paste without
  formatting**, a soft **chime** after an automatic fix and a **Hotkeys...** dialog - see [Hotkeys and selection tools](#hotkeys-and-selection-tools).

```
you type  ghbdtn␠  ──►  keystrokes → "ghbdtn" (EN reading) and "привет" (RU reading)
                         LL(EN model | ghbdtn) = -2.3   LL(RU model | привет) = +0.8
                         Δ = LL(alt) − LL(current) = +3.1  >  threshold  ──►  erase, switch layout, retype
```

## Repository layout

| Path | What |
|---|---|
| `daemon/` | The Rust crate. `src/` = key tables, word buffer, int8 engine, decision rule, Windows layer (`src/win/`); two binaries: `lmswitch` (the tray daemon) and `lmscore` (CLI scorer). |
| `train/` | Python + PyTorch: dataset builder, model, training, int8 packing, evaluation, CLI scorer, smoke test. |
| `models/` | `en.bin`, `ru.bin` (packed int8, what the daemon embeds), `meta.json` (tuned thresholds + metrics), `heldout/` (the evaluation models, see [Tuning](#tuning)). |
| `config.toml` | Thresholds, min length, hotkeys, excluded programs, debug flag - heavily commented. |
| `exceptions.txt` | Words that must never be auto-switched (hot-reloaded). |
| `hotkeys.txt` | Optional, written by the tray's *Hotkeys...* dialog (`action=Combo` lines); overrides `[hotkeys]` in `config.toml`. Personal, so git-ignored. |
| `keymap.tsv` | The one QWERTY ↔ ЙЦУКЕН table both Python and Rust read/test against. |
| `scripts/` | `train_all.ps1` (rebuild everything), `package.ps1` (zip to hand out), `manual-test.ps1` + `manual-test.config.toml` (guided live test; the config keeps `powershell.exe`, which hosts the test window, from being excluded), `install-startup.ps1` (Task Scheduler). |
| `ROADMAP.md` | What works, what is next, and the numbers each step is judged by. |
| `daemon/tests/` | Unit-level golden/parity/Win32 tests and `typing_sim.rs`, the end-to-end typing simulation (fixtures in `tests/data/`). |

## Build and run

Needs Windows 11, [Rust](https://rustup.rs) (MSVC toolchain), and the **English (US)** and **Russian**
keyboard layouts installed.

```powershell
cd daemon
cargo build --release                 # -> target\release\lmswitch.exe  (~0.5 MB, models included)
cargo test                            # unit tests + keymap golden + Rust-vs-PyTorch parity + Win32 smoke tests

.\target\release\lmswitch.exe --selftest   # runs the real models + decision rule on a word list, no hooks
.\target\release\lmswitch.exe              # start in the tray (a blue ⇄ icon)
.\target\release\lmswitch.exe --debug      # same, with the debug console open
```

`lmswitch.exe` looks for `config.toml` next to itself, then in the current folder, then a few folders
above (so the repo's copy is found from `target\release`). `--config <file>` overrides. To "install" it, copy
`lmswitch.exe`, `config.toml` and `exceptions.txt` into one folder.

**Hand it to someone else:** `.\scripts\package.ps1` builds `dist\lmswitch\` (exe, config, exceptions, README) and `dist\lmswitch-<version>.zip`.

**Tray menu:** Pause / Resume · Reload config && exceptions · Debug mode (console) · Exit.
Double-click the icon to pause. A grey icon means paused.

**Manual override** (`Pause` key by default, `hotkeys.manual_convert`): while you are in the middle of a
word it converts that word; right after a word + Space it converts that word again, so it also **undoes** an
automatic switch.

### Checking a word from the command line

```powershell
cd daemon
cargo run -q --bin lmscore -- ghbdtn руддщ docker nginx yaml sudo всю "it's"
```
```
# models embedded in the executable; base thresholds en->ru -0.30, ru->en 0.25, min_length 3
on screen         lay  alt reading         LL(cur)  LL(alt)       Δ   needs  decision
ghbdtn            EN   привет               -2.394    0.807   3.201    0.30  SWITCH -> привет
руддщ             RU   hello                -2.991    0.768   3.759    1.55  SWITCH -> hello
docker            EN   вщслук                0.425   -2.358  -2.783    0.30  keep (Δ below threshold)
nginx             EN   тпштч                -1.406   -3.363  -1.957    1.00  keep (Δ below threshold)
yaml              EN   нфьд                 -0.697   -3.533  -2.836    1.30  keep (Δ below threshold)
sudo              EN   ыгвщ                 -0.466   -5.455  -4.989    1.30  keep (Δ below threshold)
всю               RU   dc.                   0.000    0.000   0.000    2.75  keep (other layout would not give a word)
it's              EN   шеэы                  0.834   -2.941  -3.775    1.30  keep (Δ below threshold)
```
`needs` = base threshold + length margin; the word is switched when `Δ` is above it.
(`train\score.py` does the same in Python from the same `.bin` files; it applies the margins and the word guard but
not the exceptions list or the code-like check, which can only ever *prevent* a switch.)

## Hotkeys and selection tools

These come from LayoutFix 1.2.1 and Punto Switcher. They sit *next to* the language-model decision and never change it:
the same Δ, thresholds, length margins and "must be a word" guard decide every automatic fix.

| Default | Action (`hotkeys.txt` name) | What it does |
|---|---|---|
| `Pause` | convert or undo last word (`last-word`) | converts the word in progress, or toggles the one just finished (so it undoes / redoes an automatic fix) |
| `Shift+Pause` | convert selection (`selection`) | retypes the selected text on the other layout: `ghbdtn vbh` ↔ `привет мир`. Text that is only Latin while RU is active (or only Cyrillic while EN is active) is converted the way round that makes sense |
| `Alt+ScrollLock` | transliterate (`translit`) | Cyrillic → Latin (`привет` → `privet`, `щ` → `shch`) or Latin → Cyrillic (`shchuka` → `щука`) |
| `Alt+Pause` | cycle case (`case`) | lower → UPPER → Title Case → lower |
| `Ctrl+Alt+V` | paste without formatting (`paste-plain`) | pastes the clipboard's text only; replaces the clipboard with that plain text, like LayoutFix |
| *none* | pause / resume (`toggle-pause`) | optional |

**Tray menu:** Pause / Resume · **Auto-correct on Space** (off = only the hotkeys convert; the verdict is still computed) ·
**Sound on auto-correct** · **Hotkeys...** · **Start with Windows** · Reload · Debug mode · Exit. The two toggles last until the next *Reload* or restart;
their start values are `general.auto_correct` and `feedback.sound` in `config.toml`.

**Hotkeys... dialog.** Click a box and press the combination. *Clear* disables an action, *Defaults* restores the list, *Save*
validates and writes `hotkeys.txt` (to a temp file first, then an atomic replace). Save refuses two actions on one combination,
and refuses a bare letter, digit or Space (a hotkey like that would swallow ordinary typing). Changes apply at once; if the file
cannot be written (read-only folder) they stay active until exit and you are told so. Hand-editing works too:
`config.toml` `[hotkeys]` gives the starting values, `hotkeys.txt` overrides them, and a broken file makes *Reload* keep the old
settings and show the error.

**How a selection action works** (and why it is built that way):

1. The hook swallows the hotkey and does nothing else; the work happens from a 20 ms timer, never in the hook, because a hook
   that waits makes Windows drop it.
2. It waits (up to 0.6 s) until Shift / Ctrl / Alt / Win are physically up. Otherwise our `Ctrl+C` would reach the program as
   `Ctrl+Shift+C` (DevTools in browsers) or our `Ctrl+V` as `Ctrl+Alt+V` again.
3. **Standard Edit boxes** (dialog fields, classic Notepad; the Windows 11 Notepad uses a different control and takes route 4) are
   read and written directly: no clipboard at all. Password and read-only fields are left alone.
4. **Everything else**: the whole clipboard (every format: text, images, file lists, rich text) is copied to memory, `Ctrl+C`
   is sent, the result is accepted only if the clipboard's sequence number changed **and** the clipboard owner is the
   program we asked (the window's process or the focused control's process, which differ in WebView2 apps), the text is converted, typed over the selection as Unicode (or `EM_REPLACESEL` in Edit/RichEdit
   controls), and the original clipboard is put back in its original format order - but only if nobody else has written to it
   in between. If any format cannot be preserved (a palette or bitmap that has no DIB, an owner-drawn format, a format the
   program refuses to hand over, over 64 MB) nothing is touched and a notification names the format. Enhanced metafiles
   (Word, Excel) are preserved.
5. A key press, a mouse click or a focus change while it waits cancels the action and restores the clipboard.
6. For the Alt hotkeys an unassigned key (`0xE8`) is pressed while Alt is down, so the program does not see a bare Alt tap and
   open its menu bar (the same trick AutoHotkey uses).

**Apps with a built-in terminal (Claude desktop app, Cursor, Windsurf):** from outside, the terminal pane is an ordinary text
box, so the selection hotkeys would press `Ctrl+C` there and interrupt the running command. They are therefore blocked by program
name: `[exclude] selection_processes` in `config.toml` (default `claude.exe`, `cursor.exe`, `windsurf.exe`). Automatic correction
and plain paste are not affected. Remove a program from that list only if you never use its terminal pane. The same
list makes the failure notification name the processes involved, so a mismatch is easy to diagnose.

**Not available:** selection actions in the console (`cmd`, PowerShell/PSReadLine, Windows Terminal - LayoutFix has a helper
script for classic consoles; here they refuse to run in any terminal even if you remove it from the exclusion list, because the
`Ctrl+C` they send would interrupt the running program), and in programs on the exclusion list, in elevated windows, in
lmswitch's own dialogs, and with a layout other than EN/RU.

## How the decision is made

1. **Keystrokes, not characters.** The hook records physical keys (scan codes + Shift/Caps) and maps them
   through `keymap.tsv`, so the word is known in *both* layouts regardless of which one is active. Seven keys
   (`` ` `` `[` `]` `;` `'` `,` `.`) are punctuation in EN but letters in RU (`ё х ъ ж э б ю`); they are
   treated as letters when scoring the RU reading and as word-edge punctuation when scoring the EN one.
2. **Score.** Both readings go through the matching int8 model: `LL = (Σ log p(char) + log p(end)) / (n+1) − offset`
   (per-character log-likelihood in nats, the offset centres each model on ordinary text).
   `Δ = LL(alt) − LL(current)`.
3. **Switch only if all hold:** length ≥ `min_length` (3) · word not in `exceptions.txt` · it does not look like a
   password/ID/code (digits, interior symbols, camelCase/mixed case) · the other layout would turn it into a **word**
   (≥ 3 letters, only letters / `'` / `-` inside - so `всю` is never "fixed" into `dc.` and `лхп` never into `k[g`) ·
   `Δ > threshold(direction) + length_margin(letters)`.
4. **Replace.** The hook swallows the Space, and the message loop sends the exact number of Backspaces,
   switches the layout (`WM_INPUTLANGCHANGEREQUEST` to the focused window, optional hotkey fallback), types the
   converted word as Unicode events, then a real Space.
5. **The word buffer resets** on mouse clicks, arrows, Home/End/Delete, Tab, Enter, Esc, Ctrl/Alt/Win
   shortcuts (Shift does not), and when the focused window changes.

Our own synthetic keystrokes carry `LLKHF_INJECTED` and are ignored first thing in the hook, so there is no feedback loop.

## Tuning

Everything that decides "switch or not" is in `config.toml`:

| Setting | Effect |
|---|---|
| `threshold_en_to_ru`, `threshold_ru_to_en` | Base Δ needed for text typed on the EN layout / RU layout. Higher = safer, more missed switches. |
| `length_margin()` in `daemon/src/decision.rs` | Extra Δ for short words: `+2.5` (3 letters), `+1.6` (4), `+1.3` (5), `+0.6` (6-7), `0` (8+). "Letters" = keystrokes after trimming sentence punctuation from both ends. |
| `min_length` | Words shorter than this are never touched. |
| `exceptions.txt` | The surgical fix for one word. |

**Why short words need so much margin.** Held-out words (never trained on), weights ∝ √frequency, per direction:
the smallest threshold that keeps false switches ≤ 0.05% (this is what `length_margin` was read off), and the recall you get.

| letters | EN→RU threshold (recall) | RU→EN threshold (recall) |
|---|---|---|
| 3 | 2.15 (29%) | 2.95 (33%) |
| 4 | 1.50 (65%) | 1.80 (76%) |
| 5 | 1.15 (87%) | 1.45 (92%) |
| 6-7 | 0.20 (99.3%) | 1.00 (98.6%) |
| 8+ | −0.30 (99.9%) | 0.30 (100%) |

(RU→EN is table-wise much better than it used to be thanks to the "must be a word" guard above: the worst false switches
were all things like `всю → dc.`.) Three letters are often a valid word in both layouts, so the daemon is deliberately
shy there: it prefers one missed switch (press `Pause`) over silently mangling a correct word. In running text this matters
less than the per-word-type recall suggests, because the common short words score well: of the 60 most frequent 3-4 letter
words, 44 (EN) / 46 (RU) are switched when typed on the wrong layout - the misses are `the not are but get` and `все его она они`
(partly in-sample, the very top words are in the training data).

**Re-tuning after you change anything** (data, model size, margins, target false-switch rate):

```powershell
cd train
.\.venv\Scripts\python evaluate.py --models ..\models\heldout --write-meta --target-fpr 0.0005
```
prints, on words the model never trained on: false-switch rate and recall per direction, a per-length table, a
threshold sweep, the hand-made list (`eval_data\handmade_pairs.tsv`, 143 cases), and the spec examples; it
writes the tuned thresholds to `meta.json`. `--margins "3:2.4,4:1.6,..."` tries other margin curves, `--target-fpr`
moves the operating point (0.001 = 0.1%). Copy the numbers into `config.toml` (and `length_margin` if you changed it).

Held-out numbers (TEST split of the stage-1 models in `models/heldout/` - words they never trained on and that were
never used for tuning; weights ∝ √count):

| | false-switch rate | recall |
|---|---|---|
| EN→RU | 0.051% | 94.4% |
| RU→EN | 0.064% | 92.5% |

Per word *type* (every distinct word counts once, so rare names and junk tokens weigh as much as "the") the false-switch rate
is ≈ 0.12-0.14%. Recall by length (EN / RU): 3 letters 12% / 26% · 4 letters 76% / 72% · 5 letters 90% / 88% ·
6-8 letters 99% / 99% · 9+ letters 99.9% / 100%. The hand-made list (`train/eval_data/handmade_pairs.tsv`, 143 cases:
IT terms, contractions, short words, both directions) is handled correctly 134 times; the 9 misses are short English/IT
words typed on the Russian layout (`the git npm pnpm kubectl github`, `i'm`, and `вот`→`djn`).

**These numbers describe `models/heldout/`, not the shipped `models/*.bin`.** The shipped models are trained on *all*
words, so there is no clean test set left for them; their thresholds are reused from stage 1. I checked that this transfers:
the centred log-likelihood of random letter strings moved by only −0.02 (EN) / −0.04 (RU) nats between the two sets of
models, i.e. the calibration did not drift (real words score +0.11…0.14 higher, as expected - the final models have now seen them).

**Debug mode** (tray menu, or `--debug`): a console prints one line per finished word: its length, the
layout, both scores, Δ, the margin it needed and the verdict. It never shows the word itself.

## Training pipeline (`train/`)

```powershell
cd train
python -m venv .venv
.\.venv\Scripts\pip install --index-url https://download.pytorch.org/whl/cpu torch
.\.venv\Scripts\pip install numpy

.\.venv\Scripts\python smoke_test.py          # ~2 min, synthetic data, writes only to a temp dir: proves the whole pipeline
.\.venv\Scripts\python score.py ghbdtn руддщ docker nginx yaml sudo
```

Full run (`scripts\train_all.ps1` does all of it): needs two "word count" lists, e.g.
[FrequencyWords](https://github.com/hermitdave/FrequencyWords) `en_full.txt` / `ru_full.txt` (OpenSubtitles).

1. **Held-out run** - `python train.py --lang both --steps 6000 --out ..\models\heldout`. Words are bucketed by
   `crc32(word) % 20`: bucket 0 = TUNE, 1 = VAL, 2 = TEST, the rest = training. Tokens are lower-cased, `ё→е`,
   and decorated like real typing (trailing `, . ? ! …`, leading quotes/brackets, stray unknown symbols);
   hand-written IT jargon (`data/it_terms_*.txt`) and English contractions (`data/contractions_en.txt` - the
   subtitle list is split at apostrophes, so `it's`/`don't` were missing) are added.
2. **Evaluate / tune** on that model: `python evaluate.py --models ..\models\heldout --write-meta`.
3. **Final run** - `python train.py --lang both --steps 6000 --train-all --offset-from ..\models\heldout --out ..\models`
   trains on *all* words (so frequent words that happened to be held out are not unknown to the shipped model)
   and reuses the held-out calibration offset, so the stage-1 thresholds carry over (see the drift check above).
4. `python make_reference.py` writes `models\reference.json` for the Rust parity test; then `cargo test`, `cargo build --release`.

**Model:** `LlamaForCausalLM`-style (RMSNorm, RoPE, SwiGLU, tied embeddings, no biases), 5 layers, hidden 24, 3 heads,
MLP 48 (EN) / 56 (RU), char vocab 41 (EN: `a-z ' - , . ? ! : ; " ( )`) / 46 (RU: `а-я` + punctuation) + 4 specials.
**int8:** weight-only, per-output-row symmetric scales (stored as f16, MSE-optimal clipping), f32 activations - mean
drift vs the fp32 checkpoint ≈ 0.01 nats/char. **Packed format** (`LMSW` v1): header (dims, flags, calibration
offset), vocab, tensors in a fixed order, FNV-1a checksum; the Rust loader rejects truncated/corrupt files.

**Milestone-3 check** (`cargo test --test parity`): `make_reference.py` evaluates ~490 strings with PyTorch on the
dequantised weights read back from the `.bin`; the Rust engine must reproduce the token ids exactly and the summed
log-likelihood within 5e-4 nats. Measured worst case ≈ 5e-5 nats.

## Start at logon

**From the tray menu (simplest):** right-click the icon → **Start with Windows**. A tick means it is on. This writes one value,
`lmswitch`, to `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (per user, no admin rights; *Settings → Apps → Startup*
lists it too). The value is `"<this lmswitch.exe>" --config "<the config.toml it is running with>"`, so it keeps working from a
folder with spaces and starts with the same settings. If you move the program, untick and tick again to refresh the path.
If you switch it off in *Settings → Apps → Startup* or Task Manager, Windows keeps the entry but marks it disabled; the menu
reads that mark, so the tick goes away, and ticking again re-enables it. If the Task Scheduler task below already exists, the
menu will not add a second entry and tells you how to remove the task first (the answer is looked up once at start-up, so a task
created later is not noticed until the next start; a second copy at logon would simply exit, because only one instance can run).

**Task Scheduler** (per-user, no admin needed; easiest):
```powershell
.\scripts\install-startup.ps1            # creates a "lmswitch" task that starts at your logon
.\scripts\install-startup.ps1 -Remove    # removes it
```
or by hand: `schtasks /Create /TN lmswitch /SC ONLOGON /RL LIMITED /TR "\"C:\Tools\lmswitch\lmswitch.exe\" --config \"C:\Tools\lmswitch\config.toml\""`

**Startup folder:** press `Win+R`, run `shell:startup`, and drop a shortcut to `lmswitch.exe` there
(Properties → Target: `"C:\Tools\lmswitch\lmswitch.exe" --config "C:\Tools\lmswitch\config.toml"`).

Run it as **your normal, non-elevated user**.

## Privacy

* Keystrokes live only in a small in-memory word buffer (≤ 40 keys) that is cleared on every word boundary.
* Nothing typed is ever written to a file, log or the debug console. Debug output = length, scores, verdict.
* **One opt-in exception:** `privacy.learn_exceptions_on_undo = true` makes the manual hotkey, when it
  *undoes an automatic switch*, append that word to `exceptions.txt`. That is a typed word on disk, so it is off by default.
* The daemon makes no network connections.

## Limitations and notes

* **Elevated windows.** Windows (UIPI) silently drops keys that a normal program sends to an "Run as administrator"
  window. The daemon compares its own integrity level with the target's (and treats anything it cannot read as out of
  reach), so it leaves such windows completely alone: no auto-switching, no swallowed Space. (Windows does *not* report a UIPI
  block to the sender - the keys just vanish - so this up-front check is the only protection against it.) If `SendInput`
  is refused outright for another reason (e.g. another program called `BlockInput`), the daemon hands the Space back,
  stops touching that window and says so in debug mode. Start lmswitch elevated only if you really need it to work in
  elevated windows.
* **One keyboard hook tool at a time.** Do not run lmswitch together with Punto Switcher or another layout switcher.
* **Layouts:** needs EN-US and RU installed. With more layouts, prefer `switching.method = "message"`; the hotkey fallback
  presses `layout_hotkey`, which cycles layouts rather than choosing one.
* Apps that ignore Unicode key events (some games, a few remote-desktop clients) will not accept the retyped text; add them to `[exclude]`.
* Terminals, Code and password managers are excluded by default; the daemon cannot see whether a field is a password
  field, so the code-like-token rule and the exclusion list are the safeguards.
* `Alt`/`Ctrl`/`Win` held when a manual hotkey fires are released while the text is retyped and pressed again afterwards;
  a modifier-less hotkey (the default `Pause`) avoids all of that.
* **Selection actions in editors that copy the whole line when nothing is selected** (Visual Studio, JetBrains IDEs, Sublime):
  `Ctrl+C` with an empty selection copies the current line there, so the action would convert and retype that line. Select
  something first. (LayoutFix has the same limit; VS Code is excluded by default.)
* The clipboard route needs the clipboard owner to be the focused window's process or the focused control's process. Programs
  that copy through some third process (a few Store/UWP apps) make the action stop with a notification. In that one case the
  original clipboard is **not** put back (we cannot tell our copy from someone else's write), so it may now hold the selection.
* A failed hotkey shows a notification with the reason (never the text); harmless endings (nothing selected, nothing to change)
  stay silent. The reason is also in the debug console.
* Selection actions refuse more than 10,000 characters in programs that are not Edit/RichEdit controls (the retyping is one
  blocking `SendInput`), and refuse selections with tabs or line breaks there (a custom control may take them as commands).
* The chime plays through the default Windows output device; an unplugged device simply makes no sound.

## Testing

```powershell
cd daemon
cargo test                                   # everything below except the live test
cargo test --test win_smoke -- --ignored    # optional: writes the real clipboard briefly and restores it
cargo test --test typing_sim -- --nocapture  # the typing simulation with its statistics
.\target\release\lmswitch.exe --selftest     # the shipped exe, real models, real config, 18 words
# guided LIVE test: start the daemon with the test config, then run the script (a human types)
.\target\release\lmswitch.exe --debug --config ..\scripts\manual-test.config.toml
powershell -STA -File ..\scripts\manual-test.ps1
```

| Layer | What it proves |
|---|---|
| 106 unit tests | key tables, word buffer and reset rules, decision rule + "must be a word" guard, config (incl. `hotkeys.txt` merge, atomic save, duplicate refusal), exceptions, `Core` state machine, **text tools** (layout conversion round-trips for every physical key, transliteration, case cycling), **hotkey bindings**, the chime WAV, the EN/RU icon glyphs, the autostart command line, registry helpers and the Windows "turned off in Startup settings" marker (on scratch keys, never the real `Run` key) |
| keymap golden, PyTorch parity | one key table for Python and Rust; Rust int8 engine = PyTorch within 1e-4 nats |
| `typing_sim` (12 tests) | a fake editor + a user + the real models/config/exceptions: **0 of 1,171** correctly typed words changed; URLs, passwords and commands untouched; wrong-layout sentences repaired; Pause undoes an automatic switch; 60,000 random key events never make `Core` delete more text than was typed |
| 6 Win32 smoke tests (+1 opt-in) | layouts, process info, integrity-level rule, all six tray icons, clipboard backup is read-only (no hooks, no injection). The opt-in `clipboard_round_trip_restores_every_format` (`-- --ignored`) briefly writes the real clipboard and checks it comes back identical |
| `train/smoke_test.py` | the whole training → packing → scoring → evaluating pipeline on synthetic data |
| `manual-test.ps1` | the one thing automation cannot do: the real hook with a real keyboard (Windows marks scripted keys as "injected" and lmswitch ignores those on purpose) |

Add a sentence to `daemon/tests/data/*.txt` and it is tested; every word the daemon gets wrong in real life belongs there.
See [ROADMAP.md](ROADMAP.md) for what is planned and the targets.

**Known weak spot (from the simulation):** a sentence that *starts* with a short word (`The`, `We`, `I'm`) keeps that word
garbled until a longer word flips the layout - only 45 % (EN) / 61 % (RU) of whole sentences come out fully right, although
long words are repaired 99.5-100 % of the time. Fixing the leading words retroactively is the first item of milestone M2.

## What is verified, and what is not

**Verified by tests and runs in this repo** (`cargo test`: 106 unit tests + keymap golden + parity + 12 typing-simulation tests + 6 Win32 smoke tests, all green):
key tables (golden test against `keymap.tsv`), word-buffer and reset rules, the decision rule incl. the "must be a word" guard,
the `Core` state machine for ~15 typing scenarios (auto-switch, undo, exceptions, Enter, window change…), config parsing,
exceptions hot-reload, the int8 engine against PyTorch (worst difference 2e-5 / 9e-5 nats over ~490 strings, token ids
identical), the packed-file loader's rejection of corrupt files, the Win32 helpers (layout list, process info, the
integrity-level rule, icon creation), `train/smoke_test.py` (whole pipeline on synthetic data) and the shipped executable's
`--selftest` (18 words through the real models and thresholds).

**Not exercised automatically:** the live `WH_KEYBOARD_LL` hook → `SendInput` → layout-change round trip inside real
applications, the tray menu, **the selection / clipboard hotkeys inside real programs, the Alt-menu masking, the Hotkeys dialog,
the EN/RU tray icon following the layout, the chime, and the Start with Windows menu item** (their pure logic and the clipboard backup/restore are tested; the
Windows side that talks to other programs is not), and the elevated-window guard against a real elevated window of the same user (only the integrity
comparison itself and the "system process is refused" case are tested). All of that needs an interactive desktop and would
type into whatever window has focus, so it has to be tried by hand. A 5-minute manual check:

1. Start `lmswitch.exe --debug` (a console shows one line per finished word: length, scores, Δ, verdict - never the word).
2. Notepad, EN layout: type `ghbdtn ` → expect `привет ` and the layout flipping to RU. Type `руддщ ` → expect `hello ` back on EN.
3. Press `Pause` right after an automatic switch → the word is converted back (undo). Press `Pause` in the middle of a word → it is converted.
4. Type `docker nginx yaml sudo ` on EN → nothing changes. Type `it's don't ` → nothing changes.
5. Turn **Caps Lock on** and type `GHBDTN ` → expect `ПРИВЕТ `.
6. Open an "Run as administrator" Notepad, type `ghbdtn ` → nothing should happen and the Space must still appear.
7. Same in Windows Terminal / VS Code (excluded by default) → nothing happens. Tray menu: Pause (grey icon), Resume, Reload, Exit.

8. The new features (the guided test covers all of them; start the daemon with `--config scripts\manual-test.config.toml`):
   select text and press `Shift+Pause` / `Alt+ScrollLock` / `Alt+Pause` in Notepad **and** in a RichTextBox/Word; with an image on
   the clipboard, check it is still there afterwards; `Ctrl+Alt+V` into Word pastes without bold; `Alt+Pause` in Notepad must
   not light up its menu bar; the tray icon must read EN / RU; a chime must follow an automatic fix.

If the layout does not flip in some application, try `switching.method = "message+hotkey"`.
