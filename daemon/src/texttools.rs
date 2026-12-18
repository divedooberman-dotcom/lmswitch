//! Pure text transformations behind the selection hotkeys.
//!
//! None of this touches Windows or the language models: it only rewrites a string.
//!   * [`convert_layout`]: retype the text as if it had been typed on the other layout
//!     (`ghbdtn` <-> `привет`), using the same physical-key table as the word converter;
//!   * [`translit`]: Cyrillic -> Latin and Latin -> Cyrillic transliteration;
//!   * [`cycle_case`]: lower -> UPPER -> Title Case -> lower.

use crate::keymap::{strokes_for, Layout};

// ---------------------------------------------------------------------------------------
// Layout conversion
// ---------------------------------------------------------------------------------------

fn is_latin(c: char) -> bool {
    c.is_ascii_alphabetic()
}

fn is_cyrillic(c: char) -> bool {
    ('\u{0400}'..='\u{04FF}').contains(&c)
}

/// Map one character from `from` to `to` through its physical key. Characters that have no
/// key in `from` (digits typed on the keypad, emoji, `é`, tabs ...) are left as they are.
fn map_char(c: char, from: Layout, to: Layout) -> char {
    match strokes_for(c.encode_utf8(&mut [0; 4]), from) {
        Some(strokes) if strokes.len() == 1 => strokes[0].ch(to),
        _ => c,
    }
}

/// Which way should `text` be converted when it was typed on `current`?
///
/// Normally from `current` to the other layout. But text that is *only* Latin while the
/// active layout is RU (or only Cyrillic while it is EN) was obviously typed on the other
/// layout, so the direction flips: the user selected old text and pressed the hotkey.
pub fn direction(text: &str, current: Layout) -> (Layout, Layout) {
    let latin = text.chars().any(is_latin);
    let cyrillic = text.chars().any(is_cyrillic);
    let from = match (latin, cyrillic) {
        (true, false) => Layout::En,
        (false, true) => Layout::Ru,
        _ => current,
    };
    (from, from.other())
}

/// Retype `text` on the other layout. Returns the new text and the layout it now reads in
/// (the layout the Windows layer should activate).
pub fn convert_layout(text: &str, current: Layout) -> (String, Layout) {
    let (from, to) = direction(text, current);
    (text.chars().map(|c| map_char(c, from, to)).collect(), to)
}

// ---------------------------------------------------------------------------------------
// Transliteration
// ---------------------------------------------------------------------------------------

fn cyr_to_lat(c: char) -> Option<&'static str> {
    Some(match c {
        'а' => "a",
        'б' => "b",
        'в' => "v",
        'г' => "g",
        'д' => "d",
        'е' => "e",
        'ё' => "yo",
        'ж' => "zh",
        'з' => "z",
        'и' => "i",
        'й' => "y",
        'к' => "k",
        'л' => "l",
        'м' => "m",
        'н' => "n",
        'о' => "o",
        'п' => "p",
        'р' => "r",
        'с' => "s",
        'т' => "t",
        'у' => "u",
        'ф' => "f",
        'х' => "kh",
        'ц' => "ts",
        'ч' => "ch",
        'ш' => "sh",
        'щ' => "shch",
        'ъ' => "",
        'ы' => "y",
        'ь' => "",
        'э' => "e",
        'ю' => "yu",
        'я' => "ya",
        _ => return None,
    })
}

/// Latin groups, longest first, so `shch` wins over `sh` and `sh` over `s`.
const LAT_TO_CYR: [(&str, &str); 37] = [
    ("shch", "щ"),
    ("yo", "ё"),
    ("zh", "ж"),
    ("kh", "х"),
    ("ts", "ц"),
    ("ch", "ч"),
    ("sh", "ш"),
    ("yu", "ю"),
    ("ya", "я"),
    ("ye", "е"),
    ("a", "а"),
    ("b", "б"),
    ("v", "в"),
    ("g", "г"),
    ("d", "д"),
    ("e", "е"),
    ("z", "з"),
    ("i", "и"),
    ("y", "ы"),
    ("k", "к"),
    ("l", "л"),
    ("m", "м"),
    ("n", "н"),
    ("o", "о"),
    ("p", "п"),
    ("r", "р"),
    ("s", "с"),
    ("t", "т"),
    ("u", "у"),
    ("f", "ф"),
    ("h", "х"),
    ("c", "ц"),
    ("j", "дж"),
    ("w", "в"),
    ("x", "кс"),
    ("q", "к"),
    ("'", "ь"),
];

