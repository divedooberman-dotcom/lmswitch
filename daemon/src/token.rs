//! Judging a typed token *before* any language model is consulted: how long is the real word,
//! and does it look like a password, an ID, a URL or code (which must never be rewritten)?

use crate::keymap::{map, KeyClass, Layout, Stroke};

fn is_edge(s: &Stroke) -> bool {
    matches!(s.class(), KeyClass::EdgePunct | KeyClass::Hyphen)
}

/// `[start, end)` of the strokes that remain after trimming sentence punctuation / hyphens
/// from both ends (`"привет",` → `привет`). Ambiguous keys (`, . ; ' [ ]` …) are *not* trimmed:
/// in Russian they are letters (`люблю` = `k.,k.`).
pub fn core_range(strokes: &[Stroke]) -> (usize, usize) {
    let start = strokes.iter().position(|s| !is_edge(s)).unwrap_or(strokes.len());
    let end = strokes.iter().rposition(|s| !is_edge(s)).map_or(start, |i| i + 1);
    (start, end)
}

/// Number of strokes in the word proper (what `min_length` is compared with).
pub fn core_len(strokes: &[Stroke]) -> usize {
    let (a, b) = core_range(strokes);
    b - a
}

/// True if the token looks like something other than a human word:
/// * contains a digit key (`abc123`, `192.168.0.1`, `p4ssw0rd`),
/// * contains a symbol key anywhere (`user@host`, `a_b`, `x=1`, `#tag`, `C:\path`),
/// * has sentence punctuation in the *middle* (`a/b`, `what?no`, `x!y`),
/// * is camelCase / mixed case after the first letter (`iPhone`, `McDonald`, `hELLO`).
///
/// ALL-CAPS and Capitalised words are fine – Caps Lock accidents should still be fixable.
pub fn is_code_like(strokes: &[Stroke], shown_in: Layout) -> bool {
    let (a, b) = core_range(strokes);
    if strokes[a..b].iter().any(|s| {
        matches!(s.class(), KeyClass::Digit | KeyClass::Symbol | KeyClass::EdgePunct)
    }) {
        return true;
    }
    // Digits or symbols hiding in the trimmed edges are impossible by construction (they are
    // not edge classes), so only case remains.
    let text: Vec<char> = map(&strokes[a..b], shown_in).chars().collect();
    let mut seen_lower = false;
    for (i, c) in text.iter().enumerate() {
        if c.is_lowercase() {
            seen_lower = true;
        } else if c.is_uppercase() && i > 0 && seen_lower {
            return true;
        }
    }
    false
}

/// Would the keystrokes read as a *word* in `layout`? Used on the layout we are about to switch
/// TO: converting `всю` gives `dc.` - two letters and a full stop - which no one meant to type, and
/// `лхп` gives `k[g`. Rule: after trimming non-letters from both ends, at least `min_letters`
/// letters remain and nothing but letters, `'` (it's) and `-` (state-of-the-art) sits inside.
pub fn is_plausible_word(strokes: &[Stroke], layout: Layout, min_letters: usize) -> bool {
    let chars: Vec<char> = map(strokes, layout).chars().collect();
    let Some(start) = chars.iter().position(|c| c.is_alphabetic()) else { return false };
    let end = chars.iter().rposition(|c| c.is_alphabetic()).map_or(start, |i| i + 1);
    let core = &chars[start..end];
    core.iter().filter(|c| c.is_alphabetic()).count() >= min_letters
        && core.iter().all(|&c| c.is_alphabetic() || c == '\'' || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::strokes_for;

    fn en(text: &str) -> Vec<Stroke> {
        strokes_for(text, Layout::En).unwrap()
    }

    #[test]
    fn edge_punctuation_is_trimmed_but_ambiguous_keys_are_letters() {
        // привет, → "ghbdtn?"   (RU comma is Shift+/)
        let s = en("ghbdtn?");
        assert_eq!(core_range(&s), (0, 6));
        assert_eq!(core_len(&s), 6);
        // "\"привет\"" typed on EN: Shift+' is a letter key (э), Shift+2 is the quote
        let q = en("@ghbdtn@");
        assert_eq!(core_range(&q), (1, 7));
        // люблю = k.,k.  -> every stroke is a core letter, nothing trimmed
        assert_eq!(core_len(&en("k.,k.")), 5);
        // trailing hyphen / leading hyphen
        assert_eq!(core_len(&en("-abc-")), 3);
        // nothing but punctuation
        let (a, b) = core_range(&en("?!"));
        assert_eq!(a, b);
    }

    #[test]
    fn words_are_not_code() {
        for t in ["ghbdtn", "ghbdtn?", "Ghbdtn", "GHBDTN", "'nj", "[jxe", "k.,k.", "hello,", "it's", "state-of-art",
                  "(hello)", "hello..."] {
            assert!(!is_code_like(&en(t), Layout::En), "{t:?} must not be code-like");
        }
    }

    #[test]
    fn passwords_ids_urls_and_identifiers_are_code() {
        for t in ["abc123", "p4ssw0rd", "192.168.0.1", "user@host", "a_b", "x=1", "#tag", "a\\b", "a/b",
                  "iPhone", "McDonald", "hELLO", "snake_case", "a+b", "100%"] {
            assert!(is_code_like(&en(t), Layout::En), "{t:?} must be code-like");
        }
    }

    #[test]
    fn case_check_follows_the_layout_on_screen() {
        // `i` (no Caps) then the `;` key with Caps Lock on: RU shows "шЖ" (lower then upper:
        // camelCase-like), EN shows "i;" (no capitals at all).
        let strokes = vec![Stroke::new(0x17, false, false), Stroke::new(0x27, false, true)];
        assert!(is_code_like(&strokes, Layout::Ru));
        assert!(!is_code_like(&strokes, Layout::En));
    }

    #[test]
    fn plausible_words_in_the_target_layout() {
        // typed on RU, read as EN
        let ru = |t: &str| strokes_for(t, Layout::Ru).unwrap();
        assert!(is_plausible_word(&ru("руддщ"), Layout::En, 3)); // hello
        assert!(is_plausible_word(&ru("вщтэе"), Layout::En, 3)); // don't
        assert!(is_plausible_word(&ru("руддщ,"), Layout::En, 3)); // hello? (trailing punctuation trimmed)
        assert!(!is_plausible_word(&ru("всю"), Layout::En, 3)); // dc.  - two letters + full stop
        assert!(!is_plausible_word(&ru("лхп"), Layout::En, 3)); // k[g  - bracket inside
        assert!(!is_plausible_word(&ru("люблю"), Layout::En, 3)); // k.,k. - punctuation inside
        // typed on EN, read as RU: ambiguous keys are letters there
        assert!(is_plausible_word(&en("ghbdtn"), Layout::Ru, 3)); // привет
        assert!(is_plausible_word(&en("k.,k."), Layout::Ru, 3)); // люблю
        assert!(is_plausible_word(&en("[jxe"), Layout::Ru, 3)); // хочу
        assert!(!is_plausible_word(&en("??"), Layout::Ru, 3));
    }
}
