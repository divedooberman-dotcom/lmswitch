# lmswitch roadmap

Where the project is, what comes next, and how each step will be judged. Numbers below are measured, not hoped for:
they come from `cargo test` (incl. `tests/typing_sim.rs`), `train/evaluate.py` and `lmscore` on the shipped models.

## Where we are (v0.1)

| Area | State |
|---|---|
| Models | EN 32.5 KiB, RU 35.6 KiB int8 char-LMs; Rust inference matches PyTorch to 1e-4 nats |
| Daemon | tray app with an EN/RU indicator, `WH_KEYBOARD_LL` hook, `SendInput` replacement, exclusions, hotkeys (last word, selection layout, transliteration, case, paste-plain), Hotkeys dialog, chime, hot-reloaded exceptions, 572 KiB exe |
| Speed | ≈ 1 ms per decided word (measured with `lmscore`, includes process I/O); 30 ms cold start |
| Safety | **0 of 1,171** correctly typed words changed in the typing simulation (EN 577, RU 447, mixed 147); URLs, passwords, commands untouched |
| Repair | long words (4+ letters) typed on the wrong layout: **2 of 335** left garbled (EN), **0 of 317** (RU) |
| Weak spot | a sentence that *starts* with a short word (`The`, `We`, `I'm`, `как`) keeps it garbled: only **45 %** (EN) / **61 %** (RU) of whole sentences come out fully right |
| Tests | 106 unit · keymap golden · PyTorch parity · 12 typing-simulation · 6 Win32 smoke (+1 opt-in clipboard round-trip) · `--selftest` · pipeline smoke test |
| **Not yet proven** | the live hook / `SendInput` / tray path on a real desktop, **and the new selection / clipboard hotkeys, Alt-menu masking, Hotkeys dialog, tray indicator and chime** (needs a human at a real keyboard: `scripts/manual-test.ps1`, 23 steps) |

## Milestones

### M1 - Trust it (blocks calling this 1.0)  ·  *next*
Goal: one person has used it for a week without it ever corrupting text.

| # | Item | Done when |
|---|---|---|
| 1.1 | Run the guided live test (`scripts/manual-test.ps1`, with `--config scripts\manual-test.config.toml`) on Windows 11 and fix what breaks | all 23 steps pass; results noted in README |
| 1.2 | Application matrix by hand: Notepad, Word, Outlook, Edge/Chrome text fields, Teams, WhatsApp Desktop, RDP client, VS Code (excluded) | a table of ✔ / ✘ / "needs `message+hotkey`" per app in README |
| 1.3 | Caps Lock: today read with `GetKeyState` from the hook thread, which can be stale | step 6 of the live test passes; if it flakes, track the toggle ourselves from the hook |
| 1.4 | Elevated windows: the integrity-level guard has only been tested against a system process | test with an "Run as administrator" Notepad: no switching, Space still appears |
| 1.5 | Hook watchdog: Windows silently unhooks a low-level hook that is too slow or whose thread stalls | self-check every few seconds (a synthetic no-op key must arrive); re-install the hook if not; tray icon shows "hook lost" |
| 1.6 | Release hygiene: GitHub Actions on `windows-latest` running `cargo test` and `train/smoke_test.py` | green badge; PRs blocked on red |
| 1.7 | Selection / clipboard hotkeys in the real world: Word, Outlook, Edge/Chrome fields, Teams, WhatsApp, RDP; with images, files and rich text on the clipboard; Alt hotkeys against menu bars | a ✔ / ✘ table per app; the clipboard is always restored; no menu bar flashes |

### M2 - Fix more  ·  *highest user value*
Goal: whole sentences repaired, not just the first long word.

