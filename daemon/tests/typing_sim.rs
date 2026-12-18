//! End-to-end *typing simulation* with the real models, the real `config.toml` and the real
//! `exceptions.txt` - everything except the Windows hook itself.
//!
//! A tiny fake "editor" plays the part of the application: it receives the physical key presses a
//! user would make, renders them through whichever layout is active, and obeys the replacement
//! plans (`Backspace`s + text + layout change) that `Core` returns - exactly the contract the
//! Windows layer implements with `SendInput`. So these tests answer the questions that matter:
//!
//!   * does correctly typed text come out untouched?          (false switches = corrupted text)
//!   * is a sentence typed on the wrong layout repaired?      (the point of the program)
//!   * are URLs, passwords and commands left alone?
//!   * does the manual hotkey undo an automatic switch?
//!
//! Fixtures live in `tests/data/*.txt` (plain text, easy to extend).

use std::path::PathBuf;

use lmswitch::config::Config;
use lmswitch::core::{Core, Ctx, KeyEvent, Outcome, Plan};
use lmswitch::exceptions::Exceptions;
use lmswitch::keymap::{map, strokes_for, Layout};
use lmswitch::loader;
use lmswitch::wordbuf::{Ender, Mods, VK_PAUSE, VK_SPACE};

const WINDOW: usize = 1;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// The same pieces the daemon assembles at start-up, or `None` if no models are built yet.
fn real_core() -> Option<Core> {
    if !lmswitch::embedded::available() && !root().join("models/en.bin").exists() {
        eprintln!("SKIPPED: no trained models (run scripts/train_all.ps1)");
        return None;
    }
    let (mut cfg, warnings) = Config::load(&root().join("config.toml")).expect("config.toml parses");
    assert!(warnings.is_empty(), "config.toml warnings: {warnings:?}");
    // Models: embedded ones if present, otherwise the repo's models/ folder.
    cfg.models_dir = None;
    let (engine, _) = loader::load_engine(None).or_else(|_| loader::load_engine(Some(&root().join("models")))).expect("models load");
    let exceptions = Exceptions::load(&cfg.exceptions_file);
    Some(Core::new(cfg, Box::new(engine), exceptions))
}

/// A fake application window plus a user with a keyboard.
struct Sim {
    core: Core,
    screen: Vec<char>,
    layout: Layout,
    /// Number of automatic replacements that happened.
    switches: usize,
}

impl Sim {
    fn new(core: Core, layout: Layout) -> Sim {
        Sim { core, screen: Vec::new(), layout, switches: 0 }
    }

    fn text(&self) -> String {
        self.screen.iter().collect()
    }

    /// The user presses the keys that produce `token` *in language `lang`*; whatever layout is
    /// active decides what appears. (Blind typing: the fingers do not care about the layout.)
    fn press_token(&mut self, token: &str, lang: Layout) {
        let strokes = strokes_for(token, lang).unwrap_or_else(|| panic!("no key sequence for {token:?} on {}", lang.name()));
        for s in strokes {
            let ev = KeyEvent {
                vk: 0x41,
                scan: u32::from(s.scan),
                extended: false,
                mods: Mods { shift: s.shift, ..Mods::default() },
            };
            let step = self.core.on_key(ev, Ctx { window: WINDOW, layout: self.layout });
            assert_eq!(step.outcome, Outcome::Pass, "printable keys always pass through");
            self.screen.extend(map(&[s], self.layout).chars());
        }
    }

    fn press_space(&mut self) {
        let ev = KeyEvent { vk: VK_SPACE, scan: 0x39, extended: false, mods: Mods::default() };
        let step = self.core.on_key(ev, Ctx { window: WINDOW, layout: self.layout });
        match step.outcome {
            Outcome::Pass => self.screen.push(' '),
            Outcome::Swallow | Outcome::Action(_) => {}
            Outcome::Replace(plan) => {
                self.apply(&plan);
                self.switches += 1;
            }
        }
    }

