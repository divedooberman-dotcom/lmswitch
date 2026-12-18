//! The clipboard, handled the careful way.
//!
//! The selection hotkeys have to borrow the clipboard (Ctrl+C to read the selection), and the
//! user's clipboard may hold an image or a list of files. So before touching it we copy
//! *every* format; afterwards we put it back, but only if nobody else has written to it in
//! the meantime. If any format cannot be preserved we say so and the caller does nothing.
//!
//! Nothing here keeps text anywhere but in memory.

use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{DeleteEnhMetaFile, GetEnhMetaFileBits, SetEnhMetaFileBits, HENHMETAFILE};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardFormatNameW, GetClipboardOwner,
    GetClipboardSequenceNumber, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

const CF_TEXT: u32 = 1;
const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_OEMTEXT: u32 = 7;
const CF_DIB: u32 = 8;
const CF_PALETTE: u32 = 9;
const CF_DIBV5: u32 = 17;
const CF_ENHMETAFILE: u32 = 14;
pub const CF_UNICODETEXT: u32 = 13;

/// Refuse to preserve more than this; copying hundreds of MB on a hotkey is worse than saying no.
const MAX_BACKUP: usize = 64 * 1024 * 1024;

pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Process id of whoever currently owns the clipboard (0 = nobody / unknown).
pub fn owner_pid() -> u32 {
    unsafe {
        let Ok(owner) = GetClipboardOwner() else { return 0 };
        if owner.0.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(owner, Some(&mut pid));
        pid
    }
}

struct Open;

impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// `OpenClipboard` fails while another program has it open; a few quick retries cover that.
fn open(owner: HWND) -> Option<Open> {
    for _ in 0..8 {
        if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
            return Some(Open);
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    None
}

unsafe fn global_bytes(h: HGLOBAL) -> Option<Vec<u8>> {
    let size = GlobalSize(h);
    let p = GlobalLock(h);
    if p.is_null() {
        return None;
    }
    let v = std::slice::from_raw_parts(p.cast::<u8>(), size).to_vec();
    let _ = GlobalUnlock(h);
    Some(v)
}

unsafe fn global_from(bytes: &[u8]) -> Option<HGLOBAL> {
    let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).ok()?;
    let p = GlobalLock(h);
    if p.is_null() {
        let _ = GlobalFree(Some(h));
        return None;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.cast::<u8>(), bytes.len());
    let _ = GlobalUnlock(h);
    Some(h)
}

/// The text on the clipboard, if any.
pub fn read_text(owner: HWND) -> Option<String> {
    let _open = open(owner)?;
    unsafe {
        let h = GetClipboardData(CF_UNICODETEXT).ok()?;
        let bytes = global_bytes(HGLOBAL(h.0))?;
        let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
        Some(String::from_utf16_lossy(&units))
    }
}

/// Replace the clipboard contents with just this text.
pub fn set_text(owner: HWND, text: &str) -> bool {
    let Some(_open) = open(owner) else { return false };
    let mut bytes: Vec<u8> = text.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect();
    bytes.shrink_to_fit();
    unsafe {
        if EmptyClipboard().is_err() {
            return false;
        }
        let Some(h) = global_from(&bytes) else { return false };
        if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(h.0))).is_err() {
            let _ = GlobalFree(Some(h));
            return false;
        }
    }
    true
}

/// A full copy of the clipboard, in the order the program that owned it placed the formats
/// (that order is its order of preference, and some readers take the first format they like).
#[derive(Debug, PartialEq, Eq)]
pub struct Saved {
    items: Vec<(u32, Vec<u8>)>,
}