| # | Item | Why / evidence | Done when |
|---|---|---|---|
| 2.1 | **Retro-fix of leading short words.** After a confident switch, also convert the 1-3 preceding words that were typed on the same layout and left alone (`Еру weather…` → `The weather…`) | Simulation: this single effect is why only 45 % / 61 % of sentences are fully repaired | sentences fully repaired ≥ 90 % in `typing_sim`, with **no** new false switches on the three "correct typing" fixtures; opt-out switch in `config.toml` |
| 2.2 | Per-direction length margins (the open `TODO(human)` in `decision.rs`) | EN needs more margin at 4-5 letters, RU at 3 and 6-7; shared curve leaves EN 4-letter at 0.16 % false switches | weighted false-switch ≤ 0.05 % in **every** length bucket of `evaluate.py` |
| 2.3 | Context for short words: score the word together with the previous one (a bigram of "what language are we in") | `the / and / git / ssh` are missed because 3 letters carry little evidence; the previous word carries a lot | 3-letter recall ≥ 60 % at the same false-switch rate |
| 2.4 | ~~"Convert selection" hotkey~~ **built** (with transliteration, case cycling and plain paste; see README) - awaiting the live test in 1.7. Left to do: an undo for selection actions (today use the program's own Ctrl+Z) and console / PSReadLine support | select text, press hotkey → layout swapped in place |
| 2.5 | Caps Lock accident fix (`pRIVET`, `ПРИВЕТ` typed with Caps on by mistake) | frequent real-world slip | detected and repaired on Space, with undo |
| 2.6 | Opt-in local learning: words you undo go to exceptions; words you force-convert get a score boost | removes the long tail without retraining | per-user file, never leaves the machine, off by default |
| 2.7 | Better models: more data, 8-bit → still < 50 KiB each, hard-negative mining from simulation failures | keep recall while cutting the 0.12 % per-word-type false rate | `evaluate.py` per-type FPR ≤ 0.05 % |

### M3 - Ship it
| # | Item |
|---|---|
| 3.1 | Installer (MSIX or winget manifest), per-user, no admin; uninstall removes the logon task |
| 3.2 | Tray menu: ~~*Start with Windows* toggle~~ **built** (Run-key entry; see README); still to do: *Open config*, *Open exceptions*, *About / version* (already there: Auto-correct, Sound, Hotkeys...) |
| 3.3 | Per-app rules in `config.toml` by exe **and** window class/title (e.g. only browsers' address bar excluded) |
| 3.4 | ~~Soft tick on an automatic switch~~ **built** (chime, toggle in the tray). Left: tray-icon flash, undo toast for 2 s |
| 3.5 | Code signing so SmartScreen does not warn |
| 3.6 | Tray and messages in Russian and English |

### M4 - Beyond EN/RU  ·  *only if there is demand*
Pluggable layout pairs (`keymap.tsv` + two models per pair): Ukrainian, German, French AZERTY…, and a trainer
recipe per pair. ARM64 build. Arabic ↔ English for the Gulf is the obvious first candidate (right-to-left text needs care).

## Quality targets (the numbers that decide "good enough")

| Metric | Now | Target 1.0 | Measured by |
|---|---|---|---|
| False switches on correct text, per word (weighted) | 0.05-0.06 % | ≤ 0.05 % in every length bucket | `train/evaluate.py` |
| Correct fixtures changed | 0 / 1,171 | 0 | `typing_sim` |
| Whole sentences repaired when typed on the wrong layout | 45 % EN, 61 % RU | ≥ 90 % | `typing_sim` |
| Long words (4+) left garbled | 2 / 652 | ≤ 0.5 % | `typing_sim` |
| Latency per word | ≈ 1 ms | ≤ 5 ms | `lmscore` timing, later a hook timer |
| Memory of the running daemon | not measured | ≤ 15 MB working set | Task Manager during live test |
| Idle CPU | not measured | 0.0 % | Task Manager |

## Test strategy

The pyramid, from cheapest to most real:

1. **Unit tests** (`cargo test --lib`, 65): key tables, buffer rules, decision rule, config, exceptions.
2. **Golden / parity**: `keymap.tsv` is the single source of truth for Python and Rust; the Rust int8 engine must match PyTorch.
3. **Typing simulation** (`daemon/tests/typing_sim.rs`): a fake editor plus a user; real models, real `config.toml`,
   real `exceptions.txt`; fixtures in `daemon/tests/data/` (add a sentence = add a line). Includes a 60,000-event random
   stream that must never delete more text than was typed.
4. **Pipeline smoke test** (`train/smoke_test.py`): train on synthetic data → pack → score → evaluate, ~2 minutes.
5. **Win32 smoke tests**: layouts, process info, integrity levels, icons - no hooks, no injection.
6. **Guided live test** (`scripts/manual-test.ps1`): a human types, the script judges. Needed because Windows flags
   scripted keystrokes as *injected* and lmswitch ignores those on purpose.

Planned additions:
* CI on every push (M1.6).
* Property tests on `keymap` (`retype(retype(x)) == x`) and on the tokenizer.
* Latency/size budget test that fails the build if the exe grows past 1 MiB or a decision takes > 5 ms.
* A Hyper-V VM with a virtual keyboard (events from the hypervisor are not flagged as injected) for fully automatic live tests.
* Regression fixtures grown from real mistakes: every wrongly switched or missed word becomes a line in `tests/data`.

## Not planned
Cloud models or telemetry (the point is that it is offline and private) · logging of typed text · macOS/Linux.

## How to read this file
Order inside a milestone is priority order. Anything marked with a measured number is checked by a test or script named
in the same row; if a number moves the wrong way, the build or the review should say so.
