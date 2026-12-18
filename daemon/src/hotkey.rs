//! Hotkey specs such as `Pause`, `Ctrl+Alt+Z`, `Ctrl+Shift+F9`, parsed from config.

use crate::wordbuf::Mods;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub vk: u32,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

impl Hotkey {
    /// Does this key-down (with these modifiers held) trigger the hotkey? Modifiers must match
    /// exactly, so `Ctrl+Alt+Z` does not fire on `Ctrl+Alt+Shift+Z`.
    pub fn matches(&self, vk: u32, m: Mods) -> bool {
        self.vk == vk && self.ctrl == m.ctrl && self.alt == m.alt && self.shift == m.shift && self.win == m.win
    }

    /// A hotkey made of a typing key (letter, digit, Space, Enter, Tab, Backspace, Esc) with no
    /// modifier except at most Shift would swallow ordinary typing. Never allowed.
    pub fn interferes_with_typing(&self) -> bool {
        let typing = (0x30..=0x39).contains(&self.vk)
            || (0x41..=0x5A).contains(&self.vk)
            || matches!(self.vk, 0x20 | 0x0D | 0x09 | 0x08 | 0x1B);
        typing && !self.ctrl && !self.alt && !self.win
    }

    /// Parse `"Ctrl+Alt+Z"`, `"pause"`, `"Shift+F12"` …  `""` / `"none"` mean "disabled".
    pub fn parse(spec: &str) -> Result<Option<Hotkey>, String> {
        let spec = spec.trim();
        if spec.is_empty() || spec.eq_ignore_ascii_case("none") || spec.eq_ignore_ascii_case("off") {
            return Ok(None);
        }
        let mut hk = Hotkey { vk: 0, ctrl: false, alt: false, shift: false, win: false };
        let mut key = None;
        for part in spec.split('+').map(str::trim) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => hk.ctrl = true,
                "alt" => hk.alt = true,
                "shift" => hk.shift = true,
                "win" | "windows" | "super" => hk.win = true,
                "" => return Err(format!("empty part in hotkey {spec:?}")),
                other => {
                    if key.replace(vk_from_name(other).ok_or_else(|| format!("unknown key {part:?} in {spec:?}"))?).is_some() {
                        return Err(format!("more than one key in {spec:?}"));
                    }
                }
            }
        }
        hk.vk = key.ok_or_else(|| format!("no key in {spec:?}"))?;
        Ok(Some(hk))
    }
}

/// A key chord to *send*, e.g. the layout-switch shortcut: `"Alt+Shift"`, `"Ctrl+Shift"`,
/// `"Win+Space"`. Returns the virtual-key codes in press order (released in reverse).
/// Unlike [`Hotkey::parse`] a chord may consist of modifiers only.
pub fn parse_chord(spec: &str) -> Result<Vec<u32>, String> {
    let mut out = Vec::new();
    for part in spec.split('+').map(str::trim) {
        let vk = match part.to_ascii_lowercase().as_str() {
            "alt" => 0x12,
            "ctrl" | "control" => 0x11,
            "shift" => 0x10,
            "win" | "windows" | "super" => 0x5B,
            other => vk_from_name(other).ok_or_else(|| format!("unknown key {part:?} in {spec:?}"))?,
        };
        out.push(vk);
    }
    if out.is_empty() || spec.trim().is_empty() {
        return Err("empty chord".to_string());
    }
    Ok(out)
}

