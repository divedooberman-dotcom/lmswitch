//! `config.toml`: thresholds, hotkeys, exclusions, paths and the debug flag.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use toml::{Table, Value};

use crate::hotkey::{parse_chord, Action, Bindings, Hotkey};
use crate::keymap::Layout;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchMethod {
    /// `PostMessage(WM_INPUTLANGCHANGEREQUEST)` to the focused window (default).
    Message,
    /// Send the configured layout hotkey (`Alt+Shift` …) instead.
    Hotkey,
    /// Ask politely first; if the layout has not changed ~120 ms later, send the hotkey.
    MessageThenHotkey,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub enabled: bool,
    pub min_length: usize,
    /// Δ must exceed this to switch. Used for both directions unless overridden below.
    pub switch_threshold: f32,
    pub threshold_en_to_ru: Option<f32>,
    pub threshold_ru_to_en: Option<f32>,
    pub trigger_on_enter: bool,
    pub manual_hotkey: Option<Hotkey>,
    pub pause_hotkey: Option<Hotkey>,
    pub selection_hotkey: Option<Hotkey>,
    pub translit_hotkey: Option<Hotkey>,
    pub case_hotkey: Option<Hotkey>,
    pub paste_plain_hotkey: Option<Hotkey>,
    /// Optional `hotkeys.txt` (written by the tray's Hotkeys dialog); overrides `[hotkeys]`.
    pub hotkeys_file: PathBuf,
    /// Replace words automatically on Space. Off = only the hotkeys convert (LayoutFix's
    /// "Auto-detect" switch). It does not touch the detection rule itself.
    pub auto_correct: bool,
    /// Play a short chime after an automatic correction.
    pub sound: bool,
    pub switch_method: SwitchMethod,
    /// Keys to press for `SwitchMethod::Hotkey` and as the fallback when the layout request is ignored.
    pub layout_chord: Vec<u32>,
    /// Lower-cased executable names (`windowsterminal.exe`) where auto-switching is off.
    pub excluded: HashSet<String>,
    /// Programs where the selection actions (which copy with Ctrl+C) never run, because they host
    /// a terminal that looks like an ordinary text box from outside, and Ctrl+C there interrupts
    /// the running program. Automatic correction is not affected.
    pub selection_excluded: HashSet<String>,
    pub exceptions_file: PathBuf,
    /// Directory holding `en.bin` + `ru.bin`; `None` = use the models baked into the exe.
    pub models_dir: Option<PathBuf>,
    pub learn_exceptions_on_undo: bool,
    pub debug: bool,
}

pub const DEFAULT_EXCLUDED: [&str; 8] = [
    "WindowsTerminal.exe", "cmd.exe", "powershell.exe", "pwsh.exe", "Code.exe", "KeePass.exe",
    "1Password.exe", "Bitwarden.exe",
];

/// Electron-based apps with an embedded terminal (the Claude desktop app, Cursor, Windsurf).
pub const DEFAULT_SELECTION_EXCLUDED: [&str; 3] = ["claude.exe", "cursor.exe", "windsurf.exe"];

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: true,
            min_length: 3,
            // Tuned with train/evaluate.py for the bundled models (see models/meta.json).
            switch_threshold: 0.25,
            threshold_en_to_ru: Some(-0.30),
            threshold_ru_to_en: Some(0.25),
            trigger_on_enter: false,
            manual_hotkey: Hotkey::parse("Pause").ok().flatten(),
            pause_hotkey: None,
            selection_hotkey: Hotkey::parse(Action::Selection.default_spec()).ok().flatten(),
            translit_hotkey: Hotkey::parse(Action::Translit.default_spec()).ok().flatten(),
            case_hotkey: Hotkey::parse(Action::Case.default_spec()).ok().flatten(),
            paste_plain_hotkey: Hotkey::parse(Action::PastePlain.default_spec()).ok().flatten(),
            hotkeys_file: PathBuf::from("hotkeys.txt"),
            auto_correct: true,
            sound: true,
            switch_method: SwitchMethod::Message,
            layout_chord: parse_chord("Alt+Shift").unwrap_or_default(),
            excluded: DEFAULT_EXCLUDED.iter().map(|s| s.to_ascii_lowercase()).collect(),
            selection_excluded: DEFAULT_SELECTION_EXCLUDED.iter().map(|s| s.to_string()).collect(),
            exceptions_file: PathBuf::from("exceptions.txt"),
            models_dir: None,
            learn_exceptions_on_undo: false,
            debug: false,
        }
    }
}

