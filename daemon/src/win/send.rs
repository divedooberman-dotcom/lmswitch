//! Thin wrappers over the Win32 calls that read the focus/layout and inject keystrokes.

use std::mem::size_of;

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, GetKeyboardLayoutList, SendInput, HKL, INPUT, INPUT_0,
    INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, PostMessageW, GUITHREADINFO,
    WM_INPUTLANGCHANGEREQUEST,
};

use crate::keymap::Layout;
use crate::wordbuf::{
    Ender, Mods, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RETURN,
    VK_RMENU, VK_RWIN, VK_SHIFT, VK_SPACE,
};

/// Tag on every keystroke *we* inject (`dwExtraInfo`); the hook also ignores anything flagged
/// `LLKHF_INJECTED`, this is belt and braces and makes our own traffic recognisable.
pub const OUR_MAGIC: usize = 0x4C4D_5357; // "LMSW"

/// Who has the keyboard right now.
#[derive(Clone, Copy, Debug)]
pub struct Focus {
    pub foreground: HWND,
    /// The control that has keyboard focus (falls back to the foreground window).
    pub focus: HWND,
    pub pid: u32,
    /// Thread whose keyboard layout counts.
    pub tid: u32,
}

pub fn focus() -> Option<Focus> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        let fg_tid = GetWindowThreadProcessId(fg, Some(&mut pid));
        if fg_tid == 0 {
            return None;
        }
        let mut gti = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let (focus, tid) = if GetGUIThreadInfo(fg_tid, &mut gti).is_ok() && !gti.hwndFocus.0.is_null() {
            let t = GetWindowThreadProcessId(gti.hwndFocus, None);
            (gti.hwndFocus, if t != 0 { t } else { fg_tid })
        } else {
            (fg, fg_tid)
        };
        Some(Focus { foreground: fg, focus, pid, tid })
    }
}

pub fn layout_of_thread(tid: u32) -> Option<Layout> {
    let hkl = unsafe { GetKeyboardLayout(tid) };
    Layout::from_langid((hkl.0 as usize & 0xFFFF) as u16)
}

/// Installed EN and RU layouts (prefers en-US 0x0409 and ru-RU 0x0419 when several exist).
pub fn installed_layouts() -> (Option<HKL>, Option<HKL>) {
    let mut buf = [HKL::default(); 64];
    let n = unsafe { GetKeyboardLayoutList(Some(&mut buf)) }.max(0) as usize;
    let (mut en, mut ru) = (None, None);
    for &h in &buf[..n] {
        let lang = (h.0 as usize & 0xFFFF) as u16;
        match Layout::from_langid(lang) {
            Some(Layout::En) if en.is_none() || lang == 0x0409 => en = Some(h),
            Some(Layout::Ru) if ru.is_none() || lang == 0x0419 => ru = Some(h),
            _ => {}
        }
    }
    (en, ru)
}

/// What we know about the program that owns the focused window.
#[derive(Clone, Debug, Default)]
pub struct ProcInfo {
    /// Base name of the executable (`Code.exe`); empty if it could not be read.
    pub name: String,
    /// False when we cannot inject keys into it: UIPI blocks `SendInput` into windows of a
    /// higher integrity level (an elevated program while we run as a normal user).
    pub injectable: bool,
}

/// Mandatory integrity level (the last sub-authority of the token's integrity SID):
/// 0x1000 low, 0x2000 medium (a normal program), 0x3000 high (elevated), 0x4000 system.
fn integrity_rid(token: HANDLE) -> Option<u32> {
    unsafe {
        let mut need = 0u32;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut need); // asks for the size
        if need == 0 || need > 4096 {
            return None;
        }
        let mut buf = vec![0u64; (need as usize).div_ceil(8)]; // u64s: the label struct needs pointer alignment
        GetTokenInformation(token, TokenIntegrityLevel, Some(buf.as_mut_ptr().cast()), need, &mut need).ok()?;
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = label.Label.Sid;
        if sid.0.is_null() {
            return None;
        }
        let n = *GetSidSubAuthorityCount(sid) as u32;
        if n == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(sid, n - 1))
    }
}

/// Integrity level of this process; medium (an ordinary user program) if it cannot be read.
pub fn own_integrity() -> u32 {
    static OWN: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *OWN.get_or_init(|| unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return 0x2000;
        }
        let rid = integrity_rid(token).unwrap_or(0x2000);
        let _ = CloseHandle(token);
        rid
    })
}

/// UIPI: `SendInput` from a lower-integrity process into a higher-integrity window is dropped
/// silently. So a target is only safe to touch when it is not above us.
pub fn can_inject_into(own_rid: u32, target_rid: u32) -> bool {
    target_rid <= own_rid
}

pub fn proc_info(pid: u32) -> ProcInfo {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return ProcInfo::default();
        };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let name = if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok() {
            let path = String::from_utf16_lossy(&buf[..len as usize]);
            path.rsplit(['\\', '/']).next().unwrap_or("").to_string()
        } else {
            String::new()
        };
        // Fail closed: if the token cannot be opened or its level read, assume the window is out of reach.
        let mut token = HANDLE::default();
        let injectable = if OpenProcessToken(h, TOKEN_QUERY, &mut token).is_ok() {
            let target = integrity_rid(token);
            let _ = CloseHandle(token);
            target.is_some_and(|t| can_inject_into(own_integrity(), t))
        } else {
            false
        };
        let _ = CloseHandle(h);
        ProcInfo { name, injectable }
    }
}