pub fn vk_from_name(name: &str) -> Option<u32> {
    let b = name.as_bytes();
    if b.len() == 1 && b[0].is_ascii_alphanumeric() {
        return Some(u32::from(b[0].to_ascii_uppercase())); // 'A'..'Z' and '0'..'9' share their ASCII value
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&n) {
            return Some(0x70 + n - 1);
        }
    }
    Some(match name {
        "pause" | "break" => 0x13,
        "scrolllock" | "scroll" => 0x91,
        "insert" | "ins" => 0x2D,
        "delete" | "del" => 0x2E,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "space" => 0x20,
        "tab" => 0x09,
        "backspace" => 0x08,
        "enter" | "return" => 0x0D,
        "escape" | "esc" => 0x1B,
        "printscreen" | "prtsc" => 0x2C,
        "capslock" => 0x14,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------
// Actions and their bindings
// ---------------------------------------------------------------------------------------

/// Everything a hotkey can do. `LastWord` and `TogglePause` already existed; the other four
/// come from LayoutFix and work on the selected text / the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// Convert the word being typed, or toggle the last one (undo / redo of an auto-switch).
    LastWord,
    /// Retype the selected text on the other keyboard layout.
    Selection,
    /// Transliterate the selected text (Cyrillic <-> Latin).
    Translit,
    /// Cycle the selected text through lower -> UPPER -> Title Case.
    Case,
    /// Paste the clipboard text without formatting.
    PastePlain,
    /// Pause / resume the daemon.
    TogglePause,
}

impl Action {
    pub const ALL: [Action; 6] =
        [Action::LastWord, Action::Selection, Action::Translit, Action::Case, Action::PastePlain, Action::TogglePause];

    /// The name used in `hotkeys.txt` (LayoutFix's names, plus `toggle-pause`).
    pub fn name(self) -> &'static str {
        match self {
            Action::LastWord => "last-word",
            Action::Selection => "selection",
            Action::Translit => "translit",
            Action::Case => "case",
            Action::PastePlain => "paste-plain",
            Action::TogglePause => "toggle-pause",
        }
    }

    /// Label shown in the hotkeys dialog.
    pub fn label(self) -> &'static str {
        match self {
            Action::LastWord => "Convert or undo last word",
            Action::Selection => "Convert selection layout",
            Action::Translit => "Transliterate selection",
            Action::Case => "Cycle selection case",
            Action::PastePlain => "Paste without formatting",
            Action::TogglePause => "Pause / resume lmswitch",
        }
    }

    /// The Punto Switcher / LayoutFix defaults.
    pub fn default_spec(self) -> &'static str {
        match self {
            Action::LastWord => "Pause",
            Action::Selection => "Shift+Pause",
            Action::Translit => "Alt+ScrollLock",
            Action::Case => "Alt+Pause",
            Action::PastePlain => "Ctrl+Alt+V",
            Action::TogglePause => "none",
        }
    }

    pub fn from_name(name: &str) -> Option<Action> {
        let n = name.trim().to_ascii_lowercase().replace('_', "-");
        Action::ALL.into_iter().find(|a| a.name() == n)
    }

    fn slot(self) -> usize {
        Action::ALL.iter().position(|a| *a == self).unwrap_or(0)
    }
}

/// One optional hotkey per [`Action`]. Always checked as a whole, so two actions can never
/// share a combination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bindings {
    slots: [Option<Hotkey>; 6],
}

impl Default for Bindings {
    fn default() -> Self {
        let mut slots = [None; 6];
        for a in Action::ALL {
            slots[a.slot()] = Hotkey::parse(a.default_spec()).ok().flatten();
        }
        Bindings { slots }
    }
}

impl Bindings {
    pub fn get(&self, a: Action) -> Option<Hotkey> {
        self.slots[a.slot()]
    }

    pub fn set(&mut self, a: Action, hk: Option<Hotkey>) {
        self.slots[a.slot()] = hk;
    }

    /// Which action does this key-down trigger? Modifiers must match exactly.
    pub fn find(&self, vk: u32, m: Mods) -> Option<Action> {
        Action::ALL.into_iter().find(|a| self.get(*a).is_some_and(|hk| hk.matches(vk, m)))
    }

    /// Two actions on one combination would make the first silently win; refuse instead.
    pub fn validate(&self) -> Result<(), String> {
        for (i, a) in Action::ALL.iter().enumerate() {
            let Some(x) = self.get(*a) else { continue };
            if x.interferes_with_typing() {
                return Err(format!("\"{x}\" for \"{}\" would swallow normal typing; add Ctrl, Alt or Win, or use a key like Pause or F9", a.label()));
            }
            for b in &Action::ALL[i + 1..] {
                if self.get(*b) == Some(x) {
                    return Err(format!("\"{x}\" is assigned to both \"{}\" and \"{}\"", a.label(), b.label()));
                }
            }
        }
        Ok(())
    }

    /// Apply the lines of a `hotkeys.txt` (`action=Combo`, `#` comments, `none` disables) on
    /// top of `self`. Actions the file does not mention keep their value. The result is
    /// validated; nothing is changed when the text is wrong.
    pub fn with_file_text(&self, text: &str) -> Result<Bindings, String> {
        let mut out = *self;
        for (n, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let (name, spec) = line.split_once('=').ok_or_else(|| format!("hotkeys line {}: expected action=Combo", n + 1))?;
            let action = Action::from_name(name).ok_or_else(|| format!("hotkeys line {}: unknown action {:?}", n + 1, name.trim()))?;
            let hk = Hotkey::parse(spec).map_err(|e| format!("hotkeys line {}: {e}", n + 1))?;
            out.set(action, hk);
        }
        out.validate()?;
        Ok(out)
    }

