//! Physical-key ↔ character tables for US-QWERTY and Russian ЙЦУКЕН.
//!
//! Everything is keyed on the key's **PS/2 set-1 scancode**, i.e. on the *physical* key.
//! A virtual-key code or `ToUnicode` result would depend on whichever layout happens to be
//! active, which is exactly the thing we are trying to second-guess.
//!
//! `daemon/tests/keymap_golden.rs` checks this table against `keymap.tsv`, the file the
//! Python training code reads. Change one, and that test tells you to change the other.

use std::fmt;

/// The two keyboard layouts the switcher moves between.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Layout {
    En,
    Ru,
}

impl Layout {
    pub fn other(self) -> Layout {
        match self {
            Layout::En => Layout::Ru,
            Layout::Ru => Layout::En,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Layout::En => "EN",
            Layout::Ru => "RU",
        }
    }

    /// Windows language id (low word of an HKL). Any English variant (en-US 0x0409,
    /// en-GB 0x0809, en-AE 0x3809 ...) counts as `En`; `0x0419` is `Ru`.
    pub fn from_langid(langid: u16) -> Option<Layout> {
        match langid & 0x03ff {
            0x09 => Some(Layout::En),
            0x19 => Some(Layout::Ru),
            _ => None,
        }
    }
}

impl fmt::Display for Layout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One physical key: its scancode and what it produces (unshifted, shifted) in each layout.
#[derive(Clone, Copy, Debug)]
pub struct KeyDef {
    pub scan: u8,
    pub en: [char; 2],
    pub ru: [char; 2],
}

const fn k(scan: u8, en: [char; 2], ru: [char; 2]) -> KeyDef {
    KeyDef { scan, en, ru }
}

/// The main typing block of a US keyboard (48 keys).
pub const KEYS: [KeyDef; 47] = [
    // number row
    k(0x29, ['`', '~'], ['ё', 'Ё']),
    k(0x02, ['1', '!'], ['1', '!']),
    k(0x03, ['2', '@'], ['2', '"']),
    k(0x04, ['3', '#'], ['3', '№']),
    k(0x05, ['4', '$'], ['4', ';']),
    k(0x06, ['5', '%'], ['5', '%']),
    k(0x07, ['6', '^'], ['6', ':']),
    k(0x08, ['7', '&'], ['7', '?']),
    k(0x09, ['8', '*'], ['8', '*']),
    k(0x0A, ['9', '('], ['9', '(']),
    k(0x0B, ['0', ')'], ['0', ')']),
    k(0x0C, ['-', '_'], ['-', '_']),
    k(0x0D, ['=', '+'], ['=', '+']),
    // QWERTY row
    k(0x10, ['q', 'Q'], ['й', 'Й']),
    k(0x11, ['w', 'W'], ['ц', 'Ц']),
    k(0x12, ['e', 'E'], ['у', 'У']),
    k(0x13, ['r', 'R'], ['к', 'К']),
    k(0x14, ['t', 'T'], ['е', 'Е']),
    k(0x15, ['y', 'Y'], ['н', 'Н']),
    k(0x16, ['u', 'U'], ['г', 'Г']),
    k(0x17, ['i', 'I'], ['ш', 'Ш']),
    k(0x18, ['o', 'O'], ['щ', 'Щ']),
    k(0x19, ['p', 'P'], ['з', 'З']),
    k(0x1A, ['[', '{'], ['х', 'Х']),
    k(0x1B, [']', '}'], ['ъ', 'Ъ']),
    k(0x2B, ['\\', '|'], ['\\', '/']),
    // home row
    k(0x1E, ['a', 'A'], ['ф', 'Ф']),
    k(0x1F, ['s', 'S'], ['ы', 'Ы']),
    k(0x20, ['d', 'D'], ['в', 'В']),
    k(0x21, ['f', 'F'], ['а', 'А']),
    k(0x22, ['g', 'G'], ['п', 'П']),
    k(0x23, ['h', 'H'], ['р', 'Р']),
    k(0x24, ['j', 'J'], ['о', 'О']),
    k(0x25, ['k', 'K'], ['л', 'Л']),
    k(0x26, ['l', 'L'], ['д', 'Д']),
    k(0x27, [';', ':'], ['ж', 'Ж']),
    k(0x28, ['\'', '"'], ['э', 'Э']),
    // bottom row
    k(0x2C, ['z', 'Z'], ['я', 'Я']),
    k(0x2D, ['x', 'X'], ['ч', 'Ч']),
    k(0x2E, ['c', 'C'], ['с', 'С']),
    k(0x2F, ['v', 'V'], ['м', 'М']),
    k(0x30, ['b', 'B'], ['и', 'И']),
    k(0x31, ['n', 'N'], ['т', 'Т']),
    k(0x32, ['m', 'M'], ['ь', 'Ь']),
    k(0x33, [',', '<'], ['б', 'Б']),
    k(0x34, ['.', '>'], ['ю', 'Ю']),
    k(0x35, ['/', '?'], ['.', ',']),
];