impl Saved {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Formats whose data is not a plain memory block (GDI handles, owner-drawn, app-defined
/// handles) and that we cannot copy faithfully, so their presence means "do not touch".
/// (An enhanced metafile *can* be copied: it goes through `GetEnhMetaFileBits`.)
fn handle_format(f: u32) -> bool {
    matches!(f, CF_BITMAP | CF_METAFILEPICT | CF_PALETTE) || (0x80..=0x8F).contains(&f) || (0x200..=0x3FF).contains(&f)
}

/// Human name of a format for the debug line (never any clipboard content).
fn describe(f: u32) -> String {
    let std = match f {
        CF_BITMAP => "CF_BITMAP",
        CF_METAFILEPICT => "CF_METAFILEPICT",
        CF_PALETTE => "CF_PALETTE",
        CF_ENHMETAFILE => "CF_ENHMETAFILE",
        _ => "",
    };
    if !std.is_empty() {
        return std.to_string();
    }
    if f >= 0xC000 {
        let mut buf = [0u16; 128];
        let n = unsafe { GetClipboardFormatNameW(f, &mut buf) };
        if n > 0 {
            return format!("\"{}\"", String::from_utf16_lossy(&buf[..n as usize]));
        }
    }
    format!("{f:#x}")
}

unsafe fn enhmetafile_bytes(h: HANDLE) -> Option<Vec<u8>> {
    let emf = HENHMETAFILE(h.0);
    let size = GetEnhMetaFileBits(emf, None);
    if size == 0 {
        return None;
    }
    let mut v = vec![0u8; size as usize];
    (GetEnhMetaFileBits(emf, Some(&mut v)) == size).then_some(v)
}

/// Copy every format. `Err` = something could not be preserved: leave the clipboard alone.
/// The whole format list is judged *before* any data is requested, so a heavy delayed render
/// (an Excel range) is never started only to be thrown away when a later format turns out
/// to be unsupported.
pub fn capture(owner: HWND) -> Result<Saved, String> {
    let _open = open(owner).ok_or("the clipboard is busy")?;
    unsafe {
        let mut formats = Vec::new();
        let mut f = EnumClipboardFormats(0);
        while f != 0 {
            formats.push(f);
            f = EnumClipboardFormats(f);
        }
        let has = |x: u32| formats.contains(&x);
        let mut wanted = Vec::new();
        for &f in &formats {
            // Windows re-creates these from their sources when we set those.
            let synthesized = (matches!(f, CF_TEXT | CF_OEMTEXT) && has(CF_UNICODETEXT))
                || (matches!(f, CF_BITMAP | CF_PALETTE) && (has(CF_DIB) || has(CF_DIBV5)))
                || (f == CF_METAFILEPICT && has(CF_ENHMETAFILE));
            if synthesized {
                continue;
            }
            if handle_format(f) {
                return Err(format!("clipboard format {} cannot be preserved", describe(f)));
            }
            wanted.push(f);
        }
        let mut items = Vec::new();
        let mut total = 0usize;
        for f in wanted {
            let h = GetClipboardData(f).map_err(|_| format!("clipboard format {} cannot be read", describe(f)))?;
            let bytes = if f == CF_ENHMETAFILE { enhmetafile_bytes(h) } else { global_bytes(HGLOBAL(h.0)) }
                .ok_or_else(|| format!("clipboard format {} cannot be read", describe(f)))?;
            total += bytes.len();
            if total > MAX_BACKUP {
                return Err("the clipboard is too large to preserve".to_string());
            }
            items.push((f, bytes));
        }
        Ok(Saved { items })
    }
}

/// Put a saved clipboard back. Returns false if it could not be completed.
pub fn restore(owner: HWND, saved: &Saved) -> bool {
    let Some(_open) = open(owner) else { return false };
    unsafe {
        if EmptyClipboard().is_err() {
            return false;
        }
        let mut ok = true;
        for (f, bytes) in &saved.items {
            if *f == CF_ENHMETAFILE {
                let emf = SetEnhMetaFileBits(bytes);
                if emf.is_invalid() {
                    ok = false;
                } else if SetClipboardData(*f, Some(HANDLE(emf.0))).is_err() {
                    let _ = DeleteEnhMetaFile(Some(emf));
                    ok = false;
                }
                continue;
            }
            let Some(h) = global_from(bytes) else {
                ok = false;
                continue;
            };
            if SetClipboardData(*f, Some(HANDLE(h.0))).is_err() {
                let _ = GlobalFree(Some(h));
                ok = false;
            }
        }
        ok
    }
}
