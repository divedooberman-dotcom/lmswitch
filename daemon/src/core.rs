//! The platform-independent brain of the daemon.
//!
//! The Windows layer feeds it key-downs plus a little context (which window, which layout) and
//! gets back what to do: let the key through, swallow it, or replace the word just typed.
//! Nothing here touches the OS, so every typing scenario is unit-tested below.

use std::time::Duration;

use crate::config::Config;
use crate::decision::{decide, Decision, Scorer};
use crate::exceptions::Exceptions;
use crate::hotkey::Action;
use crate::keymap::{map, Layout, Stroke};
use crate::wordbuf::{classify, Applied, Ender, KeyAction, Mods, WordBuffer};

/// One physical key-down, as reported by the keyboard hook.
#[derive(Clone, Copy, Debug)]
pub struct KeyEvent {
    pub vk: u32,
    pub scan: u32,
    pub extended: bool,
    pub mods: Mods,
}

/// Where the key is going. `None` is passed instead when auto-switching must not happen
/// (excluded program, a layout that is neither EN nor RU).
#[derive(Clone, Copy, Debug)]
pub struct Ctx {
    /// Identity of the focused window (its handle value).
    pub window: usize,
    /// The layout currently active in that window.
    pub layout: Layout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanKind {
    Auto,
    Manual,
}

/// "Erase the word, switch layout, type this instead."
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// How many characters to delete first (the typed word, and a Space that already reached the app).
    pub backspaces: usize,
    /// The converted text, typed as Unicode so it does not depend on the layout in force.
    pub text: String,
    /// Space/Enter to send after the text (for Auto this is the key we swallowed).
    pub trailing: Option<Ender>,
    /// Layout to activate.
    pub target: Layout,
    pub kind: PlanKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Deliver the key unchanged.
    Pass,
    /// Eat the key (a hotkey with nothing to do).
    Swallow,
    /// Eat the key, then perform the replacement.
    Replace(Plan),
    /// Eat the key, then run one of the selection / clipboard actions in the Windows layer
    /// (`Selection`, `Translit`, `Case`, `PastePlain`). The word buffer has been reset
    /// because those actions type keystrokes the hook cannot see.
    Action(Action),
}

pub struct Step {
    pub outcome: Outcome,
    /// Present whenever a language-model decision was made (for the debug console).
    pub decision: Option<Decision>,
}

impl Step {
    fn pass() -> Step {
        Step { outcome: Outcome::Pass, decision: None }
    }
    fn swallow() -> Step {
        Step { outcome: Outcome::Swallow, decision: None }
    }
}

/// The most recent word that is still right before the caret, for the manual hotkey.
#[derive(Clone, Debug)]
struct Last {
    strokes: Vec<Stroke>,
    /// Layout the word is *currently shown* in.
    shown: Layout,
    /// A Space that followed the word and already reached the application.
    trailing_space: bool,
    /// If this word was auto-converted: the layout it was originally typed in.
    auto_from: Option<Layout>,
}

pub struct Core {
    pub cfg: Config,
    pub exceptions: Exceptions,
    scorer: Box<dyn Scorer>,
    buffer: WordBuffer,
    last: Option<Last>,
    window: usize,
    pub paused: bool,
}

impl Core {
    pub fn new(cfg: Config, scorer: Box<dyn Scorer>, exceptions: Exceptions) -> Core {
        let paused = !cfg.enabled;
        Core { cfg, exceptions, scorer, buffer: WordBuffer::new(), last: None, window: 0, paused }
    }

    /// Swap in a freshly loaded config + exceptions list (tray → Reload). Keeps the pause state.
    pub fn set_config(&mut self, cfg: Config, exceptions: Exceptions) {
        self.cfg = cfg;
        self.exceptions = exceptions;
        self.reset();
    }

    pub fn set_scorer(&mut self, scorer: Box<dyn Scorer>) {
        self.scorer = scorer;
    }

    /// Forget everything about the word in progress (mouse click, focus change …).
    pub fn reset(&mut self) {
        self.buffer.reset();
        self.last = None;
    }