/// Scancode → index into [`KEYS`], built at compile time. 0xFF = "not a typing key".
const INDEX: [u8; 128] = {
    let mut t = [0xFFu8; 128];
    let mut i = 0;
    while i < KEYS.len() {
        t[KEYS[i].scan as usize] = i as u8;
        i += 1;
    }
    t
};

/// Keys that are punctuation in EN but a *letter* in RU: `` ` `` `[` `]` `;` `'` `,` `.`
/// (ё х ъ ж э б ю). A word can legitimately contain them in either layout, so they must
/// never be treated as "symbols" when deciding whether a token looks like code.
pub const AMBIGUOUS_SCANS: [u8; 7] = [0x29, 0x1A, 0x1B, 0x27, 0x28, 0x33, 0x34];

pub fn key_def(scan: u8) -> Option<&'static KeyDef> {
    let i = *INDEX.get(scan as usize)?;
    if i == 0xFF {
        None
    } else {
        Some(&KEYS[i as usize])
    }
}

/// Scancode of the number-row key for a decimal digit (used for the numeric keypad).
pub fn digit_scan(d: u8) -> u8 {
    match d {
        0 => 0x0B,
        1..=9 => 0x01 + d,
        _ => 0x0B,
    }
}

/// How a key behaves when judging "is this token a word or a code/ID/password?".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyClass {
    /// A letter in both layouts.
    Letter,
    /// Punctuation in EN, a letter in RU (see [`AMBIGUOUS_SCANS`]).
    Ambiguous,
    /// Unshifted number row.
    Digit,
    /// Unshifted `-`. Fine inside a word, harmless at its edges.
    Hyphen,
    /// Sentence punctuation that can open or close a word in at least one layout
    /// (`/ ? ! " ; : ( )` and what Shift+2/4/6/7 produce). Harmless at the edges,
    /// a red flag in the middle.
    EdgePunct,
    /// Everything else (`= + _ \ | @ # % * ^ ...`): strong sign of code, URLs, passwords.
    Symbol,
}

/// One physical key press: which key, Shift state, and the Caps Lock state at that moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stroke {
    pub scan: u8,
    pub shift: bool,
    pub caps: bool,
}

impl Stroke {
    pub fn new(scan: u8, shift: bool, caps: bool) -> Self {
        Stroke { scan, shift, caps }
    }

    /// The character this keystroke yields under `layout`, honouring Shift and Caps Lock.
    /// Caps Lock only flips *letters of that layout*: in RU it also capitalises `х ъ ж э б ю ё`,
    /// in EN it leaves `[ ] ; ' , .` alone.
    pub fn ch(self, layout: Layout) -> char {
        let Some(def) = key_def(self.scan) else {
            return '\u{FFFD}';
        };
        let pair = match layout {
            Layout::En => def.en,
            Layout::Ru => def.ru,
        };
        let upper = self.shift ^ (self.caps && pair[0].is_alphabetic());
        pair[usize::from(upper)]
    }

