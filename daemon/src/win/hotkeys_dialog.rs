//! Tray menu -> "Hotkeys...": one capture box per action. Click a box, press the combination.
//!
//! A hand-built window (no resource file): six rows of label + box + Clear, and Save / Defaults /
//! Cancel. Nothing is applied until Save, and Save refuses duplicate or typing-breaking
//! combinations with a message instead of silently dropping one.

use std::cell::RefCell;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, COLOR_BTNFACE, DEFAULT_GUI_FONT, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::hotkey::{Action, Bindings, Hotkey};

const ROW_H: i32 = 34;
const ID_CLEAR0: usize = 200; // 200..205: Clear buttons
const ID_DEFAULTS: usize = 300;
const ID_SAVE: usize = 1; // IDOK
const ID_CANCEL: usize = 2; // IDCANCEL

const ES_READONLY: u32 = 0x0800;
const ES_AUTOHSCROLL: u32 = 0x0080;
const BS_PUSHBUTTON: u32 = 0x0000;
const BS_DEFPUSHBUTTON: u32 = 0x0001;

struct Dlg {
    bindings: Bindings,
    boxes: [HWND; 6],
    status: HWND,
    done: bool,
    saved: bool,
}

thread_local! {
    static DLG: RefCell<Option<Dlg>> = const { RefCell::new(None) };
}

fn with_dlg<R>(f: impl FnOnce(&mut Dlg) -> R) -> Option<R> {
    DLG.with(|d| d.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0xA0..=0xA5)
}

fn key_down(vk: i32) -> bool {
    unsafe { GetKeyState(vk) < 0 }
}

fn set_text(h: HWND, text: &str) {
    let t = wide(text);
    unsafe {
        let _ = SetWindowTextW(h, PCWSTR(t.as_ptr()));
    }
}

fn show_bindings() {
    with_dlg(|d| {
        for a in Action::ALL {
            let text = d.bindings.get(a).map_or_else(|| "none".to_string(), |h| h.to_string());
            set_text(d.boxes[Action::ALL.iter().position(|x| *x == a).unwrap_or(0)], &text);
        }
    });
}

fn say(text: &str) {
    with_dlg(|d| set_text(d.status, text));
}

/// A key went down inside a capture box.
fn capture(box_hwnd: HWND, vk: u32) {
    if is_modifier(vk) {
        return; // wait for the real key; the modifiers are read from the keyboard state
    }
    let hk = Hotkey {
        vk,
        ctrl: key_down(0x11),
        alt: key_down(0x12),
        shift: key_down(0x10),
        win: key_down(0x5B) || key_down(0x5C),
    };
    // Only keys the config file can name are accepted, so what is shown is what is saved.
    if Hotkey::parse(&hk.to_string()).ok().flatten() != Some(hk) {
        say("That key cannot be used here. Letters, digits, F1-F24, Pause, ScrollLock, Insert, Home ...");
        return;
    }
    if hk.interferes_with_typing() {
        say("A plain typing key would break typing: add Ctrl, Alt or Win, or choose Pause / F9 ...");
        return;
    }
    with_dlg(|d| {
        if let Some(i) = d.boxes.iter().position(|b| *b == box_hwnd) {
            d.bindings.set(Action::ALL[i], Some(hk));
        }
    });
    show_bindings();
    say("");
}

unsafe extern "system" fn box_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            capture(h, wp.0 as u32);
            LRESULT(0)
        }
        // Typing must not edit the text, and a bare Alt must not open the system menu.
        WM_CHAR | WM_SYSCHAR | WM_DEADCHAR | WM_SYSDEADCHAR | WM_KEYUP | WM_SYSKEYUP | WM_PASTE | WM_CUT | WM_CLEAR => LRESULT(0),
        WM_LBUTTONDOWN => {
            let _ = SetFocus(Some(h));
            LRESULT(0)
        }
        _ => DefSubclassProc(h, msg, wp, lp),
    }
}

fn finish(save: bool) {
    if save {
        let verdict = with_dlg(|d| d.bindings.validate()).unwrap_or(Ok(()));
        if let Err(e) = verdict {
            say(&e);
            return; // stay open so the user can fix it
        }
    }
    with_dlg(|d| {
        d.saved = save;
        d.done = true;
    });
}