    /// Housekeeping, call every few seconds: picks up edits to exceptions.txt.
    pub fn tick(&mut self) {
        self.exceptions.maybe_reload(Duration::from_secs(2));
    }

    /// A key-down in a place where we must not act (excluded program, unsupported layout).
    /// Only the pause hotkey still works there.
    pub fn on_untracked_key(&mut self, ev: KeyEvent) -> Step {
        self.reset();
        if self.pause_hotkey_hit(ev) {
            return Step::swallow();
        }
        Step::pass()
    }

    fn pause_hotkey_hit(&mut self, ev: KeyEvent) -> bool {
        match self.cfg.pause_hotkey {
            Some(hk) if hk.matches(ev.vk, ev.mods) => {
                self.paused = !self.paused;
                self.reset();
                true
            }
            _ => false,
        }
    }

    pub fn on_key(&mut self, ev: KeyEvent, ctx: Ctx) -> Step {
        if self.pause_hotkey_hit(ev) {
            return Step::swallow();
        }
        if self.paused {
            self.reset();
            return Step::pass();
        }
        if ctx.window != self.window {
            self.reset();
            self.window = ctx.window;
        }
        // The selection / clipboard hotkeys. Checked before the word logic: exact modifier
        // match means Shift+Pause is this and never the plain-Pause word converter.
        if let Some(action) = self.cfg.bindings().find(ev.vk, ev.mods) {
            if matches!(action, Action::Selection | Action::Translit | Action::Case | Action::PastePlain) {
                self.reset();
                self.window = ctx.window;
                return Step { outcome: Outcome::Action(action), decision: None };
            }
        }
        self.buffer.sync_context(ctx.window, ctx.layout);

        if self.cfg.manual_hotkey.is_some_and(|hk| hk.matches(ev.vk, ev.mods)) {
            return self.manual(ctx);
        }

        let action = classify(ev.vk, ev.scan, ev.extended, ev.mods);
        match action {
            KeyAction::Ignore => {}
            // Anything that edits the line or moves the caret detaches us from the last word.
            KeyAction::Text(_) | KeyAction::Backspace | KeyAction::Reset | KeyAction::Enter => self.last = None,
            KeyAction::Space if self.buffer.is_empty() => self.last = None,
            KeyAction::Space => {}
        }
        match self.buffer.apply(action) {
            Applied::Nothing => Step::pass(),
            Applied::Word { strokes, ender } => self.finish_word(strokes, ender, ctx),
        }
    }

    fn finish_word(&mut self, strokes: Vec<Stroke>, ender: Ender, ctx: Ctx) -> Step {
        if ender == Ender::Enter && !self.cfg.trigger_on_enter {
            self.last = None;
            return Step::pass();
        }
        let d = decide(self.scorer.as_ref(), &self.cfg, &self.exceptions, &strokes, ctx.layout);
        // `auto_correct = false` only skips the replacement; the verdict above is unchanged.
        if d.is_switch() && self.cfg.auto_correct {
            let target = ctx.layout.other();
            let plan = Plan {
                backspaces: strokes.len(),
                text: map(&strokes, target),
                trailing: Some(ender),
                target,
                kind: PlanKind::Auto,
            };
            // After a Space the word stays addressable for the hotkey (undo); after Enter it is gone.
            self.last = (ender == Ender::Space).then_some(Last {
                strokes,
                shown: target,
                trailing_space: true,
                auto_from: Some(ctx.layout),
            });
            return Step { outcome: Outcome::Replace(plan), decision: Some(d) };
        }
        self.last = (ender == Ender::Space).then_some(Last {
            strokes,
            shown: ctx.layout,
            trailing_space: true,
            auto_from: None,
        });
        Step { outcome: Outcome::Pass, decision: Some(d) }
    }