    fn press_pause(&mut self) -> Option<Plan> {
        let ev = KeyEvent { vk: VK_PAUSE, scan: 0x45, extended: false, mods: Mods::default() };
        match self.core.on_key(ev, Ctx { window: WINDOW, layout: self.layout }).outcome {
            Outcome::Replace(plan) => {
                self.apply(&plan);
                Some(plan)
            }
            _ => None,
        }
    }

    /// What the Windows layer does for a plan: Backspaces, switch layout, type the text.
    fn apply(&mut self, plan: &Plan) {
        for _ in 0..plan.backspaces {
            self.screen.pop();
        }
        self.screen.extend(plan.text.chars());
        if plan.trailing == Some(Ender::Space) {
            self.screen.push(' ');
        }
        self.layout = plan.target;
        self.core.after_replace(plan.target);
    }
}

/// Language a token is written in: Cyrillic letters -> Russian, anything else -> English.
fn lang_of(token: &str) -> Layout {
    if token.chars().any(|c| ('\u{400}'..='\u{4FF}').contains(&c)) {
        Layout::Ru
    } else {
        Layout::En
    }
}

fn lines(name: &str) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// Type a whole line the way a careful user would: every word on the layout of its own language.
fn type_line_correctly(core: Core, line: &str) -> (String, usize) {
    let mut sim = Sim::new(core, lang_of(line.split(' ').next().unwrap()));
    for token in line.split(' ') {
        let lang = lang_of(token);
        sim.layout = lang; // the user flips the layout himself between words
        sim.press_token(token, lang);
        sim.press_space();
    }
    (sim.text(), sim.switches)
}

/// Type a line of `lang` text while the *wrong* layout is active and keep typing blindly.
fn type_line_on_wrong_layout(core: Core, line: &str, lang: Layout) -> (String, usize) {
    let mut sim = Sim::new(core, lang.other());
    for token in line.split(' ') {
        sim.press_token(token, lang);
        sim.press_space();
    }
    (sim.text(), sim.switches)
}

fn expected(line: &str) -> String {
    format!("{line} ")
}

/// A fresh Core per line so one sentence cannot influence the next.
fn core_per_line() -> impl Fn() -> Core {
    || real_core().expect("models available")
}

fn percent(part: usize, whole: usize) -> f64 {
    100.0 * part as f64 / whole.max(1) as f64
}

// -----------------------------------------------------------------------------------------
// 1. Correct typing must come out byte-for-byte unchanged
// -----------------------------------------------------------------------------------------

fn check_untouched(file: &str, max_bad_words_percent: f64) {
    if real_core().is_none() {
        return;
    }
    let make = core_per_line();
    let (mut words, mut bad_lines, mut bad_words) = (0usize, Vec::new(), 0usize);
    for line in lines(file) {
        let (out, switches) = type_line_correctly(make(), &line);
        words += line.split(' ').count();
        if out != expected(&line) {
            bad_words += switches.max(1);
            bad_lines.push(format!("  typed   {line:?}\n  result  {out:?}  ({switches} auto-switch(es))"));
        }
    }
    let rate = percent(bad_words, words);
    eprintln!("{file}: {} lines, {words} words, {} line(s) changed ({rate:.2}% of words)", lines(file).len(), bad_lines.len());
    for b in &bad_lines {
        eprintln!("{b}");
    }
    assert!(
        rate <= max_bad_words_percent,
        "{file}: {rate:.2}% of correctly typed words were changed (limit {max_bad_words_percent}%):\n{}",
        bad_lines.join("\n")
    );
}

#[test]
fn correct_english_is_left_alone() {
    check_untouched("sentences_en.txt", 0.5);
}

#[test]
fn correct_russian_is_left_alone() {
    check_untouched("sentences_ru.txt", 0.5);
}

#[test]
fn russian_text_with_english_it_terms_is_left_alone() {
    check_untouched("sentences_mixed.txt", 0.5);
}

// -----------------------------------------------------------------------------------------
// 2. Code-like tokens are never rewritten
// -----------------------------------------------------------------------------------------

