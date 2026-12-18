//! Text output for a program that has no console of its own (`windows_subsystem = "windows"`).
//!
//! Three destinations, all strictly on screen / in a pipe - never a log file:
//!   * the console that launched us (`--help`, `--selftest`, start-up errors),
//!   * a redirected stdout (`lmswitch --selftest > out.txt`, or a CI log),
//!   * our own debug console window (tray menu -> Debug mode), which only ever shows
//!     decisions and scores, not the typed text.

use std::cell::Cell;
use std::os::windows::io::AsRawHandle;

use windows::core::w;
use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::WriteFile;
use windows::Win32::System::Console::{
    AllocConsole, AttachConsole, FreeConsole, GetConsoleMode, GetConsoleWindow, GetStdHandle, SetConsoleTitleW,
    WriteConsoleW, ATTACH_PARENT_PROCESS, CONSOLE_MODE, STD_OUTPUT_HANDLE,
};
use windows::Win32::UI::WindowsAndMessaging::{DeleteMenu, GetSystemMenu, MF_BYCOMMAND, SC_CLOSE};

#[derive(Clone, Copy)]
enum Sink {
    /// A console screen buffer: write UTF-16.
    Console(isize),
    /// A pipe or file the caller redirected stdout to: write UTF-8.
    Stream(isize),
}

thread_local! {
    static OUT: Cell<Option<Sink>> = const { Cell::new(None) };
}

fn open_conout() -> Option<Sink> {
    let f = std::fs::OpenOptions::new().write(true).open("CONOUT$").ok()?;
    let h = f.as_raw_handle() as isize;
    std::mem::forget(f); // keep the handle for the life of the console
    Some(Sink::Console(h))
}

/// For `--help`, `--selftest`, start-up errors: use redirected stdout if there is one, otherwise
/// the console of the process that started us, if any.
pub fn attach_parent() {
    if OUT.with(Cell::get).is_some() {
        return;
    }
    unsafe {
        if let Ok(h) = GetStdHandle(STD_OUTPUT_HANDLE) {
            if !h.is_invalid() && h != INVALID_HANDLE_VALUE && !h.0.is_null() {
                let mut mode = CONSOLE_MODE(0);
                let sink = if GetConsoleMode(h, &mut mode).is_ok() {
                    Sink::Console(h.0 as isize)
                } else {
                    Sink::Stream(h.0 as isize)
                };
                OUT.with(|o| o.set(Some(sink)));
                return;
            }
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_ok() {
            OUT.with(|o| o.set(open_conout()));
        }
    }
}

/// Open our own console window (tray menu -> Debug).
pub fn open() {
    if is_open() {
        return;
    }
    unsafe {
        if AllocConsole().is_ok() {
            let _ = SetConsoleTitleW(w!("lmswitch debug  (scores only - no typed text is shown or saved)"));
            // A console's close button would kill the whole daemon; remove it.
            let hwnd = GetConsoleWindow();
            if !hwnd.0.is_null() {
                let menu = GetSystemMenu(hwnd, false);
                let _ = DeleteMenu(menu, SC_CLOSE, MF_BYCOMMAND);
            }
            OUT.with(|o| o.set(open_conout()));
        }
    }
}

pub fn close() {
    if is_open() {
        OUT.with(|o| o.set(None));
        unsafe {
            let _ = FreeConsole();
        }
    }
}

pub fn is_open() -> bool {
    OUT.with(Cell::get).is_some()
}

pub fn println(line: &str) {
    match OUT.with(Cell::get) {
        Some(Sink::Console(h)) => {
            let mut wide: Vec<u16> = line.encode_utf16().collect();
            wide.extend_from_slice(&[13, 10]);
            unsafe {
                let _ = WriteConsoleW(HANDLE(h as *mut _), &wide, None, None);
            }
        }
        Some(Sink::Stream(h)) => {
            let mut bytes = line.as_bytes().to_vec();
            bytes.push(b'\n');
            unsafe {
                let _ = WriteFile(HANDLE(h as *mut _), Some(&bytes), None, None);
            }
        }
        None => {}
    }
}