    /// The manual hotkey: convert the word being typed, or toggle the one just finished.
    fn manual(&mut self, ctx: Ctx) -> Step {
        // 1. A word is in progress: flip it, and keep the buffer so typing can continue in the new layout.
        if !self.buffer.is_empty() {
            let strokes: Vec<Stroke> = self.buffer.strokes().to_vec();
            let target = ctx.layout.other();
            let plan = Plan {
                backspaces: strokes.len(),
                text: map(&strokes, target),
                trailing: None,
                target,
                kind: PlanKind::Manual,
            };
            self.buffer.rebind_layout(target);
            self.last = None;
            return Step { outcome: Outcome::Replace(plan), decision: None };
        }
        // 2. The previous word (followed by a Space that already landed): toggle it.
        if let Some(last) = self.last.as_mut() {
            let target = last.shown.other();
            if last.auto_from == Some(target) {
                // Undoing an auto-switch = "that was wrong, leave this word alone from now on".
                if self.cfg.learn_exceptions_on_undo {
                    let original = map(&last.strokes, target);
                    let _ = self.exceptions.append(&original);
                }
                last.auto_from = None;
            }
            let plan = Plan {
                backspaces: last.strokes.len() + usize::from(last.trailing_space),
                text: map(&last.strokes, target),
                trailing: last.trailing_space.then_some(Ender::Space),
                target,
                kind: PlanKind::Manual,
            };
            last.shown = target;
            return Step { outcome: Outcome::Replace(plan), decision: None };
        }
        Step::swallow()
    }