impl Config {
    /// Threshold for switching *away from* `current`.
    pub fn threshold_for(&self, current: Layout) -> f32 {
        match current {
            Layout::En => self.threshold_en_to_ru.unwrap_or(self.switch_threshold),
            Layout::Ru => self.threshold_ru_to_en.unwrap_or(self.switch_threshold),
        }
    }

    /// All hotkeys as one validated-able set.
    pub fn bindings(&self) -> Bindings {
        let mut b = Bindings::default();
        b.set(Action::LastWord, self.manual_hotkey);
        b.set(Action::Selection, self.selection_hotkey);
        b.set(Action::Translit, self.translit_hotkey);
        b.set(Action::Case, self.case_hotkey);
        b.set(Action::PastePlain, self.paste_plain_hotkey);
        b.set(Action::TogglePause, self.pause_hotkey);
        b
    }

    pub fn set_bindings(&mut self, b: &Bindings) {
        self.manual_hotkey = b.get(Action::LastWord);
        self.selection_hotkey = b.get(Action::Selection);
        self.translit_hotkey = b.get(Action::Translit);
        self.case_hotkey = b.get(Action::Case);
        self.paste_plain_hotkey = b.get(Action::PastePlain);
        self.pause_hotkey = b.get(Action::TogglePause);
    }

    pub fn is_selection_excluded(&self, exe_name: &str) -> bool {
        self.selection_excluded.contains(&exe_name.to_ascii_lowercase())
    }

    pub fn is_excluded(&self, exe_name: &str) -> bool {
        self.excluded.contains(&exe_name.to_ascii_lowercase())
    }

    /// Parse a config file body. Relative paths are resolved against `base_dir`.
    /// Returns the config and a list of non-fatal warnings (unknown keys …).
    pub fn parse(text: &str, base_dir: &Path) -> Result<(Config, Vec<String>), String> {
        let table: Table = text.parse().map_err(|e| format!("config.toml is not valid TOML: {e}"))?;
        let mut r = Reader { table: &table, known: HashSet::new() };
        let mut c = Config::default();

        c.enabled = r.bool("general", "enabled", c.enabled)?;
        c.min_length = r.int("general", "min_length", c.min_length as i64, 1, 12)? as usize;
        c.switch_threshold = r.float("general", "switch_threshold", f64::from(c.switch_threshold), -5.0, 50.0)? as f32;
        c.threshold_en_to_ru = r.opt_float("general", "threshold_en_to_ru", -5.0, 50.0)?.map(|v| v as f32);
        c.threshold_ru_to_en = r.opt_float("general", "threshold_ru_to_en", -5.0, 50.0)?.map(|v| v as f32);
        c.trigger_on_enter = r.bool("general", "trigger_on_enter", c.trigger_on_enter)?;
        c.auto_correct = r.bool("general", "auto_correct", c.auto_correct)?;
        c.sound = r.bool("feedback", "sound", c.sound)?;

        let manual = r.string("hotkeys", "manual_convert", "Pause")?;
        c.manual_hotkey = Hotkey::parse(&manual).map_err(|e| format!("hotkeys.manual_convert: {e}"))?;
        let pause = r.string("hotkeys", "toggle_pause", "")?;
        c.pause_hotkey = Hotkey::parse(&pause).map_err(|e| format!("hotkeys.toggle_pause: {e}"))?;
        for (key, action) in [
            ("convert_selection", Action::Selection),
            ("translit", Action::Translit),
            ("cycle_case", Action::Case),
            ("paste_plain", Action::PastePlain),
        ] {
            let spec = r.string("hotkeys", key, action.default_spec())?;
            let hk = Hotkey::parse(&spec).map_err(|e| format!("hotkeys.{key}: {e}"))?;
            match action {
                Action::Selection => c.selection_hotkey = hk,
                Action::Translit => c.translit_hotkey = hk,
                Action::Case => c.case_hotkey = hk,
                _ => c.paste_plain_hotkey = hk,
            }
        }
        c.hotkeys_file = resolve(base_dir, &r.string("paths", "hotkeys", "hotkeys.txt")?);
        c.bindings().validate().map_err(|e| format!("hotkeys: {e}"))?;

        c.switch_method = match r.string("switching", "method", "message")?.to_ascii_lowercase().as_str() {
            "message" => SwitchMethod::Message,
            "hotkey" => SwitchMethod::Hotkey,
            "message+hotkey" => SwitchMethod::MessageThenHotkey,
            other => {
                return Err(format!(
                    "switching.method must be \"message\", \"hotkey\" or \"message+hotkey\", not {other:?}"
                ))
            }
        };
        let chord = r.string("switching", "layout_hotkey", "Alt+Shift")?;
        c.layout_chord = parse_chord(&chord).map_err(|e| format!("switching.layout_hotkey: {e}"))?;

        if let Some(list) = r.opt_string_list("exclude", "processes")? {
            c.excluded = list.iter().map(|s| s.to_ascii_lowercase()).collect();
        }
        if let Some(list) = r.opt_string_list("exclude", "selection_processes")? {
            c.selection_excluded = list.iter().map(|s| s.to_ascii_lowercase()).collect();
        }
        c.exceptions_file = resolve(base_dir, &r.string("paths", "exceptions", "exceptions.txt")?);
        let models = r.string("paths", "models_dir", "")?;
        c.models_dir = if models.trim().is_empty() { None } else { Some(resolve(base_dir, &models)) };
        c.learn_exceptions_on_undo = r.bool("privacy", "learn_exceptions_on_undo", c.learn_exceptions_on_undo)?;
        c.debug = r.bool("debug", "enabled", c.debug)?;

        let warnings = r.unknown_keys();
        Ok((c, warnings))
    }