unsafe extern "system" fn dlg_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match wp.0 & 0xFFFF {
                ID_SAVE => finish(true),
                ID_CANCEL => finish(false),
                ID_DEFAULTS => {
                    with_dlg(|d| d.bindings = Bindings::default());
                    show_bindings();
                    say("Defaults restored; press Save to keep them.");
                }
                id if (ID_CLEAR0..ID_CLEAR0 + 6).contains(&id) => {
                    with_dlg(|d| d.bindings.set(Action::ALL[id - ID_CLEAR0], None));
                    show_bindings();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            finish(false);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

unsafe fn child(class: PCWSTR, text: &str, style: u32, rect: (i32, i32, i32, i32), parent: HWND, id: usize, inst: HINSTANCE) -> HWND {
    let t = wide(text);
    let (x, y, wd, ht) = rect;
    CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(t.as_ptr()),
        WINDOW_STYLE(style | WS_CHILD.0 | WS_VISIBLE.0),
        x,
        y,
        wd,
        ht,
        Some(parent),
        Some(HMENU(id as *mut _)),
        Some(inst),
        None,
    )
    .unwrap_or_default()
}

/// Show the dialog and run its own message loop until it is closed. Returns the new bindings if
/// the user pressed Save. The caller must not hold any borrow of the app.
pub fn edit(owner: HWND, current: Bindings) -> Option<Bindings> {
    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else { return None };
        let inst = HINSTANCE(hmod.0);
        let class = w!("LMSwitchHotkeysDialog");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(dlg_proc),
            hInstance: inst,
            lpszClassName: class,
            hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as isize as *mut _),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return None;
        }

        let (width, height) = (540, 14 + 6 * ROW_H + 96);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let dlg = CreateWindowExW(
            WS_EX_DLGMODALFRAME | WS_EX_TOPMOST,
            class,
            w!("lmswitch - Hotkeys"),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            (sw - width) / 2,
            (sh - height) / 2,
            width,
            height,
            Some(owner),
            None,
            Some(inst),
            None,
        )
        .ok()?;

        let font = GetStockObject(DEFAULT_GUI_FONT);
        let set_font = |c: HWND| {
            SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        };
        let mut boxes = [HWND::default(); 6];
        for (i, a) in Action::ALL.iter().enumerate() {
            let y = 14 + i as i32 * ROW_H;
            let label = child(w!("STATIC"), a.label(), 0, (14, y + 4, 220, 20), dlg, 0, inst);
            let bx = child(w!("EDIT"), "", ES_READONLY | ES_AUTOHSCROLL | WS_BORDER.0 | WS_TABSTOP.0, (240, y, 190, 24), dlg, 0, inst);
            let clear = child(w!("BUTTON"), "Clear", BS_PUSHBUTTON | WS_TABSTOP.0, (440, y, 80, 24), dlg, ID_CLEAR0 + i, inst);
            SetWindowSubclass(bx, Some(box_proc), 1, 0).as_bool();
            for c in [label, bx, clear] {
                set_font(c);
            }
            boxes[i] = bx;
        }
        let hint = child(
            w!("STATIC"),
            "Click a box and press the combination you want (Ctrl / Alt / Shift / Win + one key).",
            0,
            (14, 14 + 6 * ROW_H + 2, 506, 18),
            dlg,
            0,
            inst,
        );
        let status = child(w!("STATIC"), "", 0, (14, 14 + 6 * ROW_H + 22, 506, 34), dlg, 0, inst);
        let y = 14 + 6 * ROW_H + 58;
        let save = child(w!("BUTTON"), "Save", BS_DEFPUSHBUTTON | WS_TABSTOP.0, (270, y, 80, 26), dlg, ID_SAVE, inst);
        let defaults = child(w!("BUTTON"), "Defaults", BS_PUSHBUTTON | WS_TABSTOP.0, (356, y, 80, 26), dlg, ID_DEFAULTS, inst);
        let cancel = child(w!("BUTTON"), "Cancel", BS_PUSHBUTTON | WS_TABSTOP.0, (442, y, 80, 26), dlg, ID_CANCEL, inst);
        for c in [hint, status, save, defaults, cancel] {
            set_font(c);
        }

        DLG.with(|d| *d.borrow_mut() = Some(Dlg { bindings: current, boxes, status, done: false, saved: false }));
        show_bindings();
        let _ = ShowWindow(dlg, SW_SHOW);
        let _ = SetForegroundWindow(dlg);
        let _ = SetFocus(Some(boxes[0]));

        let mut msg = MSG::default();
        loop {
            if with_dlg(|d| d.done).unwrap_or(true) {
                break;
            }
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                PostQuitMessage(msg.wParam.0 as i32); // the app is exiting: pass it on
                break;
            }
            if !IsDialogMessageW(dlg, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let result = DLG.with(|d| d.borrow_mut().take()).filter(|d| d.saved).map(|d| d.bindings);
        let _ = DestroyWindow(dlg);
        result
    }
}