    /// The Windows layer reports that the replacement has been carried out and `layout` is now active.
    pub fn after_replace(&mut self, layout: Layout) {
        self.buffer.rebind_layout(layout);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision::testing::Dict;
    use crate::keymap::strokes_for;
    use crate::wordbuf::{VK_BACK, VK_LEFT, VK_PAUSE, VK_RETURN, VK_SPACE};

    const WIN: usize = 100;

    fn core_with(words: &[&'static str], tweak: impl FnOnce(&mut Config)) -> Core {
        let mut cfg = Config::default();
        tweak(&mut cfg);
        Core::new(cfg, Box::new(Dict::new(words)), Exceptions::default())
    }

    fn core() -> Core {
        core_with(&["привет", "hello", "это", "что"], |_| {})
    }

    fn key(vk: u32, scan: u32) -> KeyEvent {
        KeyEvent { vk, scan, extended: false, mods: Mods::default() }
    }

    /// Type `text` (as it appears on screen under `layout`); returns the outcome of the last key.
    fn typ(c: &mut Core, text: &str, layout: Layout, window: usize) -> Step {
        let ctx = Ctx { window, layout };
        let mut last = Step::pass();
        for s in strokes_for(text, layout).unwrap() {
            last = c.on_key(
                KeyEvent { vk: 0x41, scan: u32::from(s.scan), extended: false, mods: Mods { shift: s.shift, ..Mods::default() } },
                ctx,
            );
            assert_eq!(last.outcome, Outcome::Pass, "letters always pass through");
        }
        last
    }

    fn space(c: &mut Core, layout: Layout) -> Step {
        c.on_key(key(VK_SPACE, 0x39), Ctx { window: WIN, layout })
    }

    fn plan(step: Step) -> Plan {
        match step.outcome {
            Outcome::Replace(p) => p,
            other => panic!("expected Replace, got {other:?}"),
        }
    }

    #[test]
    fn wrong_layout_word_is_replaced_on_space() {
        let mut c = core();
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        let p = plan(space(&mut c, Layout::En));
        assert_eq!(p, Plan { backspaces: 6, text: "привет".into(), trailing: Some(Ender::Space), target: Layout::Ru, kind: PlanKind::Auto });
    }

    #[test]
    fn correct_text_and_short_words_pass() {
        let mut c = core();
        typ(&mut c, "hello", Layout::En, WIN);
        assert_eq!(space(&mut c, Layout::En).outcome, Outcome::Pass);
        typ(&mut c, "xn", Layout::En, WIN); // would be "чт"
        let s = space(&mut c, Layout::En);
        assert_eq!(s.outcome, Outcome::Pass);
    }

    #[test]
    fn reverse_direction_and_trailing_punctuation() {
        let mut c = core();
        typ(&mut c, "руддщ", Layout::Ru, WIN);
        assert_eq!(plan(space(&mut c, Layout::Ru)).text, "hello");
        // "привет," typed on EN ends with the RU comma key (Shift+/ = '?')
        typ(&mut c, "ghbdtn?", Layout::En, WIN);
        let p = plan(space(&mut c, Layout::En));
        assert_eq!((p.backspaces, p.text.as_str()), (7, "привет,"));
    }

    #[test]
    fn backspace_edits_the_word() {
        let mut c = core();
        typ(&mut c, "ghbx", Layout::En, WIN);
        c.on_key(key(VK_BACK, 0x0E), Ctx { window: WIN, layout: Layout::En });
        typ(&mut c, "dtn", Layout::En, WIN);
        assert_eq!(plan(space(&mut c, Layout::En)).text, "привет");
    }

    #[test]
    fn navigation_and_window_changes_reset_the_buffer() {
        let mut c = core();
        typ(&mut c, "ghbd", Layout::En, WIN);
        c.on_key(key(VK_LEFT, 0x4B), Ctx { window: WIN, layout: Layout::En });
        typ(&mut c, "tn", Layout::En, WIN);
        assert_eq!(space(&mut c, Layout::En).outcome, Outcome::Pass, "only 'tn' (2 keys) remained");

        typ(&mut c, "ghbdtn", Layout::En, WIN);
        let other_window = Ctx { window: 200, layout: Layout::En };
        let s = c.on_key(key(VK_SPACE, 0x39), other_window); // focus moved before Space
        assert_eq!(s.outcome, Outcome::Pass);
    }

    #[test]
    fn mid_word_layout_change_resets() {
        let mut c = core();
        typ(&mut c, "ghb", Layout::En, WIN);
        // the user flips to RU halfway and carries on with the keys d,t,n ("вен" on screen):
        // the half-typed "ghb" must be forgotten, leaving only "вен", which is no switch candidate
        typ(&mut c, "вен", Layout::Ru, WIN);
        assert_eq!(space(&mut c, Layout::Ru).outcome, Outcome::Pass);
    }

    #[test]
    fn modifier_shortcuts_reset() {
        let mut c = core();
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        let ctrl_v = KeyEvent { vk: 0x56, scan: 0x2F, extended: false, mods: Mods { ctrl: true, ..Mods::default() } };
        c.on_key(ctrl_v, Ctx { window: WIN, layout: Layout::En });
        assert_eq!(space(&mut c, Layout::En).outcome, Outcome::Pass);
    }

    #[test]
    fn enter_converts_only_when_enabled() {
        let mut c = core();
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        let enter = key(VK_RETURN, 0x1C);
        assert_eq!(c.on_key(enter, Ctx { window: WIN, layout: Layout::En }).outcome, Outcome::Pass);

        let mut c = core_with(&["привет"], |cfg| cfg.trigger_on_enter = true);
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        let p = plan(c.on_key(enter, Ctx { window: WIN, layout: Layout::En }));
        assert_eq!(p.trailing, Some(Ender::Enter));
    }

    #[test]
    fn manual_hotkey_converts_the_word_in_progress_and_toggles() {
        let mut c = core();
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        let pause = key(VK_PAUSE, 0x45);
        let p = plan(c.on_key(pause, Ctx { window: WIN, layout: Layout::En }));
        assert_eq!(p, Plan { backspaces: 6, text: "привет".into(), trailing: None, target: Layout::Ru, kind: PlanKind::Manual });
        c.after_replace(Layout::Ru);
        // the layout is now RU; pressing again converts it back
        let p2 = plan(c.on_key(pause, Ctx { window: WIN, layout: Layout::Ru }));
        assert_eq!((p2.text.as_str(), p2.target, p2.backspaces), ("ghbdtn", Layout::En, 6));
    }

    #[test]
    fn manual_hotkey_forces_a_word_the_model_declined() {
        let mut c = core_with(&[], |_| {}); // the "model" knows nothing -> never auto-switches
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        assert_eq!(space(&mut c, Layout::En).outcome, Outcome::Pass);
        let p = plan(c.on_key(key(VK_PAUSE, 0x45), Ctx { window: WIN, layout: Layout::En }));
        // the Space already reached the app, so it is erased and re-typed after the word
        assert_eq!(p, Plan { backspaces: 7, text: "привет".into(), trailing: Some(Ender::Space), target: Layout::Ru, kind: PlanKind::Manual });
    }

    #[test]
    fn undoing_an_auto_switch_restores_and_can_learn_the_word() {
        let mut c = core_with(&["привет"], |cfg| cfg.learn_exceptions_on_undo = true);
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        assert!(matches!(space(&mut c, Layout::En).outcome, Outcome::Replace(_)));
        c.after_replace(Layout::Ru);

        let undo = plan(c.on_key(key(VK_PAUSE, 0x45), Ctx { window: WIN, layout: Layout::Ru }));
        assert_eq!(undo, Plan { backspaces: 7, text: "ghbdtn".into(), trailing: Some(Ender::Space), target: Layout::En, kind: PlanKind::Manual });
        assert!(c.exceptions.contains("ghbdtn"), "the original word is now an exception");
        // and it really is never auto-switched again
        c.after_replace(Layout::En);
        c.reset();
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        assert_eq!(space(&mut c, Layout::En).outcome, Outcome::Pass);
    }

    #[test]
    fn undo_does_not_learn_unless_enabled() {
        let mut c = core_with(&["привет"], |_| {});
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        space(&mut c, Layout::En);
        c.on_key(key(VK_PAUSE, 0x45), Ctx { window: WIN, layout: Layout::Ru });
        assert!(c.exceptions.is_empty());
    }

    #[test]
    fn typing_after_a_word_detaches_the_hotkey_from_it() {
        let mut c = core_with(&["привет"], |_| {});
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        space(&mut c, Layout::En);
        typ(&mut c, "ф", Layout::Ru, WIN); // a new word begins (after the auto-switch the layout is RU)
        // the hotkey now acts on the *new* word in progress, not the old one
        let p = plan(c.on_key(key(VK_PAUSE, 0x45), Ctx { window: WIN, layout: Layout::Ru }));
        assert_eq!(p.backspaces, 1);
        // with nothing at all to act on, it is swallowed harmlessly
        let mut c = core();
        assert_eq!(c.on_key(key(VK_PAUSE, 0x45), Ctx { window: WIN, layout: Layout::En }).outcome, Outcome::Swallow);
    }

    #[test]
    fn pause_hotkey_and_disabled_config() {
        let mut c = core_with(&["привет"], |cfg| cfg.pause_hotkey = crate::hotkey::Hotkey::parse("Ctrl+Alt+P").unwrap());
        let chord = KeyEvent { vk: b'P' as u32, scan: 0x19, extended: false, mods: Mods { ctrl: true, alt: true, ..Mods::default() } };
        assert_eq!(c.on_key(chord, Ctx { window: WIN, layout: Layout::En }).outcome, Outcome::Swallow);
        assert!(c.paused);
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        assert_eq!(space(&mut c, Layout::En).outcome, Outcome::Pass, "paused: nothing happens");
        // the hotkey works even where tracking is off, and resumes
        assert_eq!(c.on_untracked_key(chord).outcome, Outcome::Swallow);
        assert!(!c.paused);

        let c = core_with(&[], |cfg| cfg.enabled = false);
        assert!(c.paused, "enabled=false starts paused");
    }

    #[test]
    fn untracked_places_reset_and_pass() {
        let mut c = core();
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        assert_eq!(c.on_untracked_key(key(0x41, 0x1E)).outcome, Outcome::Pass);
        assert_eq!(space(&mut c, Layout::En).outcome, Outcome::Pass, "buffer was dropped");
    }

    // -- LayoutFix actions --------------------------------------------------------------

    fn combo(c: &mut Core, spec: &str, layout: Layout) -> Step {
        let hk = crate::hotkey::Hotkey::parse(spec).unwrap().unwrap();
        let ev = KeyEvent {
            vk: hk.vk,
            scan: 0,
            extended: false,
            mods: Mods { ctrl: hk.ctrl, alt: hk.alt, shift: hk.shift, win: hk.win, caps: false },
        };
        c.on_key(ev, Ctx { window: WIN, layout })
    }

    #[test]
    fn the_four_action_hotkeys_route_to_the_windows_layer() {
        let mut c = core();
        for (spec, action) in [
            ("Shift+Pause", Action::Selection),
            ("Alt+ScrollLock", Action::Translit),
            ("Alt+Pause", Action::Case),
            ("Ctrl+Alt+V", Action::PastePlain),
        ] {
            assert_eq!(combo(&mut c, spec, Layout::En).outcome, Outcome::Action(action), "{spec}");
        }
    }

    #[test]
    fn shift_pause_is_not_the_word_converter() {
        let mut c = core();
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        // Plain Pause converts the word in progress ...
        assert!(matches!(combo(&mut c, "Pause", Layout::En).outcome, Outcome::Replace(_)));
        // ... Shift+Pause is the selection action and must not touch the word logic.
        let mut c = core();
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        assert_eq!(combo(&mut c, "Shift+Pause", Layout::En).outcome, Outcome::Action(Action::Selection));
    }

    #[test]
    fn an_action_forgets_the_word_and_the_last_word() {
        // The Windows layer types Ctrl+C / Ctrl+V itself and the hook cannot see them,
        // so the buffer must not carry a stale word across the action.
        let mut c = core();
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        combo(&mut c, "Alt+Pause", Layout::En);
        assert_eq!(space(&mut c, Layout::En).outcome, Outcome::Pass);
        // and the manual hotkey has no "last word" to toggle any more
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        space(&mut c, Layout::En);
        combo(&mut c, "Ctrl+Alt+V", Layout::En);
        assert_eq!(combo(&mut c, "Pause", Layout::En).outcome, Outcome::Swallow);
    }

    #[test]
    fn action_hotkeys_are_inert_when_paused_or_excluded_or_disabled() {
        let mut c = core();
        c.paused = true;
        assert_eq!(combo(&mut c, "Shift+Pause", Layout::En).outcome, Outcome::Pass);

        // Excluded programs and unsupported layouts reach Core only through on_untracked_key.
        let mut c = core();
        let ev = KeyEvent { vk: 0x13, scan: 0, extended: false, mods: Mods { shift: true, ..Mods::default() } };
        assert_eq!(c.on_untracked_key(ev).outcome, Outcome::Pass);

        let mut c = core_with(&[], |cfg| {
            cfg.selection_hotkey = None;
            cfg.case_hotkey = crate::hotkey::Hotkey::parse("F8").unwrap();
        });
        assert_eq!(combo(&mut c, "Shift+Pause", Layout::En).outcome, Outcome::Pass);
        assert_eq!(combo(&mut c, "F8", Layout::En).outcome, Outcome::Action(Action::Case));
        assert_eq!(combo(&mut c, "Alt+Pause", Layout::En).outcome, Outcome::Pass, "old binding is gone");
    }

    #[test]
    fn auto_correct_off_only_stops_the_replacement() {
        let mut c = core_with(&["привет"], |cfg| cfg.auto_correct = false);
        typ(&mut c, "ghbdtn", Layout::En, WIN);
        let s = space(&mut c, Layout::En);
        assert_eq!(s.outcome, Outcome::Pass, "nothing is replaced automatically");
        assert!(s.decision.is_some_and(|d| d.is_switch()), "the verdict itself is unchanged");
        // The hotkey still converts the word that was just typed (backspaces include the Space).
        let p = plan(combo(&mut c, "Pause", Layout::En));
        assert_eq!((p.backspaces, p.text.as_str(), p.kind), (7, "привет", PlanKind::Manual));
    }
}
