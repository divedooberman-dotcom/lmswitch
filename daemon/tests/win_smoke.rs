//! Read-only smoke tests of the Win32 helpers. They query the system but never install a hook
//! and never inject a keystroke, so they are safe to run while you are typing elsewhere.
#![cfg(windows)]

use lmswitch::win::icon::Badge;
use lmswitch::win::{clip, icon, send};
use windows::Win32::Foundation::HWND;

#[test]
fn tray_icons_can_be_drawn() {
    for badge in [Badge::Arrows, Badge::En, Badge::Ru] {
        assert!(icon::make(0x2D6FD6, badge).is_some(), "blue {badge:?}");
        assert!(icon::make(0x808080, badge).is_some(), "grey {badge:?}");
    }
}

/// Backing up the clipboard only reads it: the sequence number (which counts every write by
/// anybody) must not move, and nothing is restored or written here, so a test run can never
/// clobber what the user copied.
#[test]
fn clipboard_backup_is_read_only() {
    let before = clip::sequence();
    match clip::capture(HWND::default()) {
        Ok(saved) => eprintln!("clipboard backed up ({} format(s), empty={})", saved.is_empty() as u8, saved.is_empty()),
        Err(e) => eprintln!("clipboard not preserved (fine, the daemon would do nothing): {e}"),
    }
    assert_eq!(clip::sequence(), before, "capturing must not write to the clipboard");
}

/// The one test that writes to the real clipboard: it backs it up, puts a marker text on it, reads
/// the marker back, restores, and checks that the restored clipboard equals the backup.
/// Skipped by default; run with `cargo test --test win_smoke -- --ignored`. It is skipped
/// (not failed) when the current clipboard holds something the daemon would also refuse to touch.
#[test]
#[ignore = "briefly replaces the real clipboard and puts it back"]
fn clipboard_round_trip_restores_every_format() {
    let owner = HWND::default();
    let Ok(before) = clip::capture(owner) else {
        eprintln!("SKIPPED: the current clipboard cannot be preserved");
        return;
    };
    assert!(clip::set_text(owner, "lmswitch-marker-\u{43f}\u{440}\u{438}\u{432}\u{435}\u{442}"), "set_text");
    let read = clip::read_text(owner);
    let restored = (0..3).any(|_| clip::restore(owner, &before));
    assert_eq!(read.as_deref(), Some("lmswitch-marker-привет"));
    assert!(restored, "restore reported failure");
    let after = clip::capture(owner).expect("recapture");
    assert!(after == before, "the clipboard differs after the restore");
}

#[test]
fn process_info_reports_own_exe_and_injectable() {
    let info = send::proc_info(std::process::id());
    assert!(info.name.to_ascii_lowercase().starts_with("win_smoke"), "exe name was {:?}", info.name);
    assert!(info.injectable, "we can always inject into ourselves");
}

/// UIPI guard: a SYSTEM/elevated process must be reported as not injectable, so the daemon
/// leaves it alone instead of swallowing Space and then failing to type into it.
#[test]
fn elevated_processes_are_not_injectable() {
    let out = std::process::Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq winlogon.exe", "/FO", "CSV", "/NH"])
        .output();
    let Ok(out) = out else { return };
    let text = String::from_utf8_lossy(&out.stdout);
    let pid = text.split('"').nth(3).and_then(|s| s.parse::<u32>().ok());
    let Some(pid) = pid else {
        eprintln!("SKIPPED: winlogon.exe not listed");
        return;
    };
    let info = send::proc_info(pid);
    eprintln!("winlogon.exe pid {pid}: name={:?} injectable={}", info.name, info.injectable);
    assert!(!info.injectable, "winlogon.exe runs as SYSTEM; we must not try to type into it");
}

#[test]
fn system_queries_do_not_crash() {
    let (en, ru) = send::installed_layouts();
    eprintln!("installed layouts: EN={:?} RU={:?}", en.map(|h| h.0), ru.map(|h| h.0));
    let _ = send::current_mods();
    let f = send::focus();
    eprintln!("focus window found: {}", f.is_some());
    if let Some(f) = f {
        let _ = send::layout_of_thread(f.tid);
    }
}

#[test]
fn integrity_levels_decide_injectability() {
    // UIPI rule: never inject into a window whose integrity level is above ours.
    const LOW: u32 = 0x1000;
    const MEDIUM: u32 = 0x2000;
    const HIGH: u32 = 0x3000;
    const SYSTEM: u32 = 0x4000;
    assert!(send::can_inject_into(MEDIUM, MEDIUM));
    assert!(send::can_inject_into(MEDIUM, LOW));
    assert!(!send::can_inject_into(MEDIUM, HIGH)); // an "Run as administrator" window
    assert!(!send::can_inject_into(MEDIUM, SYSTEM));
    assert!(send::can_inject_into(HIGH, MEDIUM)); // an elevated lmswitch may type into anything below it
    assert!(send::can_inject_into(HIGH, HIGH));
    // this test process's own level is readable and plausible (medium normally, high if run elevated)
    let own = send::own_integrity();
    assert!((LOW..=SYSTEM).contains(&own), "own integrity {own:#x}");
}

/// Opt-in: plays the chime out loud (0.2 s) and checks that Windows accepted it.
/// `cargo test --test win_smoke -- --ignored chime --nocapture`
#[test]
#[ignore = "makes a sound"]
fn chime_is_accepted_by_the_audio_device() {
    use windows::core::PCWSTR;
    use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
    let wav = lmswitch::win::sound::chime_wav();
    let ok = unsafe { PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_SYNC | SND_NODEFAULT) };
    eprintln!("PlaySoundW(sync) returned {}", ok.as_bool());
    assert!(ok.as_bool(), "Windows refused to play the chime: no usable default playback device?");
}