    pub fn load(path: &Path) -> Result<(Config, Vec<String>), String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        let (mut cfg, warnings) = Config::parse(text.trim_start_matches('\u{feff}'), base)?;
        cfg.apply_hotkeys_file()?;
        Ok((cfg, warnings))
    }

    /// Lay `hotkeys.txt` (if it exists) over the `[hotkeys]` section. A broken file is an
    /// error, so a reload keeps the old settings instead of silently losing a binding.
    pub fn apply_hotkeys_file(&mut self) -> Result<(), String> {
        let text = match std::fs::read_to_string(&self.hotkeys_file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("cannot read {}: {e}", self.hotkeys_file.display())),
        };
        let merged = self.bindings().with_file_text(&text).map_err(|e| format!("{}: {e}", self.hotkeys_file.display()))?;
        self.set_bindings(&merged);
        Ok(())
    }

    /// Write the current hotkeys to `hotkeys_file`: temp file first, then an atomic replace,
    /// so a crash can never leave a half-written file.
    pub fn save_hotkeys(&self) -> Result<(), String> {
        self.bindings().validate()?;
        let text = self.bindings().to_file_text();
        let tmp = self.hotkeys_file.with_extension("txt.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &self.hotkeys_file).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("cannot replace {}: {e}", self.hotkeys_file.display())
        })
    }
}

fn resolve(base: &Path, p: &str) -> PathBuf {
    let p = Path::new(p.trim());
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

struct Reader<'a> {
    table: &'a Table,
    known: HashSet<(String, String)>,
}

