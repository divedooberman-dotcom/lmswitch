//! Turns raw key events into word-buffer operations, and holds the buffer.
//!
//! This module is deliberately free of any Windows API: the hook feeds it plain numbers
//! (`vk`, `scan`, modifier flags) so every rule can be unit-tested on any machine.

use crate::keymap::{digit_scan, key_def, Layout, Stroke};

// Virtual-key codes we care about (values are the stable Win32 ones).
pub const VK_BACK: u32 = 0x08;
pub const VK_TAB: u32 = 0x09;
pub const VK_RETURN: u32 = 0x0D;
pub const VK_SHIFT: u32 = 0x10;
pub const VK_CONTROL: u32 = 0x11;
pub const VK_MENU: u32 = 0x12;
pub const VK_PAUSE: u32 = 0x13;
pub const VK_CAPITAL: u32 = 0x14;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_SPACE: u32 = 0x20;
pub const VK_PRIOR: u32 = 0x21;
pub const VK_NEXT: u32 = 0x22;
pub const VK_END: u32 = 0x23;
pub const VK_HOME: u32 = 0x24;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;
pub const VK_INSERT: u32 = 0x2D;
pub const VK_DELETE: u32 = 0x2E;
pub const VK_LWIN: u32 = 0x5B;
pub const VK_RWIN: u32 = 0x5C;
pub const VK_NUMPAD0: u32 = 0x60;
pub const VK_NUMPAD9: u32 = 0x69;
pub const VK_F1: u32 = 0x70;
pub const VK_F24: u32 = 0x87;
pub const VK_NUMLOCK: u32 = 0x90;
pub const VK_SCROLL: u32 = 0x91;
pub const VK_LSHIFT: u32 = 0xA0;
pub const VK_RSHIFT: u32 = 0xA1;
pub const VK_LCONTROL: u32 = 0xA2;
pub const VK_RCONTROL: u32 = 0xA3;
pub const VK_LMENU: u32 = 0xA4;
pub const VK_RMENU: u32 = 0xA5;
/// `SendInput(KEYEVENTF_UNICODE)` packets – never a physical key.
pub const VK_PACKET: u32 = 0xE7;

/// Modifier state at the moment of a key-down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub win: bool,
    pub caps: bool,
}

/// What a key-down means for the word buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// Not relevant (bare Shift, Caps Lock, NumLock, media keys ...). Buffer untouched.
    Ignore,
    /// A printable physical key: append it.
    Text(Stroke),
    /// Backspace: drop the last stroke.
    Backspace,
    /// Space: the word is complete – evaluate it.
    Space,
    /// Enter: the word is complete, but it is also a commit/submit key.
    Enter,
    /// Cursor moved / shortcut pressed / focus changed: the buffer no longer describes
    /// what is on screen left of the caret. Forget it.
    Reset,
}

/// Classify one key-down. `scan` is the hardware scancode (`KBDLLHOOKSTRUCT::scanCode`),
/// `extended` is the `LLKHF_EXTENDED` bit.
pub fn classify(vk: u32, scan: u32, extended: bool, m: Mods) -> KeyAction {
    match vk {
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CAPITAL | VK_NUMLOCK | VK_SCROLL | VK_PACKET => {
            return KeyAction::Ignore
        }
        // Ctrl / Alt / Win going down is the start of a shortcut (or a layout-switch chord
        // such as Ctrl+Shift or Alt+Shift): the word on screen is about to change meaning.
        VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU | VK_LWIN
        | VK_RWIN => return KeyAction::Reset,
        _ => {}
    }
    if m.ctrl || m.alt || m.win {
        // Ctrl+<anything>, Alt+<anything>, Win+<anything>, AltGr (= Ctrl+Alt). Shift is excluded.
        return KeyAction::Reset;
    }
    match vk {
        VK_BACK => KeyAction::Backspace,
        VK_SPACE => KeyAction::Space,
        VK_RETURN => KeyAction::Enter,
        VK_TAB | VK_ESCAPE | VK_PRIOR | VK_NEXT | VK_END | VK_HOME | VK_LEFT | VK_UP
        | VK_RIGHT | VK_DOWN | VK_INSERT | VK_DELETE => KeyAction::Reset,
        VK_F1..=VK_F24 => KeyAction::Reset,
        VK_NUMPAD0..=VK_NUMPAD9 => {
            let d = (vk - VK_NUMPAD0) as u8;
            KeyAction::Text(Stroke::new(digit_scan(d), false, m.caps))
        }
        // Numpad operators, media keys etc.: if it is not one of our typing keys, it can
        // still have moved the caret or inserted something we cannot see.
        _ => {
            if !extended && scan < 0x80 && key_def(scan as u8).is_some() {
                KeyAction::Text(Stroke::new(scan as u8, m.shift, m.caps))
            } else if vk >= 0x60 {
                KeyAction::Reset
            } else {
                KeyAction::Ignore
            }
        }
    }
}