#[test]
fn urls_passwords_commands_and_ids_are_never_changed() {
    if real_core().is_none() {
        return;
    }
    for line in lines("code_tokens.txt") {
        let mut sim = Sim::new(real_core().unwrap(), Layout::En);
        for token in line.split(' ') {
            sim.press_token(token, Layout::En);
            sim.press_space();
        }
        assert_eq!(sim.text(), expected(&line), "code-like input was modified");
        assert_eq!(sim.switches, 0, "{line:?}");
    }
}

// -----------------------------------------------------------------------------------------
// 3. Wrong layout gets repaired
// -----------------------------------------------------------------------------------------

/// Result of typing every pure-`lang` line of a fixture on the wrong layout.
struct Repair {
    /// % of lines that came out exactly as intended.
    perfect: f64,
    /// Average number of words per line that stayed garbled.
    garbled_per_line: f64,
    /// Longest run of garbled words in any single line.
    worst_line: usize,
    /// Garbled words with 4+ letters, and how many 4+ letter words there were.
    long_garbled: (usize, usize),
    report: Vec<String>,
}

fn wrong_layout_stats(file: &str, lang: Layout) -> Repair {
    let make = core_per_line();
    // Pure lines only: a Latin word inside a Russian sentence is a different experiment (see the mixed file).
    let all: Vec<String> = lines(file).into_iter().filter(|l| l.split(' ').all(|t| lang_of(t) == lang)).collect();
    let (mut perfect, mut garbled, mut worst, mut long_bad, mut long_all, mut report) = (0usize, 0usize, 0usize, 0usize, 0usize, Vec::new());
    for line in &all {
        let (out, _) = type_line_on_wrong_layout(make(), line, lang);
        let want = expected(line);
        let (o, w): (Vec<_>, Vec<_>) = (out.split(' ').collect(), want.split(' ').collect());
        let mut bad_here = 0;
        for (a, b) in w.iter().zip(o.iter()) {
            let letters = a.chars().filter(|c| c.is_alphabetic()).count();
            long_all += usize::from(letters >= 4);
            if a != b {
                bad_here += 1;
                long_bad += usize::from(letters >= 4);
            }
        }
        garbled += bad_here;
        worst = worst.max(bad_here);
        if out == want {
            perfect += 1;
        } else {
            report.push(format!("  intended {line:?}\n  on screen {out:?}"));
        }
    }
    Repair {
        perfect: percent(perfect, all.len()),
        garbled_per_line: garbled as f64 / all.len() as f64,
        worst_line: worst,
        long_garbled: (long_bad, long_all),
        report,
    }
}

fn check_repair(file: &str, lang: Layout, label: &str) {
    if real_core().is_none() {
        return;
    }
    let r = wrong_layout_stats(file, lang);
    eprintln!(
        "{label}: {:.0}% of sentences fully repaired; {:.2} garbled word(s) per sentence (worst {}); \
         4+ letter words left garbled: {}/{}",
        r.perfect, r.garbled_per_line, r.worst_line, r.long_garbled.0, r.long_garbled.1
    );
    for line in &r.report {
        eprintln!("{line}");
    }
    // The designed behaviour: short words (<= 3 letters, "the", "we", "I'm") are deliberately not auto-switched,
    // so a sentence that STARTS with one keeps it garbled until a longer word flips the layout.
    assert!(r.perfect >= 40.0, "{label}: only {:.0}% of sentences repaired", r.perfect);
    assert!(r.garbled_per_line <= 1.0, "{label}: {:.2} garbled words per sentence", r.garbled_per_line);
    assert!(r.worst_line <= 3, "{label}: a sentence kept {} garbled words", r.worst_line);
    let (bad, all) = r.long_garbled;
    assert!(percent(bad, all) <= 3.0, "{label}: {bad}/{all} words of 4+ letters stayed garbled");
}

#[test]
fn english_typed_on_the_russian_layout_is_repaired() {
    check_repair("sentences_en.txt", Layout::En, "EN typed on the RU layout");
}