    /// The text of a `hotkeys.txt` for these bindings.
    pub fn to_file_text(&self) -> String {
        let mut s = String::from(
            "# lmswitch hotkeys: action=Combo (Ctrl, Alt, Shift, Win + one key); \"none\" disables an action.\n\
             # Written by the tray menu -> Hotkeys...; these lines override [hotkeys] in config.toml.\n",
        );
        for a in Action::ALL {
            let spec = self.get(a).map_or_else(|| "none".to_string(), |h| h.to_string());
            s.push_str(&format!("{}={}\n", a.name(), spec));
        }
        s
    }
}

impl std::fmt::Display for Hotkey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.alt {
            f.write_str("Alt+")?;
        }
        if self.shift {
            f.write_str("Shift+")?;
        }
        if self.win {
            f.write_str("Win+")?;
        }
        f.write_str(&vk_display_name(self.vk))
    }
}

/// The canonical spelling of a key, the inverse of [`vk_from_name`].
pub fn vk_display_name(vk: u32) -> String {
    if (0x30..=0x39).contains(&vk) || (0x41..=0x5A).contains(&vk) {
        return char::from(vk as u8).to_string();
    }
    if (0x70..=0x87).contains(&vk) {
        return format!("F{}", vk - 0x70 + 1);
    }
    match vk {
        0x13 => "Pause",
        0x91 => "ScrollLock",
        0x2D => "Insert",
        0x2E => "Delete",
        0x24 => "Home",
        0x23 => "End",
        0x21 => "PageUp",
        0x22 => "PageDown",
        0x20 => "Space",
        0x09 => "Tab",
        0x08 => "Backspace",
        0x0D => "Enter",
        0x1B => "Escape",
        0x2C => "PrintScreen",
        0x14 => "CapsLock",
        _ => return format!("0x{vk:02X}"),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_simple_and_chorded_hotkeys() {
        let p = Hotkey::parse("Pause").unwrap().unwrap();
        assert_eq!((p.vk, p.ctrl, p.alt, p.shift, p.win), (0x13, false, false, false, false));
        let c = Hotkey::parse("Ctrl + Alt + Z").unwrap().unwrap();
        assert_eq!((c.vk, c.ctrl, c.alt), (b'Z' as u32, true, true));
        assert_eq!(Hotkey::parse("shift+f12").unwrap().unwrap().vk, 0x7B);
        assert_eq!(Hotkey::parse("Win+Shift+9").unwrap().unwrap().vk, b'9' as u32);
    }

    #[test]
    fn disabled_and_invalid_specs() {
        assert_eq!(Hotkey::parse("").unwrap(), None);
        assert_eq!(Hotkey::parse("none").unwrap(), None);
        assert!(Hotkey::parse("Ctrl+").is_err());
        assert!(Hotkey::parse("Ctrl+Alt").is_err());
        assert!(Hotkey::parse("A+B").is_err());
        assert!(Hotkey::parse("Hyper+Q").is_err());
    }

    #[test]
    fn modifiers_must_match_exactly() {
        let hk = Hotkey::parse("Ctrl+Alt+Z").unwrap().unwrap();
        let both = Mods { ctrl: true, alt: true, ..Mods::default() };
        assert!(hk.matches(b'Z' as u32, both));
        assert!(!hk.matches(b'Z' as u32, Mods { shift: true, ..both }));
        assert!(!hk.matches(b'Z' as u32, Mods { ctrl: true, ..Mods::default() }));
        assert!(!hk.matches(b'X' as u32, both));
        // caps lock is not a modifier for hotkey purposes
        assert!(hk.matches(b'Z' as u32, Mods { caps: true, ..both }));
    }

    // -- actions and bindings --------------------------------------------------------

    fn mods(ctrl: bool, alt: bool, shift: bool) -> Mods {
        Mods { ctrl, alt, shift, ..Mods::default() }
    }

    #[test]
    fn defaults_are_the_punto_switcher_set() {
        let b = Bindings::default();
        assert_eq!(b.find(0x13, mods(false, false, false)), Some(Action::LastWord)); // Pause
        assert_eq!(b.find(0x13, mods(false, false, true)), Some(Action::Selection)); // Shift+Pause
        assert_eq!(b.find(0x91, mods(false, true, false)), Some(Action::Translit)); // Alt+ScrollLock
        assert_eq!(b.find(0x13, mods(false, true, false)), Some(Action::Case)); // Alt+Pause
        assert_eq!(b.find(b'V' as u32, mods(true, true, false)), Some(Action::PastePlain)); // Ctrl+Alt+V
        assert_eq!(b.get(Action::TogglePause), None);
        assert!(b.validate().is_ok());
    }

    #[test]
    fn find_requires_an_exact_modifier_match() {
        let b = Bindings::default();
        // Ctrl+Pause is Ctrl+Break in many programs: it must not be taken for plain Pause.
        assert_eq!(b.find(0x13, mods(true, false, false)), None);
        assert_eq!(b.find(0x13, mods(false, true, true)), None);
        assert_eq!(b.find(b'V' as u32, mods(true, false, false)), None); // plain Ctrl+V stays the app's
    }

    #[test]
    fn duplicate_bindings_are_refused() {
        let mut b = Bindings::default();
        b.set(Action::Case, Hotkey::parse("Pause").unwrap());
        let err = b.validate().unwrap_err();
        assert!(err.contains("Convert or undo last word") && err.contains("Cycle selection case"), "{err}");
        // `none` twice is fine: a disabled action does not collide with anything.
        let mut b = Bindings::default();
        b.set(Action::Case, None);
        b.set(Action::Translit, None);
        assert!(b.validate().is_ok());
    }

    #[test]
    fn hotkey_text_round_trips() {
        for spec in ["Pause", "Ctrl+Alt+V", "Shift+F12", "Alt+ScrollLock", "Ctrl+Shift+Alt+Win+9", "Insert", "Ctrl+Space"] {
            let hk = Hotkey::parse(spec).unwrap().unwrap();
            assert_eq!(Hotkey::parse(&hk.to_string()).unwrap(), Some(hk), "{spec} -> {hk}");
        }
        assert_eq!(Hotkey::parse("ctrl+alt+v").unwrap().unwrap().to_string(), "Ctrl+Alt+V");
    }

    #[test]
    fn hotkeys_file_overrides_and_round_trips() {
        let base = Bindings::default();
        let text = "# my keys\n\nselection = Ctrl+Alt+S\ntranslit=none\npaste_plain = F9\n";
        let b = base.with_file_text(text).unwrap();
        assert_eq!(b.get(Action::Selection).unwrap().to_string(), "Ctrl+Alt+S");
        assert_eq!(b.get(Action::Translit), None);
        assert_eq!(b.get(Action::PastePlain).unwrap().to_string(), "F9");
        // untouched actions keep their value
        assert_eq!(b.get(Action::LastWord), base.get(Action::LastWord));
        assert_eq!(b.get(Action::Case), base.get(Action::Case));
        // what we write is what we read back
        assert_eq!(Bindings::default().with_file_text(&b.to_file_text()).unwrap(), b);
        assert_eq!(Bindings::default().with_file_text(&base.to_file_text()).unwrap(), base);
    }

    #[test]
    fn hotkeys_file_errors_name_the_line_and_change_nothing() {
        let base = Bindings::default();
        assert!(base.with_file_text("selection Shift+Pause").unwrap_err().contains("line 1"));
        assert!(base.with_file_text("\nflip=Pause").unwrap_err().contains("unknown action"));
        assert!(base.with_file_text("case=Ctrl+").unwrap_err().contains("line 1"));
        // a duplicate created by the file is caught after all lines are applied
        assert!(base.with_file_text("case=Pause").unwrap_err().contains("assigned to both"));
        // swapping two actions is legal because the check looks at the final result
        assert!(base.with_file_text("last-word=Alt+Pause\ncase=Pause").is_ok());
    }

    #[test]
    fn plain_typing_keys_cannot_be_hotkeys() {
        for spec in ["A", "Shift+A", "5", "Space", "Shift+Space", "Enter", "Backspace"] {
            let mut b = Bindings::default();
            b.set(Action::Case, Hotkey::parse(spec).unwrap());
            assert!(b.validate().unwrap_err().contains("swallow normal typing"), "{spec}");
        }
        for spec in ["Ctrl+A", "Alt+Space", "Win+5", "F9", "Pause", "Shift+Pause", "ScrollLock", "Insert"] {
            // start from an empty set so the spec cannot collide with a default binding
            let mut b = Bindings::default();
            for a in Action::ALL {
                b.set(a, None);
            }
            b.set(Action::Case, Hotkey::parse(spec).unwrap());
            assert!(b.validate().is_ok(), "{spec}");
        }
    }

    #[test]
    fn action_names_accept_underscores_and_case() {
        assert_eq!(Action::from_name("Paste_Plain"), Some(Action::PastePlain));
        assert_eq!(Action::from_name(" LAST-WORD "), Some(Action::LastWord));
        assert_eq!(Action::from_name("nope"), None);
    }
}
