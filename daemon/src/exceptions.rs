//! `exceptions.txt`: words that must never be auto-switched. Hot-reloadable.
//!
//! One word per line, `#` starts a comment. Matching is case-insensitive, `ё` ≡ `е`, and
//! punctuation glued to either end of the typed token is ignored. Words are compared with
//! the text **as it appears on screen** in the layout that was active when it was typed.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

fn normalise(s: &str) -> String {
    s.trim().chars().flat_map(char::to_lowercase).map(|c| if c == 'ё' { 'е' } else { c }).collect()
}

fn strip_edges(s: &str) -> &str {
    s.trim_matches(|c: char| !c.is_alphanumeric())
}

#[derive(Debug, Default)]
pub struct Exceptions {
    words: HashSet<String>,
    path: Option<PathBuf>,
    mtime: Option<SystemTime>,
    last_check: Option<Instant>,
}

impl Exceptions {
    /// Parse the file body (also used by tests).
    pub fn parse(body: &str) -> HashSet<String> {
        body.lines()
            .map(|l| l.split('#').next().unwrap_or("").trim())
            .filter(|l| !l.is_empty())
            .map(normalise)
            .collect()
    }

    /// Load from disk; a missing file simply means "no exceptions yet".
    pub fn load(path: &Path) -> Exceptions {
        let mut e = Exceptions { path: Some(path.to_path_buf()), ..Exceptions::default() };
        e.reload();
        e
    }

    pub fn from_words<'a>(words: impl IntoIterator<Item = &'a str>) -> Exceptions {
        Exceptions { words: words.into_iter().map(normalise).collect(), ..Exceptions::default() }
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Re-read the file unconditionally.
    pub fn reload(&mut self) {
        let Some(path) = &self.path else { return };
        match fs::read_to_string(path) {
            Ok(body) => {
                self.words = Self::parse(body.trim_start_matches('\u{feff}'));
                self.mtime = fs::metadata(path).and_then(|m| m.modified()).ok();
            }
            Err(_) => {
                self.words.clear();
                self.mtime = None;
            }
        }
    }

    /// Cheap hot-reload: at most one `stat` every `min_interval`; reloads only if the file changed.
    /// Returns true if it reloaded.
    pub fn maybe_reload(&mut self, min_interval: Duration) -> bool {
        let now = Instant::now();
        if self.last_check.is_some_and(|t| now.duration_since(t) < min_interval) {
            return false;
        }
        self.last_check = Some(now);
        let Some(path) = &self.path else { return false };
        let current = fs::metadata(path).and_then(|m| m.modified()).ok();
        if current != self.mtime {
            self.reload();
            return true;
        }
        false
    }

    pub fn contains(&self, token: &str) -> bool {
        if self.words.is_empty() {
            return false;
        }
        let n = normalise(token);
        self.words.contains(&n) || self.words.contains(strip_edges(&n))
    }

    /// Add a word to the file (and to memory). This is the **only** place a typed word can reach
    /// the disk, and only when the user explicitly undoes an auto-switch with
    /// `learn_exceptions_on_undo = true`.
    pub fn append(&mut self, word: &str) -> std::io::Result<()> {
        let w = normalise(strip_edges(word));
        if w.is_empty() || self.words.contains(&w) {
            return Ok(());
        }
        if let Some(path) = &self.path {
            let needs_newline = fs::read(path).map(|b| !b.is_empty() && !b.ends_with(b"\n")).unwrap_or(false);
            let mut f = fs::OpenOptions::new().create(true).append(true).open(path)?;
            if needs_newline {
                f.write_all(b"\n")?;
            }
            writeln!(f, "{w}")?;
            self.mtime = fs::metadata(path).and_then(|m| m.modified()).ok();
        }
        self.words.insert(w);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing_ignores_comments_blanks_case_and_yo() {
        let set = Exceptions::parse("# header\n\nDocker  # trailing comment\n  Ёлка\n\u{20}\nnginx\n");
        assert!(set.contains("docker") && set.contains("елка") && set.contains("nginx"));
        assert_eq!(set.len(), 3);
    }

    #[test]
    fn matching_is_case_and_punctuation_tolerant() {
        let e = Exceptions::from_words(["docker", "ёлка"]);
        assert!(e.contains("Docker"));
        assert!(e.contains("docker,"));
        assert!(e.contains("\"docker\""));
        assert!(e.contains("ЕЛКА"));
        assert!(!e.contains("dockers"));
        assert!(!Exceptions::default().contains("anything"));
    }

    #[test]
    fn hot_reload_and_append_round_trip() {
        let dir = std::env::temp_dir().join(format!("lmswitch_ex_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("exceptions.txt");
        fs::write(&path, "alpha").unwrap(); // no trailing newline on purpose
        let mut e = Exceptions::load(&path);
        assert!(e.contains("alpha") && !e.contains("beta"));

        e.append("Beta,").unwrap(); // stored normalised, edges stripped, newline repaired
        assert_eq!(fs::read_to_string(&path).unwrap(), "alpha\nbeta\n");
        assert!(e.contains("beta"));
        e.append("beta").unwrap(); // duplicates are not written twice
        assert_eq!(fs::read_to_string(&path).unwrap().matches("beta").count(), 1);

        // an external edit is picked up without a restart
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&path, "gamma\n").unwrap();
        assert!(e.maybe_reload(Duration::ZERO));
        assert!(e.contains("gamma") && !e.contains("alpha"));
        assert!(!e.maybe_reload(Duration::from_secs(60)), "throttled");

        fs::remove_dir_all(&dir).unwrap();
        e.reload(); // file gone -> empty, not a crash
        assert!(e.is_empty());
    }
}