#[test]
fn russian_typed_on_the_english_layout_is_repaired() {
    check_repair("sentences_ru.txt", Layout::Ru, "RU typed on the EN layout");
}

#[test]
fn the_classic_examples_from_the_spec() {
    let Some(core) = real_core() else { return };
    let mut sim = Sim::new(core, Layout::En);
    sim.press_token("привет", Layout::Ru);
    sim.press_space();
    assert_eq!(sim.text(), "привет ");
    assert_eq!(sim.layout, Layout::Ru, "the layout must flip with the text");

    let mut sim = Sim::new(real_core().unwrap(), Layout::Ru);
    sim.press_token("hello", Layout::En);
    sim.press_space();
    assert_eq!(sim.text(), "hello ");
    assert_eq!(sim.layout, Layout::En);

    // IT terms on their own layout: untouched
    for word in ["docker", "nginx", "yaml", "sudo"] {
        let mut sim = Sim::new(real_core().unwrap(), Layout::En);
        sim.press_token(word, Layout::En);
        sim.press_space();
        assert_eq!(sim.text(), format!("{word} "), "{word}");
        assert_eq!(sim.switches, 0);
    }
    // ... and typed on the Russian layout they are repaired
    for word in ["docker", "nginx", "yaml", "sudo"] {
        let mut sim = Sim::new(real_core().unwrap(), Layout::Ru);
        sim.press_token(word, Layout::En);
        sim.press_space();
        assert_eq!(sim.text(), format!("{word} "), "{word} typed on the RU layout");
    }
}

// -----------------------------------------------------------------------------------------
// 4. Exceptions and the manual hotkey
// -----------------------------------------------------------------------------------------

#[test]
fn words_in_exceptions_txt_are_never_switched() {
    let Some(core) = real_core() else { return };
    assert!(core.exceptions.contains("github"), "the shipped exceptions.txt is expected to list github");
    let mut sim = Sim::new(core, Layout::En);
    sim.press_token("github", Layout::En);
    sim.press_space();
    assert_eq!(sim.text(), "github ");
    assert_eq!(sim.switches, 0);
}

#[test]
fn manual_hotkey_undoes_an_automatic_switch_and_redoes_it() {
    let Some(core) = real_core() else { return };
    let mut sim = Sim::new(core, Layout::En);
    sim.press_token("привет", Layout::Ru);
    sim.press_space();
    assert_eq!(sim.text(), "привет ");

    let plan = sim.press_pause().expect("Pause converts the word just finished");
    assert_eq!(sim.text(), "ghbdtn ", "undo restores what was typed");
    assert_eq!(sim.layout, Layout::En);
    assert_eq!(plan.target, Layout::En);

    sim.press_pause().expect("Pause again toggles back");
    assert_eq!(sim.text(), "привет ");
    assert_eq!(sim.layout, Layout::Ru);
}

#[test]
fn manual_hotkey_forces_a_short_word_the_model_declines() {
    let Some(core) = real_core() else { return };
    let mut sim = Sim::new(core, Layout::En);
    sim.press_token("как", Layout::Ru); // "rfr": 3 letters, deliberately not auto-switched
    sim.press_space();
    if sim.text() != "как " {
        // the model may or may not switch this one; the hotkey must repair it either way
        assert_eq!(sim.text(), "rfr ");
        sim.press_pause().expect("hotkey works on the finished word");
    }
    assert_eq!(sim.text(), "как ");
}

#[test]
fn paused_core_never_switches() {
    let Some(mut core) = real_core() else { return };
    core.paused = true;
    let mut sim = Sim::new(core, Layout::En);
    sim.press_token("привет", Layout::Ru);
    sim.press_space();
    assert_eq!(sim.text(), "ghbdtn ", "paused = hands off");
    assert_eq!(sim.switches, 0);
}

// -----------------------------------------------------------------------------------------
// 5. Robustness: random key streams must never break the contract with the Windows layer
// -----------------------------------------------------------------------------------------