/// What ended a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ender {
    Space,
    Enter,
}

/// Result of feeding one action to the buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
    Nothing,
    /// A word was completed. The buffer has already been cleared.
    Word { strokes: Vec<Stroke>, ender: Ender },
}

/// Longest token we ever try to judge; anything longer is a paste, a path or a hash.
pub const MAX_WORD: usize = 40;

#[derive(Debug, Default)]
pub struct WordBuffer {
    strokes: Vec<Stroke>,
    overflow: bool,
    /// (window handle, layout) the current word was started in.
    context: Option<(usize, Layout)>,
}

impl WordBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn strokes(&self) -> &[Stroke] {
        &self.strokes
    }

    pub fn len(&self) -> usize {
        self.strokes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.strokes.is_empty()
    }

    pub fn reset(&mut self) {
        self.strokes.clear();
        self.overflow = false;
    }

    /// Call before applying every key with the foreground window and the layout in force.
    /// A change of either means the word on screen is not the word in the buffer.
    pub fn sync_context(&mut self, window: usize, layout: Layout) {
        if self.context != Some((window, layout)) {
            self.reset();
            self.context = Some((window, layout));
        }
    }

    /// The layout changed *because we changed it* (conversion): keep the buffered keystrokes,
    /// they are still the physical keys left of the caret.
    pub fn rebind_layout(&mut self, layout: Layout) {
        if let Some((window, _)) = self.context {
            self.context = Some((window, layout));
        }
    }

    pub fn apply(&mut self, action: KeyAction) -> Applied {
        match action {
            KeyAction::Ignore => Applied::Nothing,
            KeyAction::Reset => {
                self.reset();
                Applied::Nothing
            }
            KeyAction::Text(s) => {
                if self.strokes.len() >= MAX_WORD {
                    self.overflow = true;
                } else {
                    self.strokes.push(s);
                }
                Applied::Nothing
            }
            KeyAction::Backspace => {
                self.strokes.pop();
                if self.strokes.is_empty() {
                    self.overflow = false;
                }
                Applied::Nothing
            }
            KeyAction::Space | KeyAction::Enter => {
                let ender = if action == KeyAction::Space { Ender::Space } else { Ender::Enter };
                let overflow = self.overflow;
                let strokes = std::mem::take(&mut self.strokes);
                self.overflow = false;
                if overflow || strokes.is_empty() {
                    Applied::Nothing
                } else {
                    Applied::Word { strokes, ender }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::{map, strokes_for};

    fn key(vk: u32, scan: u32) -> KeyAction {
        classify(vk, scan, false, Mods::default())
    }

    fn text(action: KeyAction) -> Stroke {
        match action {
            KeyAction::Text(s) => s,
            other => panic!("expected Text, got {other:?}"),
        }
    }

    #[test]
    fn letters_become_text_with_shift_and_caps() {
        let m = Mods { shift: true, caps: true, ..Mods::default() };
        let s = text(classify(0x41, 0x1E, false, m));
        assert_eq!(s, Stroke::new(0x1E, true, true));
        // no Ctrl/Alt/Win -> text
        assert_eq!(text(key(0x51, 0x10)), Stroke::new(0x10, false, false));
    }

    #[test]
    fn modifier_only_keys_do_not_touch_the_buffer_except_ctrl_alt_win() {
        for vk in [VK_SHIFT, VK_LSHIFT, VK_RSHIFT, VK_CAPITAL, VK_NUMLOCK] {
            assert_eq!(key(vk, 0), KeyAction::Ignore, "vk {vk:#x}");
        }
        for vk in [VK_CONTROL, VK_LCONTROL, VK_RMENU, VK_MENU, VK_LWIN, VK_RWIN] {
            assert_eq!(key(vk, 0), KeyAction::Reset, "vk {vk:#x}");
        }
        assert_eq!(key(VK_PACKET, 0), KeyAction::Ignore);
    }

    #[test]
    fn shortcuts_reset_but_shift_does_not() {
        for m in [
            Mods { ctrl: true, ..Mods::default() },
            Mods { alt: true, ..Mods::default() },
            Mods { win: true, ..Mods::default() },
            Mods { ctrl: true, alt: true, ..Mods::default() }, // AltGr
        ] {
            assert_eq!(classify(0x43, 0x2E, false, m), KeyAction::Reset);
            assert_eq!(classify(VK_BACK, 0x0E, false, m), KeyAction::Reset); // Ctrl+Backspace
        }
        let shift = Mods { shift: true, ..Mods::default() };
        assert!(matches!(classify(0x43, 0x2E, false, shift), KeyAction::Text(_)));
        assert_eq!(classify(VK_BACK, 0x0E, false, shift), KeyAction::Backspace);
    }

    #[test]
    fn navigation_and_editing_keys_reset() {
        for vk in [
            VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN, VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_DELETE,
            VK_INSERT, VK_TAB, VK_ESCAPE, VK_F1, VK_F24,
        ] {
            assert_eq!(key(vk, 0), KeyAction::Reset, "vk {vk:#x}");
        }
    }

    #[test]
    fn space_enter_backspace() {
        assert_eq!(key(VK_SPACE, 0x39), KeyAction::Space);
        assert_eq!(key(VK_RETURN, 0x1C), KeyAction::Enter);
        assert_eq!(key(VK_BACK, 0x0E), KeyAction::Backspace);
    }

    #[test]
    fn numpad_digits_are_digits_other_numpad_keys_reset() {
        let s = text(key(VK_NUMPAD0 + 7, 0x47));
        assert_eq!(map(&[s], Layout::En), "7");
        let zero = text(key(VK_NUMPAD0, 0x52));
        assert_eq!(map(&[zero], Layout::Ru), "0");
        assert_eq!(key(0x6B, 0x4E), KeyAction::Reset); // numpad +
        // extended scancode 0x35 is numpad `/`, not the main-block `/` key.
        assert_eq!(classify(0x6F, 0x35, true, Mods::default()), KeyAction::Reset);
    }

    fn feed(buf: &mut WordBuffer, text: &str) {
        for s in strokes_for(text, Layout::En).unwrap() {
            buf.apply(KeyAction::Text(s));
        }
    }

    #[test]
    fn space_returns_the_word_and_clears() {
        let mut b = WordBuffer::new();
        feed(&mut b, "ghbdtn");
        match b.apply(KeyAction::Space) {
            Applied::Word { strokes, ender } => {
                assert_eq!(ender, Ender::Space);
                assert_eq!(map(&strokes, Layout::Ru), "привет");
            }
            other => panic!("{other:?}"),
        }
        assert!(b.is_empty());
        assert_eq!(b.apply(KeyAction::Space), Applied::Nothing); // double space: nothing to judge
    }

    #[test]
    fn backspace_pops_and_reset_forgets() {
        let mut b = WordBuffer::new();
        feed(&mut b, "ghbx");
        b.apply(KeyAction::Backspace);
        feed(&mut b, "dtn");
        let Applied::Word { strokes, .. } = b.apply(KeyAction::Space) else { panic!() };
        assert_eq!(map(&strokes, Layout::Ru), "привет");

        feed(&mut b, "abc");
        b.apply(KeyAction::Reset); // e.g. arrow key
        assert_eq!(b.apply(KeyAction::Space), Applied::Nothing);
        b.apply(KeyAction::Backspace); // backspace on an empty buffer is harmless
        assert!(b.is_empty());
    }

    #[test]
    fn enter_ends_a_word_too() {
        let mut b = WordBuffer::new();
        feed(&mut b, "abc");
        assert!(matches!(b.apply(KeyAction::Enter), Applied::Word { ender: Ender::Enter, .. }));
    }

    #[test]
    fn overflowing_words_are_discarded_not_truncated() {
        let mut b = WordBuffer::new();
        feed(&mut b, &"a".repeat(MAX_WORD + 10));
        assert_eq!(b.len(), MAX_WORD);
        assert_eq!(b.apply(KeyAction::Space), Applied::Nothing);
        assert!(b.is_empty());
        // and the buffer works normally afterwards
        feed(&mut b, "abc");
        assert!(matches!(b.apply(KeyAction::Space), Applied::Word { .. }));
    }

    #[test]
    fn window_or_layout_change_resets() {
        let mut b = WordBuffer::new();
        b.sync_context(1, Layout::En);
        feed(&mut b, "abc");
        b.sync_context(1, Layout::En);
        assert_eq!(b.len(), 3); // same context: keep
        b.sync_context(2, Layout::En); // focus moved to another window
        assert!(b.is_empty());
        feed(&mut b, "abc");
        b.sync_context(2, Layout::Ru); // layout flipped mid-word
        assert!(b.is_empty());
    }
}
