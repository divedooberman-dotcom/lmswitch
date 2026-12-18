//! lmswitch – offline EN↔RU keyboard-layout auto-switching with two tiny int8 char-level LMs.
//!
//! The library holds everything that is *not* the Windows hook, so it can be unit-tested
//! anywhere: key tables, word buffer, the int8 inference engine, the switch decision,
//! config, the exceptions list and the `Core` state machine that ties them together.

pub mod config;
pub mod core;
pub mod decision;
pub mod exceptions;
pub mod hotkey;
pub mod keymap;
pub mod loader;
pub mod model;
pub mod selftest;
pub mod texttools;
pub mod token;
pub mod wordbuf;

#[cfg(windows)]
pub mod win;

/// The trained models baked into the executable (empty if `models/*.bin` did not exist when
/// the crate was built; the daemon then loads them from disk).
pub mod embedded {
    #[cfg(has_models)]
    pub static EN: &[u8] = include_bytes!("../../models/en.bin");
    #[cfg(has_models)]
    pub static RU: &[u8] = include_bytes!("../../models/ru.bin");
    #[cfg(not(has_models))]
    pub static EN: &[u8] = &[];
    #[cfg(not(has_models))]
    pub static RU: &[u8] = &[];

    pub fn available() -> bool {
        !EN.is_empty() && !RU.is_empty()
    }
}