/// Tiny deterministic PRNG so the test is reproducible without extra crates.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Thousands of random sequences of letters, digits, Space, Backspace, Enter, arrows, Home/End,
/// layout flips, window changes, mouse clicks and the Pause hotkey. Whatever happens, a
/// replacement may never ask the application to delete more characters than the user has typed
/// since the last event that forgets the word (the Windows layer would eat unrelated text).
#[test]
fn random_key_streams_never_delete_more_than_was_typed() {
    use lmswitch::wordbuf::{VK_BACK, VK_END, VK_HOME, VK_LEFT, VK_RETURN};
    let Some(core) = real_core() else { return };
    let mut sim = Sim::new(core, Layout::En);
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut window = WINDOW;
    // characters on screen that the current word / last word could still ask to erase
    let mut erasable: usize = 0;
    let (mut replacements, mut manual) = (0usize, 0usize);

    for _ in 0..60_000 {
        let layout = sim.layout;
        match rng.below(100) {
            // letters, digits and punctuation keys: scan codes 0x02..=0x35 cover the main block
            0..=61 => {
                let scan = 0x02 + rng.below(0x34) as u8;
                let shift = rng.below(8) == 0;
                let ev = KeyEvent { vk: 0x41, scan: u32::from(scan), extended: false, mods: Mods { shift, ..Mods::default() } };
                let step = sim.core.on_key(ev, Ctx { window, layout });
                assert_eq!(step.outcome, Outcome::Pass);
                erasable += 1;
            }
            62..=77 => {
                let ev = KeyEvent { vk: VK_SPACE, scan: 0x39, extended: false, mods: Mods::default() };
                match sim.core.on_key(ev, Ctx { window, layout }).outcome {
                    Outcome::Pass => erasable += 1,
                    Outcome::Swallow | Outcome::Action(_) => {}
                    Outcome::Replace(plan) => {
                        assert!(plan.backspaces <= erasable, "asked to delete {} but only {erasable} typed", plan.backspaces);
                        erasable = erasable.saturating_sub(plan.backspaces) + plan.text.chars().count() + 1;
                        sim.layout = plan.target;
                        sim.core.after_replace(plan.target);
                        replacements += 1;
                    }
                }
            }
            78..=83 => {
                let ev = KeyEvent { vk: VK_BACK, scan: 0x0E, extended: false, mods: Mods::default() };
                let step = sim.core.on_key(ev, Ctx { window, layout });
                assert_eq!(step.outcome, Outcome::Pass);
                erasable = erasable.saturating_sub(1);
            }
            84..=87 => {
                let vk = [VK_LEFT, VK_HOME, VK_END, VK_RETURN][rng.below(4) as usize];
                let ev = KeyEvent { vk, scan: 0x4B, extended: true, mods: Mods::default() };
                let step = sim.core.on_key(ev, Ctx { window, layout });
                assert_eq!(step.outcome, Outcome::Pass);
                erasable = 0; // caret moved / line ended: nothing before it may be touched any more
            }
            88..=91 => sim.layout = layout.other(), // user flips the layout himself
            92..=94 => {
                window += 1; // focus moves to another window
                erasable = 0;
            }
            95..=96 => {
                sim.core.reset(); // mouse click
                erasable = 0;
            }
            _ => {
                let ev = KeyEvent { vk: VK_PAUSE, scan: 0x45, extended: false, mods: Mods::default() };
                if let Outcome::Replace(plan) = sim.core.on_key(ev, Ctx { window, layout }).outcome {
                    assert!(plan.backspaces <= erasable, "hotkey asked to delete {} but only {erasable} typed", plan.backspaces);
                    erasable = erasable.saturating_sub(plan.backspaces) + plan.text.chars().count() + usize::from(plan.trailing.is_some());
                    sim.layout = plan.target;
                    sim.core.after_replace(plan.target);
                    manual += 1;
                }
            }
        }
    }
    eprintln!("random streams: {replacements} automatic and {manual} manual replacements, no invariant violated");
    assert!(replacements + manual > 0, "the random test never exercised a replacement - it is not testing anything");
}