    pub fn class(self) -> KeyClass {
        let Some(def) = key_def(self.scan) else {
            return KeyClass::Symbol;
        };
        if AMBIGUOUS_SCANS.contains(&self.scan) {
            return KeyClass::Ambiguous;
        }
        if def.en[0].is_alphabetic() && def.ru[0].is_alphabetic() {
            return KeyClass::Letter;
        }
        match self.scan {
            0x02..=0x0B if !self.shift => KeyClass::Digit,
            // Shift+1 `!`, Shift+2 `@`/`"`, Shift+4 `$`/`;`, Shift+6 `^`/`:`,
            // Shift+7 `&`/`?`, Shift+9 `(`, Shift+0 `)`
            0x02 | 0x03 | 0x05 | 0x07 | 0x08 | 0x0A | 0x0B => KeyClass::EdgePunct,
            0x0C if !self.shift => KeyClass::Hyphen,
            0x35 => KeyClass::EdgePunct,
            _ => KeyClass::Symbol,
        }
    }
}

/// Render a keystroke sequence as text under `layout`.
pub fn map(strokes: &[Stroke], layout: Layout) -> String {
    strokes.iter().map(|s| s.ch(layout)).collect()
}

/// Reverse lookup, used by tests and by the Python-compatible eval tooling:
/// find the strokes (Shift only, no Caps) that type `text` under `layout`.
/// Returns `None` if any character has no key in that layout.
pub fn strokes_for(text: &str, layout: Layout) -> Option<Vec<Stroke>> {
    text.chars()
        .map(|c| {
            KEYS.iter().find_map(|d| {
                let pair = match layout {
                    Layout::En => d.en,
                    Layout::Ru => d.ru,
                };
                if pair[0] == c {
                    Some(Stroke::new(d.scan, false, false))
                } else if pair[1] == c {
                    Some(Stroke::new(d.scan, true, false))
                } else {
                    None
                }
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(text: &str, layout: Layout) -> Vec<Stroke> {
        strokes_for(text, layout).expect("typable")
    }

    #[test]
    fn table_has_no_duplicate_scancodes() {
        for (i, a) in KEYS.iter().enumerate() {
            for b in &KEYS[i + 1..] {
                assert_ne!(a.scan, b.scan);
            }
        }
    }

    #[test]
    fn classic_wrong_layout_pairs() {
        // typed on an EN keyboard while meaning Russian ...
        assert_eq!(map(&st("ghbdtn", Layout::En), Layout::Ru), "привет");
        assert_eq!(map(&st("rfr", Layout::En), Layout::Ru), "как");
        assert_eq!(map(&st("ltkf", Layout::En), Layout::Ru), "дела");
        assert_eq!(map(&st("cgfcb,j", Layout::En), Layout::Ru), "спасибо");
        // ... and the reverse: typed on a RU keyboard while meaning English
        assert_eq!(map(&st("руддщ", Layout::Ru), Layout::En), "hello");
        assert_eq!(map(&st("вщслук", Layout::Ru), Layout::En), "docker");
    }

    #[test]
    fn it_terms_typed_in_the_wrong_layout() {
        assert_eq!(map(&st("docker", Layout::En), Layout::Ru), "вщслук");
        assert_eq!(map(&st("nginx", Layout::En), Layout::Ru), "тпштч");
        assert_eq!(map(&st("yaml", Layout::En), Layout::Ru), "нфьд");
        assert_eq!(map(&st("sudo", Layout::En), Layout::Ru), "ыгвщ");
    }

    #[test]
    fn ambiguous_keys_are_letters_in_russian() {
        // These Russian words start or end with a key that is punctuation in EN.
        assert_eq!(map(&st("'nj", Layout::En), Layout::Ru), "это");
        assert_eq!(map(&st("[jxe", Layout::En), Layout::Ru), "хочу");
        assert_eq!(map(&st(",skj", Layout::En), Layout::Ru), "было");
        assert_eq!(map(&st("k.,k.", Layout::En), Layout::Ru), "люблю");
        assert_eq!(map(&st(";bpym", Layout::En), Layout::Ru), "жизнь");
        assert_eq!(map(&st("`krf", Layout::En), Layout::Ru), "ёлка");
    }

    #[test]
    fn shift_produces_capitals_and_ru_punctuation() {
        let hello = [Stroke::new(0x23, true, false), Stroke::new(0x12, false, false)];
        assert_eq!(map(&hello, Layout::En), "He");
        assert_eq!(map(&hello, Layout::Ru), "Ру");
        // `/` is `.` in RU, Shift+`/` is `,` in RU and `?` in EN.
        assert_eq!(Stroke::new(0x35, false, false).ch(Layout::Ru), '.');
        assert_eq!(Stroke::new(0x35, true, false).ch(Layout::Ru), ',');
        assert_eq!(Stroke::new(0x35, true, false).ch(Layout::En), '?');
        // Shift+7 is `&` in EN and `?` in RU; Shift+2 is `@` / `"`.
        assert_eq!(Stroke::new(0x08, true, false).ch(Layout::Ru), '?');
        assert_eq!(Stroke::new(0x03, true, false).ch(Layout::Ru), '"');
    }

    #[test]
    fn caps_lock_flips_only_letters_of_that_layout() {
        // `;` key with Caps Lock: still `;` in EN, but capital Ж in RU.
        let semi = Stroke::new(0x27, false, true);
        assert_eq!(semi.ch(Layout::En), ';');
        assert_eq!(semi.ch(Layout::Ru), 'Ж');
        // Caps + Shift on a letter cancel out.
        assert_eq!(Stroke::new(0x1E, true, true).ch(Layout::En), 'a');
        assert_eq!(Stroke::new(0x1E, true, true).ch(Layout::Ru), 'ф');
        // Caps never touches digits.
        assert_eq!(Stroke::new(0x02, false, true).ch(Layout::En), '1');
    }

    #[test]
    fn classes() {
        assert_eq!(Stroke::new(0x1E, false, false).class(), KeyClass::Letter);
        for &s in &AMBIGUOUS_SCANS {
            assert_eq!(Stroke::new(s, false, false).class(), KeyClass::Ambiguous);
            assert_eq!(Stroke::new(s, true, false).class(), KeyClass::Ambiguous);
        }
        assert_eq!(Stroke::new(0x02, false, false).class(), KeyClass::Digit);
        assert_eq!(Stroke::new(0x02, true, false).class(), KeyClass::EdgePunct); // !
        assert_eq!(Stroke::new(0x0C, false, false).class(), KeyClass::Hyphen);
        assert_eq!(Stroke::new(0x0C, true, false).class(), KeyClass::Symbol); // _
        assert_eq!(Stroke::new(0x04, true, false).class(), KeyClass::Symbol); // #
        assert_eq!(Stroke::new(0x2B, false, false).class(), KeyClass::Symbol); // \
        assert_eq!(Stroke::new(0x35, false, false).class(), KeyClass::EdgePunct); // /
    }

    #[test]
    fn langid_mapping() {
        assert_eq!(Layout::from_langid(0x0409), Some(Layout::En));
        assert_eq!(Layout::from_langid(0x0809), Some(Layout::En));
        assert_eq!(Layout::from_langid(0x0419), Some(Layout::Ru));
        assert_eq!(Layout::from_langid(0x0407), None);
    }

    #[test]
    fn every_typable_char_round_trips() {
        for def in KEYS.iter() {
            for layout in [Layout::En, Layout::Ru] {
                let pair = if layout == Layout::En { def.en } else { def.ru };
                for (i, c) in pair.iter().enumerate() {
                    // a char can appear on two keys in RU (`.` at 0x35 only; `"`/`:`...) – we only
                    // require that the round trip lands on a key that *types* the same char.
                    let s = strokes_for(&c.to_string(), layout).unwrap();
                    assert_eq!(s[0].ch(layout), *c, "layout {layout} key {:#x} idx {i}", def.scan);
                }
            }
        }
    }
}