impl Reader<'_> {
    fn value(&mut self, section: &str, key: &str) -> Option<&Value> {
        self.known.insert((section.to_string(), key.to_string()));
        self.table.get(section)?.as_table()?.get(key)
    }

    fn bool(&mut self, s: &str, k: &str, default: bool) -> Result<bool, String> {
        match self.value(s, k) {
            None => Ok(default),
            Some(Value::Boolean(b)) => Ok(*b),
            Some(_) => Err(format!("{s}.{k} must be true or false")),
        }
    }

    fn int(&mut self, s: &str, k: &str, default: i64, lo: i64, hi: i64) -> Result<i64, String> {
        match self.value(s, k) {
            None => Ok(default),
            Some(Value::Integer(i)) if (lo..=hi).contains(i) => Ok(*i),
            Some(Value::Integer(_)) => Err(format!("{s}.{k} must be between {lo} and {hi}")),
            Some(_) => Err(format!("{s}.{k} must be an integer")),
        }
    }

    fn opt_float(&mut self, s: &str, k: &str, lo: f64, hi: f64) -> Result<Option<f64>, String> {
        let v = match self.value(s, k) {
            None => return Ok(None),
            Some(Value::Float(f)) => *f,
            Some(Value::Integer(i)) => *i as f64,
            Some(_) => return Err(format!("{s}.{k} must be a number")),
        };
        if !(lo..=hi).contains(&v) {
            return Err(format!("{s}.{k} must be between {lo} and {hi}"));
        }
        Ok(Some(v))
    }

    fn float(&mut self, s: &str, k: &str, default: f64, lo: f64, hi: f64) -> Result<f64, String> {
        Ok(self.opt_float(s, k, lo, hi)?.unwrap_or(default))
    }

    fn string(&mut self, s: &str, k: &str, default: &str) -> Result<String, String> {
        match self.value(s, k) {
            None => Ok(default.to_string()),
            Some(Value::String(v)) => Ok(v.clone()),
            Some(_) => Err(format!("{s}.{k} must be a string")),
        }
    }

    fn opt_string_list(&mut self, s: &str, k: &str) -> Result<Option<Vec<String>>, String> {
        match self.value(s, k) {
            None => Ok(None),
            Some(Value::Array(a)) => a
                .iter()
                .map(|v| v.as_str().map(str::to_string).ok_or_else(|| format!("{s}.{k} must be a list of strings")))
                .collect::<Result<Vec<_>, _>>()
                .map(Some),
            Some(_) => Err(format!("{s}.{k} must be a list of strings")),
        }
    }

    fn unknown_keys(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (section, v) in self.table {
            match v.as_table() {
                Some(t) => {
                    for key in t.keys() {
                        if !self.known.contains(&(section.clone(), key.clone())) {
                            out.push(format!("unknown setting {section}.{key} (ignored)"));
                        }
                    }
                }
                None => out.push(format!("unexpected top-level key {section:?} (settings live in [sections])")),
            }
        }
        out.sort();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> &'static Path {
        Path::new("C:/lmswitch")
    }

    #[test]
    fn empty_file_gives_documented_defaults() {
        let (c, w) = Config::parse("", base()).unwrap();
        assert!(w.is_empty());
        assert!(c.enabled && !c.debug && !c.trigger_on_enter && !c.learn_exceptions_on_undo);
        assert_eq!(c.min_length, 3);
        assert_eq!(c.manual_hotkey.unwrap().vk, 0x13);
        assert_eq!(c.switch_method, SwitchMethod::Message);
        assert_eq!(c.layout_chord, vec![0x12, 0x10]);
        assert!(c.is_excluded("WINDOWSTERMINAL.EXE") && c.is_excluded("keepass.exe") && !c.is_excluded("notepad.exe"));
        assert_eq!(c.exceptions_file, base().join("exceptions.txt"));
        assert!(c.models_dir.is_none());
    }

    #[test]
    fn full_file_round_trip() {
        let text = r#"
            [general]
            enabled = false
            min_length = 4
            switch_threshold = 1.5
            threshold_ru_to_en = 2
            trigger_on_enter = true
            [hotkeys]
            manual_convert = "Ctrl+Alt+Z"
            toggle_pause = "Ctrl+Alt+P"
            [switching]
            method = "hotkey"
            layout_hotkey = "Win+Space"
            [exclude]
            processes = ["Notepad.exe",
                         "Foo.exe"]
            [paths]
            exceptions = "lists/ex.txt"
            models_dir = "C:/models"
            [privacy]
            learn_exceptions_on_undo = true
            [debug]
            enabled = true
        "#;
        let (c, w) = Config::parse(text, base()).unwrap();
        assert!(w.is_empty(), "{w:?}");
        assert!(!c.enabled && c.debug && c.trigger_on_enter && c.learn_exceptions_on_undo);
        assert_eq!(c.min_length, 4);
        assert_eq!(c.threshold_for(Layout::En), 1.5);
        assert_eq!(c.threshold_for(Layout::Ru), 2.0);
        assert!(c.manual_hotkey.unwrap().ctrl && c.pause_hotkey.is_some());
        assert_eq!(c.switch_method, SwitchMethod::Hotkey);
        assert_eq!(c.layout_chord, vec![0x5B, 0x20]);
        assert!(c.is_excluded("notepad.exe") && !c.is_excluded("cmd.exe"));
        assert!(c.is_selection_excluded("CLAUDE.EXE"), "defaults stay when the key is absent");
        assert_eq!(c.exceptions_file, base().join("lists/ex.txt"));
        assert_eq!(c.models_dir.unwrap(), PathBuf::from("C:/models"));
    }

    #[test]
    fn selection_processes_can_be_replaced_or_emptied() {
        let d = Config::default();
        assert!(d.is_selection_excluded("Claude.exe") && d.is_selection_excluded("cursor.exe") && !d.is_selection_excluded("notepad.exe"));
        let (c, _) = Config::parse("[exclude]\nselection_processes = [\"Foo.exe\"]", base()).unwrap();
        assert!(c.is_selection_excluded("foo.exe") && !c.is_selection_excluded("claude.exe"));
        let (c, _) = Config::parse("[exclude]\nselection_processes = []", base()).unwrap();
        assert!(c.selection_excluded.is_empty());
    }

    #[test]
    fn unknown_keys_warn_and_bad_values_error() {
        let (_, w) = Config::parse("[general]\nswich_threshold = 2\n[extra]\nx = 1\ny = 2", base()).unwrap();
        assert_eq!(w.len(), 3, "{w:?}");
        assert!(w[0].contains("extra.x") || w.iter().any(|s| s.contains("general.swich_threshold")));
        assert!(Config::parse("[general]\nmin_length = \"3\"", base()).is_err());
        assert!(Config::parse("[general]\nmin_length = 0", base()).is_err());
        assert!(Config::parse("[general]\nswitch_threshold = 1e9", base()).is_err());
        assert!(Config::parse("[hotkeys]\nmanual_convert = \"Ctrl+\"", base()).is_err());
        assert!(Config::parse("[switching]\nmethod = \"telepathy\"", base()).is_err());
        assert!(Config::parse("[general\nbroken", base()).is_err());
        assert!(Config::parse("[exclude]\nprocesses = [1, 2]", base()).is_err());
    }

    #[test]
    fn hotkeys_can_be_disabled() {
        let (c, _) = Config::parse("[hotkeys]\nmanual_convert = \"none\"", base()).unwrap();
        assert!(c.manual_hotkey.is_none());
    }

    // -- LayoutFix features -----------------------------------------------------------

    #[test]
    fn layoutfix_defaults() {
        let (c, w) = Config::parse("", base()).unwrap();
        assert!(w.is_empty());
        assert!(c.auto_correct && c.sound);
        let b = c.bindings();
        assert_eq!(b, Bindings::default());
        assert_eq!(c.hotkeys_file, base().join("hotkeys.txt"));
    }

    #[test]
    fn new_hotkeys_and_switches_are_read() {
        let text = "[general]\nauto_correct = false\n[feedback]\nsound = false\n\
                    [hotkeys]\nconvert_selection = \"Ctrl+Alt+S\"\ntranslit = \"none\"\ncycle_case = \"F8\"\npaste_plain = \"\"\n\
                    [paths]\nhotkeys = \"keys/my.txt\"\n";
        let (c, w) = Config::parse(text, base()).unwrap();
        assert!(w.is_empty(), "{w:?}");
        assert!(!c.auto_correct && !c.sound);
        assert_eq!(c.selection_hotkey.unwrap().to_string(), "Ctrl+Alt+S");
        assert!(c.translit_hotkey.is_none() && c.paste_plain_hotkey.is_none());
        assert_eq!(c.case_hotkey.unwrap().to_string(), "F8");
        assert_eq!(c.hotkeys_file, base().join("keys/my.txt"));
    }

    #[test]
    fn duplicate_hotkeys_in_config_are_an_error() {
        let err = Config::parse("[hotkeys]\ncycle_case = \"Pause\"", base()).unwrap_err();
        assert!(err.contains("assigned to both"), "{err}");
        assert!(Config::parse("[hotkeys]\ntranslit = \"Ctrl+\"", base()).is_err());
    }

    #[test]
    fn hotkeys_file_is_laid_over_config_and_saved_atomically() {
        let dir = std::env::temp_dir().join(format!("lmswitch-hk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.toml");
        std::fs::write(&cfg_path, "[hotkeys]\nconvert_selection = \"Ctrl+Alt+S\"\n").unwrap();

        // No hotkeys.txt yet: config.toml rules.
        let (c, _) = Config::load(&cfg_path).unwrap();
        assert_eq!(c.selection_hotkey.unwrap().to_string(), "Ctrl+Alt+S");

        // Saving writes a file that wins over config.toml on the next load.
        let mut c = c;
        c.selection_hotkey = Hotkey::parse("F9").unwrap();
        c.translit_hotkey = None;
        c.save_hotkeys().unwrap();
        assert!(!c.hotkeys_file.with_extension("txt.tmp").exists(), "temp file left behind");
        let (again, _) = Config::load(&cfg_path).unwrap();
        assert_eq!(again.selection_hotkey.unwrap().to_string(), "F9");
        assert!(again.translit_hotkey.is_none());
        assert_eq!(again.bindings(), c.bindings());

        // A broken file is an error (reload keeps the old settings), not a silent default.
        std::fs::write(&c.hotkeys_file, "case=Pause\n").unwrap();
        assert!(Config::load(&cfg_path).unwrap_err().contains("assigned to both"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn saving_refuses_duplicates() {
        let mut c = Config::default();
        c.case_hotkey = c.manual_hotkey;
        assert!(c.save_hotkeys().is_err());
    }
}