fn push_cased(out: &mut String, piece: &str, upper_initial: bool) {
    if !upper_initial {
        out.push_str(piece);
        return;
    }
    let mut it = piece.chars();
    if let Some(first) = it.next() {
        out.extend(first.to_uppercase());
        out.push_str(it.as_str());
    }
}

/// Cyrillic text becomes Latin; anything else is read as Latin and becomes Cyrillic.
/// An upper-case source letter gives an upper-case initial; unknown characters pass through.
pub fn translit(text: &str) -> String {
    if text.chars().any(is_cyrillic) {
        let mut out = String::with_capacity(text.len() * 2);
        for c in text.chars() {
            let lower: char = c.to_lowercase().next().unwrap_or(c);
            match cyr_to_lat(lower) {
                Some(piece) => push_cased(&mut out, piece, c != lower),
                None => out.push(c),
            }
        }
        return out;
    }

    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() * 2);
    let mut i = 0;
    'outer: while i < chars.len() {
        for (lat, cyr) in LAT_TO_CYR.iter() {
            let n = lat.chars().count();
            if i + n <= chars.len()
                && chars[i..i + n]
                    .iter()
                    .zip(lat.chars())
                    .all(|(a, b)| a.to_lowercase().next() == Some(b))
            {
                push_cased(&mut out, cyr, chars[i].is_uppercase());
                i += n;
                continue 'outer;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

// ---------------------------------------------------------------------------------------
// Case cycling
// ---------------------------------------------------------------------------------------

fn lower(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

fn upper(s: &str) -> String {
    s.chars().flat_map(char::to_uppercase).collect()
}

/// lower -> UPPER -> Title Case -> lower. A word starts after any character that is not a
/// letter or a digit. Text without letters comes back unchanged.
pub fn cycle_case(s: &str) -> String {
    if s == lower(s).as_str() {
        return upper(s);
    }
    if s == upper(s).as_str() {
        let mut out = String::with_capacity(s.len());
        let mut start = true;
        for c in s.chars() {
            if start {
                out.push(c);
            } else {
                out.extend(c.to_lowercase());
            }
            start = !c.is_alphanumeric();
        }
        return out;
    }
    lower(s)
}

// ---------------------------------------------------------------------------------------
// Safety predicate used by the Windows layer
// ---------------------------------------------------------------------------------------

/// Custom (non-Edit) controls may read a Tab or a line break as a command, so a selection
/// that contains control characters is never retyped there.
pub fn has_control_chars(text: &str) -> bool {
    text.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Stroke;

    // -- layout conversion ----------------------------------------------------------

    #[test]
    fn converts_between_layouts() {
        assert_eq!(convert_layout("ghbdtn", Layout::En), ("привет".to_string(), Layout::Ru));
        assert_eq!(convert_layout("руддщ", Layout::Ru), ("hello".to_string(), Layout::En));
    }

    #[test]
    fn keeps_case_digits_and_unmapped_characters() {
        assert_eq!(convert_layout("Ghbdtn 123", Layout::En).0, "Привет 123");
        assert_eq!(convert_layout("GHBDTN", Layout::En).0, "ПРИВЕТ");
        assert_eq!(convert_layout("ghbdtn é\t", Layout::En).0, "привет é\t");
    }

    #[test]
    fn converts_the_punctuation_keys() {
        // `,` `.` `;` `'` `[` `]` and the backquote are letters on the Russian layout.
        assert_eq!(convert_layout(",.;'[]`", Layout::En).0, "бюжэхъё");
        assert_eq!(convert_layout("бюжэхъё", Layout::Ru).0, ",.;'[]`");
    }

    #[test]
    fn direction_flips_when_text_is_in_the_other_script() {
        // Active layout RU, but the selected text is plain Latin: it came from the EN layout.
        assert_eq!(convert_layout("ghbdtn", Layout::Ru), ("привет".to_string(), Layout::Ru));
        // Active layout EN, but the selected text is Cyrillic.
        assert_eq!(convert_layout("руддщ", Layout::En), ("hello".to_string(), Layout::En));
        // Mixed text follows the active layout.
        assert_eq!(direction("ghbdtn привет", Layout::En), (Layout::En, Layout::Ru));
        assert_eq!(direction("ghbdtn привет", Layout::Ru), (Layout::Ru, Layout::En));
        // No letters at all: the active layout decides.
        assert_eq!(direction("123 -", Layout::Ru), (Layout::Ru, Layout::En));
    }

    #[test]
    fn layout_conversion_round_trips_for_every_key() {
        // Every physical key, shifted or not: EN -> RU -> EN gives the original character.
        // A failure here means two keys produce the same character in one layout.
        for scan in 0x02u8..=0x35 {
            for shift in [false, true] {
                let s = Stroke::new(scan, shift, false);
                let en = s.ch(Layout::En);
                let ru = s.ch(Layout::Ru);
                if en == '\u{FFFD}' {
                    continue;
                }
                let there = convert_layout(&en.to_string(), Layout::En).0;
                assert_eq!(there.chars().next(), Some(ru), "EN {en:?} (scan {scan:#x}, shift {shift})");
                let back = convert_layout(&ru.to_string(), Layout::Ru).0;
                assert_eq!(back.chars().next(), Some(en), "RU {ru:?} (scan {scan:#x}, shift {shift})");
            }
        }
    }

    // -- transliteration ------------------------------------------------------------

    #[test]
    fn translit_cyrillic_to_latin() {
        assert_eq!(translit("привет"), "privet");
        assert_eq!(translit("Щука"), "Shchuka");
        assert_eq!(translit("Ёлка"), "Yolka");
        assert_eq!(translit("объём"), "obyom");
        assert_eq!(translit("Привет, мир! 42"), "Privet, mir! 42");
        assert_eq!(translit("ЮЛЯ"), "YuLYa"); // initial of each replacement is capital
    }

    #[test]
    fn translit_latin_to_cyrillic() {
        assert_eq!(translit("privet"), "привет");
        assert_eq!(translit("Shchuka"), "Щука");
        assert_eq!(translit("zhizn"), "жизн");
        assert_eq!(translit("kharkov"), "харков");
        assert_eq!(translit("Yuliya"), "Юлия");
    }

    #[test]
    fn translit_longest_group_wins() {
        assert_eq!(translit("shch"), "щ");
        assert_eq!(translit("sh"), "ш");
        assert_eq!(translit("s h"), "с х");
        assert_eq!(translit("tsar"), "цар");
        assert_eq!(translit("Jazz"), "Джазз");
    }

    #[test]
    fn translit_uppercase_initial_and_passthrough() {
        assert_eq!(translit("Zhuk"), "Жук");
        assert_eq!(translit("Xerox 7!"), "Ксерокс 7!");
        assert_eq!(translit("a'b"), "аьб");
        assert_eq!(translit(""), "");
        assert_eq!(translit("123 -+"), "123 -+");
    }

    // -- case cycling ---------------------------------------------------------------

    #[test]
    fn cycle_case_goes_lower_upper_title_lower() {
        let a = "hello world";
        let b = cycle_case(a);
        assert_eq!(b, "HELLO WORLD");
        let c = cycle_case(&b);
        assert_eq!(c, "Hello World");
        let d = cycle_case(&c);
        assert_eq!(d, "hello world");
        assert_eq!(cycle_case(&d), "HELLO WORLD");
    }

    #[test]
    fn cycle_case_handles_cyrillic_and_word_starts() {
        assert_eq!(cycle_case("привет мир"), "ПРИВЕТ МИР");
        assert_eq!(cycle_case("ПРИВЕТ МИР"), "Привет Мир");
        assert_eq!(cycle_case("Привет Мир"), "привет мир");
        // A word starts after any non letter-or-digit: hyphen, dot, apostrophe ...
        assert_eq!(cycle_case("ANNA-MARIA O'NEIL"), "Anna-Maria O'Neil");
        assert_eq!(cycle_case("v1.2 RELEASE"), "v1.2 release");
    }

    #[test]
    fn cycle_case_leaves_text_without_letters_alone() {
        assert_eq!(cycle_case("123 - 456"), "123 - 456");
        assert_eq!(cycle_case(""), "");
    }

    #[test]
    fn control_character_predicate() {
        assert!(has_control_chars("a\tb"));
        assert!(has_control_chars("line\r\nbreak"));
        assert!(!has_control_chars("plain text, привет"));
    }
}