/// Modifier state as the user is physically holding it right now.
pub fn current_mods() -> Mods {
    let down = |vk: u32| unsafe { GetAsyncKeyState(vk as i32) < 0 };
    Mods {
        shift: down(VK_SHIFT),
        ctrl: down(VK_CONTROL),
        alt: down(VK_MENU),
        win: down(VK_LWIN) || down(VK_RWIN),
        caps: unsafe { GetKeyState(VK_CAPITAL as i32) & 1 != 0 },
    }
}

const RELEASABLE: [u32; 6] = [VK_LCONTROL, VK_RCONTROL, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN];

/// Ctrl/Alt/Win keys that are physically down. They must be lifted while we type, or our
/// Backspaces would arrive as Ctrl+Backspace ("delete word") and the like.
pub fn held_modifiers() -> Vec<u32> {
    RELEASABLE.into_iter().filter(|&vk| unsafe { GetAsyncKeyState(vk as i32) } < 0).collect()
}

fn is_extended_vk(vk: u32) -> bool {
    matches!(vk, VK_RCONTROL | VK_RMENU | VK_LWIN | VK_RWIN)
}

pub fn key_events(vks: &[u32], up: bool) -> bool {
    let flags = |vk: u32| {
        let mut f = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
        if is_extended_vk(vk) {
            f |= KEYEVENTF_EXTENDEDKEY;
        }
        f
    };
    let v: Vec<INPUT> = vks.iter().map(|&vk| kbd(vk as u16, 0, flags(vk))).collect();
    send(&v)
}

/// Ask the focused window to switch to `hkl`.
pub fn request_layout(window: HWND, hkl: HKL) {
    unsafe {
        let _ = PostMessageW(Some(window), WM_INPUTLANGCHANGEREQUEST, WPARAM(0), LPARAM(hkl.0 as isize));
    }
}

fn kbd(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: OUR_MAGIC },
        },
    }
}

/// True if Windows accepted every event (`SendInput` returns how many it queued; 0 when UIPI or
/// another desktop's input block refuses us).
fn send(inputs: &[INPUT]) -> bool {
    if inputs.is_empty() {
        return true;
    }
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
}

fn press(vk: u32, scan: u16, extended: bool, out: &mut Vec<INPUT>) {
    let ext = if extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    out.push(kbd(vk as u16, scan, ext));
    out.push(kbd(vk as u16, scan, ext | KEYEVENTF_KEYUP));
}

/// `n` Backspaces, as one atomic `SendInput` batch.
pub fn backspaces(n: usize) -> bool {
    let mut v = Vec::with_capacity(n * 2);
    for _ in 0..n {
        press(VK_BACK, 0x0E, false, &mut v);
    }
    send(&v)
}

/// Type `text` as Unicode packets (layout-independent), then Space/Enter if asked – one atomic batch.
pub fn text_then(text: &str, trailing: Option<Ender>) -> bool {
    let mut v = Vec::with_capacity(text.len() * 2 + 2);
    for unit in text.encode_utf16() {
        v.push(kbd(0, unit, KEYEVENTF_UNICODE));
        v.push(kbd(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
    match trailing {
        Some(Ender::Space) => press(VK_SPACE, 0x39, false, &mut v),
        Some(Ender::Enter) => press(VK_RETURN, 0x1C, false, &mut v),
        None => {}
    }
    send(&v)
}

/// Press the keys of `chord` in order, release them in reverse (e.g. Alt+Shift).
pub fn chord(vks: &[u32]) -> bool {
    let mut v = Vec::new();
    for &vk in vks {
        v.push(kbd(vk as u16, 0, KEYBD_EVENT_FLAGS(0)));
    }
    for &vk in vks.iter().rev() {
        v.push(kbd(vk as u16, 0, KEYEVENTF_KEYUP));
    }
    send(&v)
}

/// Re-inject a key that was held back while a replacement was in flight.
pub fn replay(vk: u32, scan: u32, extended: bool, up: bool) -> bool {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    send(&[kbd(vk as u16, scan as u16, flags)])
}

/// Ctrl+<key> as one atomic batch (Ctrl down, key down, key up, Ctrl up). Only call this when the
/// user's own modifiers are up, or the target sees Ctrl+Shift+C / Ctrl+Alt+V instead.
pub fn ctrl_shortcut(vk: u32) -> bool {
    send(&[
        kbd(VK_CONTROL as u16, 0, KEYBD_EVENT_FLAGS(0)),
        kbd(vk as u16, 0, KEYBD_EVENT_FLAGS(0)),
        kbd(vk as u16, 0, KEYEVENTF_KEYUP),
        kbd(VK_CONTROL as u16, 0, KEYEVENTF_KEYUP),
    ])
}

/// An unassigned virtual key (0xE8), pressed and released while Alt is down. A bare Alt
/// press-and-release opens the menu bar of most programs; since we swallow the hotkey's own key
/// the application would see exactly that, and this masks it (the same trick AutoHotkey uses).
pub fn mask_alt() -> bool {
    send(&[kbd(0xE8, 0, KEYBD_EVENT_FLAGS(0)), kbd(0xE8, 0, KEYEVENTF_KEYUP)])
}

/// Is any of Shift / Ctrl / Alt / Win, or `also`, physically held right now?
pub fn modifiers_or_key_down(also: u32) -> bool {
    [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN, also]
        .into_iter()
        .any(|vk| vk != 0 && unsafe { GetAsyncKeyState(vk as i32) } < 0)
}
