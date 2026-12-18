//! The switch decision for one finished word.
//!
//! ```text
//! switch  ⇔  core_len ≥ min_length
//!           ∧ token is not in exceptions.txt
//!           ∧ token does not look like a password / ID / code
//!           ∧ the other layout would turn it into a plausible word (not `dc.` or `k[g`)
//!           ∧ Δ = LL(alt) − LL(current)  >  threshold(current layout) + length_margin(core_len)
//! ```

use crate::config::Config;
use crate::exceptions::Exceptions;
use crate::keymap::{map, Layout, Stroke};
use crate::model::Engine;
use crate::token::{core_len, is_code_like, is_plausible_word};

/// Anything that can turn "this text read as that layout" into a calibrated per-token
/// log-likelihood. The real implementation is [`Engine`]; tests plug in a dictionary.
pub trait Scorer {
    fn score(&self, layout: Layout, text: &str) -> f32;
}

impl Scorer for Engine {
    fn score(&self, layout: Layout, text: &str) -> f32 {
        Engine::score(self, layout, text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepReason {
    TooShort,
    CodeLike,
    Excepted,
    /// The other layout would turn it into something that is not a word (`всю` -> `dc.`).
    NotAWord,
    BelowThreshold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Switch,
    Keep(KeepReason),
}

/// Everything worth showing in debug mode. Deliberately contains **no text** from the user.
#[derive(Clone, Copy, Debug)]
pub struct Decision {
    pub verdict: Verdict,
    pub cur: Layout,
    pub core_len: usize,
    pub ll_cur: f32,
    pub ll_alt: f32,
    pub delta: f32,
    pub threshold: f32,
}

impl Decision {
    pub fn is_switch(&self) -> bool {
        self.verdict == Verdict::Switch
    }

    /// One log line: lengths, scores and the verdict – never the characters.
    pub fn describe(&self) -> String {
        let what = match self.verdict {
            Verdict::Switch => format!("SWITCH {}->{}", self.cur, self.cur.other()),
            Verdict::Keep(KeepReason::TooShort) => "keep (too short)".to_string(),
            Verdict::Keep(KeepReason::CodeLike) => "keep (looks like code/ID/password)".to_string(),
            Verdict::Keep(KeepReason::Excepted) => "keep (in exceptions.txt)".to_string(),
            Verdict::Keep(KeepReason::NotAWord) => "keep (other layout would not give a word)".to_string(),
            Verdict::Keep(KeepReason::BelowThreshold) => "keep (Δ below threshold)".to_string(),
        };
        match self.verdict {
            Verdict::Keep(KeepReason::TooShort | KeepReason::CodeLike | KeepReason::Excepted | KeepReason::NotAWord) => {
                format!("len={} cur={}  {what}", self.core_len, self.cur)
            }
            _ => format!(
                "len={} cur={}  LL(cur)={:+.2} LL(alt)={:+.2}  Δ={:+.2} (needs >{:.2})  {what}",
                self.core_len, self.cur, self.ll_cur, self.ll_alt, self.delta, self.threshold
            ),
        }
    }
}

/// Extra Δ a word of `core_len` letters must clear on top of the layout's base threshold.
///
/// Short words are where a character model has the least evidence - three letters can read as
/// plausible text in both layouts ("всю" on the EN layout is "dc.") - so they must clear a much
/// larger margin for the same false-switch rate. The values are read off the per-length table
/// `train/evaluate.py` prints (smallest threshold per length that keeps held-out false switches
/// under ~0.05%), averaged over both directions:
///
/// ```text
///   letters      3     4     5    6-7    8+
///   margin      2.5   1.6   1.3   0.6    0
/// ```
///
/// A bigger margin trades missed switches for fewer wrong ones (a missed one costs you one
/// press of the manual hotkey, a wrong one silently corrupts what you typed). Keep this in
/// sync with `DEFAULT_MARGINS` in `train/evaluate.py` when you change it.
pub fn length_margin(core_len: usize) -> f32 {
    // TODO(human): the table below is one curve added to BOTH directions' base thresholds, but the
    // margin each direction really needs differs (EN→RU needs more at 4-5 letters, RU→EN more at
    // 3 and 6-7). Decide: nudge the shared numbers, or take the direction as a second parameter.
    // Keep `DEFAULT_MARGINS` in train/evaluate.py in sync, and keep the curve non-increasing.
    match core_len {
        0..=3 => 2.5,
        4 => 1.6,
        5 => 1.3,
        6..=7 => 0.6,
        _ => 0.0,
    }
}

/// Decide whether the finished word `strokes`, typed while `cur` was active, should be switched.
pub fn decide(scorer: &dyn Scorer, cfg: &Config, exceptions: &Exceptions, strokes: &[Stroke], cur: Layout) -> Decision {
    let len = core_len(strokes);
    let mut d = Decision {
        verdict: Verdict::Keep(KeepReason::TooShort),
        cur,
        core_len: len,
        ll_cur: 0.0,
        ll_alt: 0.0,
        delta: 0.0,
        threshold: cfg.threshold_for(cur) + length_margin(len),
    };
    if len < cfg.min_length {
        return d;
    }
    if is_code_like(strokes, cur) {
        d.verdict = Verdict::Keep(KeepReason::CodeLike);
        return d;
    }
    let shown = map(strokes, cur);
    if exceptions.contains(&shown) {
        d.verdict = Verdict::Keep(KeepReason::Excepted);
        return d;
    }
    if !is_plausible_word(strokes, cur.other(), cfg.min_length) {
        d.verdict = Verdict::Keep(KeepReason::NotAWord);
        return d;
    }
    let alt = map(strokes, cur.other());
    d.ll_cur = scorer.score(cur, &shown);
    d.ll_alt = scorer.score(cur.other(), &alt);
    d.delta = d.ll_alt - d.ll_cur;
    d.verdict = if d.delta > d.threshold { Verdict::Switch } else { Verdict::Keep(KeepReason::BelowThreshold) };
    d
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::collections::HashSet;

    /// Scores `-1` for words in the dictionary, `-5` for everything else.
    pub struct Dict(pub HashSet<&'static str>);

    impl Dict {
        pub fn new(words: &[&'static str]) -> Dict {
            Dict(words.iter().copied().collect())
        }
    }

    impl Scorer for Dict {
        fn score(&self, _layout: Layout, text: &str) -> f32 {
            let core = text.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
            if self.0.contains(core.as_str()) { -1.0 } else { -5.0 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Dict;
    use super::*;
    use crate::keymap::strokes_for;

    fn strokes(text: &str, layout: Layout) -> Vec<Stroke> {
        strokes_for(text, layout).unwrap()
    }

    fn setup() -> (Dict, Config, Exceptions) {
        (Dict::new(&["привет", "hello", "docker", "что", "это"]), Config::default(), Exceptions::from_words(["kubectl"]))
    }

    #[test]
    fn russian_typed_on_the_english_layout_is_switched() {
        let (d, cfg, ex) = setup();
        let r = decide(&d, &cfg, &ex, &strokes("ghbdtn", Layout::En), Layout::En);
        assert!(r.is_switch(), "{}", r.describe());
        assert_eq!(r.core_len, 6);
        assert!((r.delta - 4.0).abs() < 1e-6);
    }

    #[test]
    fn english_typed_on_the_russian_layout_is_switched() {
        let (d, cfg, ex) = setup();
        // "hello" typed on RU keys shows "руддщ"
        let r = decide(&d, &cfg, &ex, &strokes("руддщ", Layout::Ru), Layout::Ru);
        assert!(r.is_switch());
    }

    #[test]
    fn correct_text_is_kept() {
        let (d, cfg, ex) = setup();
        let r = decide(&d, &cfg, &ex, &strokes("hello", Layout::En), Layout::En);
        assert_eq!(r.verdict, Verdict::Keep(KeepReason::BelowThreshold));
        assert!(r.delta < 0.0);
    }

    #[test]
    fn guards_run_before_the_model() {
        let (d, cfg, ex) = setup();
        // too short: "что" typed on EN is "xnj" (3 keys) -> allowed; "xn" is 2 -> too short
        assert_eq!(decide(&d, &cfg, &ex, &strokes("xn", Layout::En), Layout::En).verdict, Verdict::Keep(KeepReason::TooShort));
        // code-like: digits
        assert_eq!(decide(&d, &cfg, &ex, &strokes("ghbdtn1", Layout::En), Layout::En).verdict, Verdict::Keep(KeepReason::CodeLike));
        // exceptions are matched against the text as typed
        assert_eq!(decide(&d, &cfg, &ex, &strokes("kubectl", Layout::En), Layout::En).verdict, Verdict::Keep(KeepReason::Excepted));
    }

    #[test]
    fn min_length_and_directional_thresholds_are_honoured() {
        let (d, mut cfg, ex) = setup();
        cfg.min_length = 7;
        assert_eq!(decide(&d, &cfg, &ex, &strokes("ghbdtn", Layout::En), Layout::En).verdict, Verdict::Keep(KeepReason::TooShort));
        cfg.min_length = 3;
        cfg.threshold_en_to_ru = Some(10.0); // EN->RU needs a huge margin, RU->EN keeps the default
        assert!(!decide(&d, &cfg, &ex, &strokes("ghbdtn", Layout::En), Layout::En).is_switch());
        assert!(decide(&d, &cfg, &ex, &strokes("руддщ", Layout::Ru), Layout::Ru).is_switch());
    }

    #[test]
    fn trailing_punctuation_does_not_hide_a_word() {
        let (d, cfg, ex) = setup();
        // "привет," typed on EN: Shift+/ is the RU comma -> "ghbdtn?"
        let r = decide(&d, &cfg, &ex, &strokes("ghbdtn?", Layout::En), Layout::En);
        assert!(r.is_switch(), "{}", r.describe());
        assert_eq!(r.core_len, 6);
    }

    #[test]
    fn describe_never_contains_the_word() {
        let (d, cfg, ex) = setup();
        let line = decide(&d, &cfg, &ex, &strokes("ghbdtn", Layout::En), Layout::En).describe();
        assert!(!line.contains("ghbdtn") && !line.contains("привет"), "{line}");
    }

    #[test]
    fn length_margin_is_monotone_non_increasing() {
        let mut prev = f32::MAX;
        for n in 0..40 {
            let m = length_margin(n);
            assert!(m >= 0.0 && m <= prev, "margin must not grow with length (n={n})");
            prev = m;
        }
    }

    /// A scorer that *loves* English and hates Russian: without the guard everything typed on
    /// the RU layout would be switched.
    struct LovesEnglish;
    impl Scorer for LovesEnglish {
        fn score(&self, layout: Layout, _text: &str) -> f32 {
            if layout == Layout::En { -1.0 } else { -9.0 }
        }
    }

    #[test]
    fn never_converts_into_something_that_is_not_a_word() {
        let (cfg, ex) = (Config::default(), Exceptions::default());
        // "всю" -> "dc." and "лхп" -> "k[g": refused before the model is even asked
        for w in ["всю", "лхп", "люблю"] {
            let d = decide(&LovesEnglish, &cfg, &ex, &strokes(w, Layout::Ru), Layout::Ru);
            assert_eq!(d.verdict, Verdict::Keep(KeepReason::NotAWord), "{w}");
            assert!(!d.describe().contains(w));
        }
        // a real English word typed on the RU layout is still converted
        let d = decide(&LovesEnglish, &cfg, &ex, &strokes("руддщ", Layout::Ru), Layout::Ru);
        assert!(d.is_switch(), "{}", d.describe());
    }
}
