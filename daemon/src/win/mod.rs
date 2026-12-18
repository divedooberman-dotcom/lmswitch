//! The Windows layer: keyboard hook, tray icon, and the code that performs a replacement.
//!
//! Threading model: everything happens on ONE thread (the one that runs the message loop).
//! The low-level hooks are called by Windows on that same thread while it waits in
//! `GetMessageW`. Rules that keep this safe:
//!   * the keyboard hook never calls `SendInput`; it decides, swallows the key and posts
//!     `WM_APP_REPLACE` to the tray window, which does the typing from the message loop;
//!   * keys that arrive between "decided" and "typed" are queued and replayed afterwards;
//!   * our own injected keystrokes are recognised (`LLKHF_INJECTED`) *before* any state is
//!     touched, and state is only ever borrowed with `try_borrow_mut`;
//!   * the hook can never wedge the keyboard: a pending replacement expires after 500 ms.

pub mod actions;
pub mod autostart;
pub mod clip;
pub mod console;
pub mod hotkeys_dialog;
pub mod icon;
pub mod send;
pub mod sound;

use std::cell::RefCell;
use std::collections::HashSet;
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{Config, SwitchMethod};
use crate::core::{Core, Ctx, KeyEvent, Outcome, Plan, PlanKind};
use crate::exceptions::Exceptions;
use crate::hotkey::Action;
use crate::keymap::Layout;
use crate::wordbuf::{classify, KeyAction};

const WM_APP_TRAY: u32 = WM_APP + 1;
const WM_APP_REPLACE: u32 = WM_APP + 2;
const WM_APP_REFRESH: u32 = WM_APP + 3;
const WM_APP_ACTION: u32 = WM_APP + 4;

const TIMER_TICK: usize = 1;
const TIMER_VERIFY: usize = 2;
const TIMER_ACTION: usize = 3;
const TIMER_LAYOUT: usize = 4;

const ID_PAUSE: usize = 101;
const ID_RELOAD: usize = 102;
const ID_DEBUG: usize = 103;
const ID_EXIT: usize = 104;
const ID_AUTO: usize = 105;
const ID_SOUND: usize = 106;
const ID_HOTKEYS: usize = 107;
const ID_AUTOSTART: usize = 108;

/// A decided replacement waits at most this long for the message loop to carry it out.
const PENDING_TIMEOUT: Duration = Duration::from_millis(500);
/// After switching layout, trust our own idea of "current layout" for this long.
const SETTLE: Duration = Duration::from_millis(400);

const BLUE: u32 = 0x2D6FD6;
const RED: u32 = 0xC0392B;
const GREY: u32 = 0x808080;
const DARK_BLUE: u32 = 0x4A5568;

/// How often the tray icon re-reads the active layout.
const LAYOUT_POLL_MS: u32 = 150;

type Hicon = windows::Win32::UI::WindowsAndMessaging::HICON;

/// The tray icons, built once: handles are a limited GDI resource.
struct Icons {
    /// Indexed by `badge_slot`: EN, RU, other; active.
    on: [Hicon; 3],
    /// The same three, greyed out while paused.
    off: [Hicon; 3],
}

fn badge_slot(l: Option<Layout>) -> usize {
    match l {
        Some(Layout::En) => 0,
        Some(Layout::Ru) => 1,
        None => 2,
    }
}

/// Everything the program needs to start.
pub struct Options {
    pub cfg: Config,
    pub cfg_path: Option<PathBuf>,
    pub engine: crate::model::Engine,
    pub model_source: String,
    pub debug: bool,
}

// ---------------------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------------------

struct Pending {
    plan: Plan,
    focus: send::Focus,
    started: Instant,
}

struct Queued {
    vk: u32,
    scan: u32,
    extended: bool,
    up: bool,
}

struct Settle {
    tid: u32,
    layout: Layout,
    until: Instant,
}

struct ProcCache {
    fg: usize,
    pid: u32,
    info: send::ProcInfo,
}

struct App {
    core: Core,
    cfg_path: Option<PathBuf>,
    hwnd: HWND,
    en: Option<windows::Win32::UI::Input::KeyboardAndMouse::HKL>,
    ru: Option<windows::Win32::UI::Input::KeyboardAndMouse::HKL>,
    pending: Option<Pending>,
    queue: Vec<Queued>,
    queued_downs: HashSet<u32>,
    /// Keys whose key-down we ate; their key-up must be eaten too.
    swallowed: HashSet<u32>,
    /// After a lost/aborted replacement: ignore the rest of the word, it is incomplete.
    skip_word: bool,
    settle: Option<Settle>,
    verify: Option<(u32, HWND, Layout)>,
    proc_cache: Option<ProcCache>,
    debug: bool,
    icons: Icons,
    /// Layout currently drawn on the tray icon (`None` = something other than EN/RU).
    shown_layout: Option<Layout>,
    shown_paused: bool,
    model_source: String,
    /// A selection / clipboard hotkey that is being carried out.
    action: Option<actions::Job>,
    /// Present from the moment an action starts until it ends (also while its job is borrowed).
    action_cancel: Option<std::rc::Rc<std::cell::Cell<bool>>>,
    /// A modal dialog (Hotkeys...) is open: the hook lets every key through untouched.
    settings_open: bool,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static TASKBAR_CREATED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|c| {
        let mut g = c.try_borrow_mut().ok()?;
        let app = g.as_mut()?;
        Some(f(app))
    })
}

/// Shift, Ctrl, Alt, Win and Caps Lock (any side): pressing them never cancels an action.
fn is_modifier_vk(vk: u32) -> bool {
    matches!(vk, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0xA0..=0xA5)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn message_box(title: &str, text: &str) {
    let (t, x) = (wide(title), wide(text));
    unsafe {
        MessageBoxW(None, PCWSTR(x.as_ptr()), PCWSTR(t.as_ptr()), MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND);
    }
}

impl App {
    fn refresh_layouts(&mut self) {
        let (en, ru) = send::installed_layouts();
        self.en = en;
        self.ru = ru;
    }

    fn hkl(&self, l: Layout) -> Option<windows::Win32::UI::Input::KeyboardAndMouse::HKL> {
        match l {
            Layout::En => self.en,
            Layout::Ru => self.ru,
        }
    }

    fn debug_line(&self, line: &str) {
        if self.debug && console::is_open() {
            console::println(line);
        }
    }

    fn proc_info(&mut self, focus: &send::Focus) -> send::ProcInfo {
        let fg = focus.foreground.0 as usize;
        if let Some(c) = &self.proc_cache {
            if c.fg == fg && c.pid == focus.pid {
                return c.info.clone();
            }
        }
        let info = send::proc_info(focus.pid);
        self.proc_cache = Some(ProcCache { fg, pid: focus.pid, info: info.clone() });
        info
    }

    /// Where is the next key going, and may we touch it? `None` = hands off.
    fn context(&mut self) -> Option<(Ctx, send::Focus)> {
        let focus = send::focus()?;
        if focus.pid == std::process::id() {
            return None; // our own dialogs: never "correct" the user typing in them
        }
        let info = self.proc_info(&focus);
        if !info.injectable || self.core.cfg.is_excluded(&info.name) {
            return None;
        }
        if self.en.is_none() || self.ru.is_none() {
            return None;
        }
        let mut layout = send::layout_of_thread(focus.tid)?;
        if let Some(s) = &self.settle {
            if Instant::now() > s.until || s.tid != focus.tid || layout == s.layout {
                self.settle = None;
            } else {
                layout = s.layout; // the switch we just asked for has not shown up yet
            }
        }
        Some((Ctx { window: focus.focus.0 as usize, layout }, focus))
    }

    fn cancel_action(&self) {
        if let Some(c) = &self.action_cancel {
            c.set(true);
        }
    }

    /// Called from the hook: only records the job and posts a message; the typing happens later,
    /// outside the hook.
    fn start_action(&mut self, action: Action, layout: Layout, focus: send::Focus, trigger: u32, alt_held: bool) {
        if self.action_cancel.is_some() {
            return; // one at a time; this is a key-repeat of the hotkey or a second hotkey
        }
        let job = actions::Job::new(actions::Start {
            action,
            focus,
            layout,
            trigger,
            alt_held,
            owner: self.hwnd,
            en: self.en,
            ru: self.ru,
            selection_blocked: self.core.cfg.selection_excluded.iter().cloned().collect(),
        });
        self.action_cancel = Some(job.cancel.clone());
        self.action = Some(job);
        let posted = unsafe { PostMessageW(Some(self.hwnd), WM_APP_ACTION, WPARAM(0), LPARAM(0)) };
        if posted.is_err() {
            self.action = None;
            self.action_cancel = None;
        }
    }

    fn abort_pending(&mut self) {
        self.pending = None;
        self.queue.clear();
        self.queued_downs.clear();
        self.skip_word = true;
        self.core.reset();
    }

    /// The heart of the keyboard hook. Returns true to swallow the key.
    fn on_hook_key(&mut self, vk: u32, scan: u32, extended: bool, down: bool) -> bool {
        if self.pending.as_ref().is_some_and(|p| p.started.elapsed() > PENDING_TIMEOUT) {
            self.abort_pending();
        }

        // The Hotkeys dialog is open: it captures key combinations, so touch nothing.
        if self.settings_open {
            return !down && self.swallowed.remove(&vk);
        }

        // A key that is not part of the running action's own hotkey abandons it.
        if down && !self.swallowed.contains(&vk) && !is_modifier_vk(vk) {
            self.cancel_action();
        }

        // A replacement is on its way: hold everything back and replay it afterwards.
        if self.pending.is_some() {
            if down {
                self.queued_downs.insert(vk);
                self.queue.push(Queued { vk, scan, extended, up: false });
                return true;
            }
            if self.queued_downs.contains(&vk) {
                self.queue.push(Queued { vk, scan, extended, up: true });
                return true;
            }
            return self.swallowed.remove(&vk);
        }

        if !down {
            return self.swallowed.remove(&vk);
        }

        let mods = send::current_mods();
        let ev = KeyEvent { vk, scan, extended, mods };

        let was_paused = self.core.paused;
        let ctx = self.context();

        let step = if self.skip_word {
            // Incomplete word after an aborted replacement: wait for a word boundary.
            if matches!(classify(vk, scan, extended, mods), KeyAction::Space | KeyAction::Enter | KeyAction::Reset) {
                self.skip_word = false;
            }
            self.core.on_untracked_key(ev)
        } else {
            match &ctx {
                Some((c, _)) => self.core.on_key(ev, *c),
                None => self.core.on_untracked_key(ev),
            }
        };

        if let Some(d) = &step.decision {
            let line = d.describe();
            self.debug_line(&line);
        }
        if self.core.paused != was_paused {
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_APP_REFRESH, WPARAM(0), LPARAM(0));
            }
        }

        match step.outcome {
            Outcome::Pass => false,
            Outcome::Swallow => {
                self.swallowed.insert(vk);
                true
            }
            Outcome::Action(action) => {
                self.swallowed.insert(vk);
                if let Some((c, focus)) = ctx {
                    self.debug_line(&format!("  -> hotkey {}", action.name()));
                    self.start_action(action, c.layout, focus, vk, mods.alt);
                }
                true
            }
            Outcome::Replace(plan) => {
                let Some((_, focus)) = ctx else { return false };
                self.debug_line(&format!(
                    "  -> {:?}: erase {} char(s), switch to {}",
                    plan.kind,
                    plan.backspaces,
                    plan.target.name()
                ));
                self.pending = Some(Pending { plan, focus, started: Instant::now() });
                let posted = unsafe { PostMessageW(Some(self.hwnd), WM_APP_REPLACE, WPARAM(0), LPARAM(0)) };
                if posted.is_err() {
                    self.pending = None;
                    return false;
                }
                self.swallowed.insert(vk);
                true
            }
        }
    }

    // ---- tray ----------------------------------------------------------------------

    fn tray_icon(&self) -> Hicon {
        let slot = badge_slot(self.shown_layout);
        if self.core.paused {
            self.icons.off[slot]
        } else {
            self.icons.on[slot]
        }
    }

    fn tip(&self) -> String {
        let state = if self.core.paused { "paused" } else { "active" };
        let layout = self.shown_layout.map_or("--", Layout::name);
        format!("lmswitch - {state} | {layout}")
    }

    /// Redraw the tray icon when the layout of the focused window has changed. The icons are
    /// prebuilt, so this costs one `NIM_MODIFY` per change and no GDI handles.
    fn poll_layout(&mut self) {
        let now = send::focus().and_then(|f| send::layout_of_thread(f.tid));
        if now != self.shown_layout {
            self.shown_layout = now;
            self.tray_refresh();
        }
    }

    fn nid(&self, flags: NotifyFlags) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: flags,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: self.tray_icon(),
            ..Default::default()
        };
        for (i, u) in self.tip().encode_utf16().take(127).enumerate() {
            nid.szTip[i] = u;
        }
        nid
    }

    fn tray_add(&self) {
        let nid = self.nid(NIF_MESSAGE | NIF_ICON | NIF_TIP);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    fn tray_refresh(&mut self) {
        let nid = self.nid(NIF_ICON | NIF_TIP);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
        self.shown_paused = self.core.paused;
    }

    fn balloon(&self, title: &str, text: &str) {
        let mut nid = self.nid(NIF_INFO);
        for (i, u) in title.encode_utf16().take(63).enumerate() {
            nid.szInfoTitle[i] = u;
        }
        for (i, u) in text.encode_utf16().take(255).enumerate() {
            nid.szInfo[i] = u;
        }
        nid.dwInfoFlags = NIIF_INFO;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }
}

type NotifyFlags = windows::Win32::UI::Shell::NOTIFY_ICON_DATA_FLAGS;

// ---------------------------------------------------------------------------------------
// Hook procedures
// ---------------------------------------------------------------------------------------

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);

    // Our own (and anyone else's) synthetic keys: never look at them. This must come first,
    // before any state is touched, because `SendInput` can re-enter this very function.
    if kb.flags.0 & LLKHF_INJECTED.0 != 0 {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    let msg = wparam.0 as u32;
    let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
    let up = matches!(msg, WM_KEYUP | WM_SYSKEYUP);
    if !down && !up {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    let extended = kb.flags.0 & LLKHF_EXTENDED.0 != 0;
    let (vk, scan) = (kb.vkCode, kb.scanCode);

    let swallow = catch_unwind(AssertUnwindSafe(|| {
        with_app(|app| app.on_hook_key(vk, scan, extended, down)).unwrap_or(false)
    }))
    .unwrap_or(false);

    if swallow {
        LRESULT(1)
    } else {
        CallNextHookEx(None, code, wparam, lparam)
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        if matches!(
            msg,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN
        ) {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                with_app(|app| {
                    app.core.reset();
                    app.skip_word = false;
                    app.cancel_action();
                })
            }));
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe extern "system" fn foreground_proc(_: HWINEVENTHOOK, _event: u32, _hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        with_app(|app| {
            app.core.reset();
            app.skip_word = false;
            app.proc_cache = None;
            app.cancel_action();
        })
    }));
}

// ---------------------------------------------------------------------------------------
// Doing the replacement (main thread, outside the hook)
// ---------------------------------------------------------------------------------------

fn run_pending() {
    // Phase 1: copy what we need, then let go of the state.
    let job = with_app(|app| {
        app.pending.as_ref()?;
        app.refresh_layouts();
        let p = app.pending.as_ref()?;
        Some((
            p.plan.clone(),
            p.focus,
            app.hkl(p.plan.target),
            app.core.cfg.switch_method,
            app.core.cfg.layout_chord.clone(),
        ))
    })
    .flatten();
    let Some((plan, focus, hkl, method, chord)) = job else { return };

    // Phase 2: type. No borrow is held, so the hook may be re-entered by our own injected keys.
    let held = send::held_modifiers();
    if !held.is_empty() {
        send::key_events(&held, true);
    }
    // If Windows refuses the Backspaces outright (BlockInput, a secure desktop...), nothing has been
    // erased, so typing the converted word would duplicate it: give the user back the Space we
    // swallowed and stop touching that window. NOTE: a UIPI block is *not* reported this way - Windows
    // drops such input silently and still returns success; the integrity-level check in
    // `send::proc_info` is the only UIPI guard.
    let injected = plan.backspaces == 0 || send::backspaces(plan.backspaces);
    if injected {
        match method {
            SwitchMethod::Message | SwitchMethod::MessageThenHotkey => {
                if let Some(h) = hkl {
                    send::request_layout(focus.focus, h);
                }
            }
            SwitchMethod::Hotkey => {
                send::chord(&chord);
            }
        }
        send::text_then(&plan.text, plan.trailing);
    } else if plan.trailing.is_some() {
        send::text_then("", plan.trailing);
    }
    if !held.is_empty() {
        send::key_events(&held, false);
    }
    if !injected {
        with_app(|app| {
            app.pending = None;
            app.queue.clear();
            app.queued_downs.clear();
            app.core.reset();
            app.skip_word = true;
            if let Some(c) = app.proc_cache.as_mut() {
                c.info.injectable = false; // leave this window alone from now on
            }
            app.debug_line("replacement refused by Windows (SendInput blocked) - leaving this window alone");
        });
        return;
    }

    // Phase 3: bookkeeping, then replay whatever was typed in the meantime.
    let replay = with_app(|app| {
        app.pending = None;
        if plan.kind == PlanKind::Auto && app.core.cfg.sound {
            sound::chime();
            app.debug_line("  chime played (sound is on)");
        }
        app.core.after_replace(plan.target);
        app.settle = Some(Settle { tid: focus.tid, layout: plan.target, until: Instant::now() + SETTLE });
        let queue = std::mem::take(&mut app.queue);
        app.queued_downs.clear();
        if !queue.is_empty() {
            // Those keys are not in the word buffer, so the rest of this word cannot be judged.
            app.core.reset();
            app.skip_word = true;
        }
        if method == SwitchMethod::MessageThenHotkey {
            app.verify = Some((focus.tid, focus.focus, plan.target));
            unsafe {
                SetTimer(Some(app.hwnd), TIMER_VERIFY, 120, None);
            }
        }
        queue
    })
    .unwrap_or_default();
    for k in replay {
        send::replay(k.vk, k.scan, k.extended, k.up);
    }
}

/// One tick of the running selection / clipboard action. The job is taken out of the app while
/// it runs, so the hook (which can fire while we wait on another program) never meets a borrow.
fn drive_action(hwnd: HWND) {
    let Some(mut job) = with_app(|a| a.action.take()).flatten() else {
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_ACTION);
        }
        return;
    };
    match actions::step(&mut job) {
        actions::Next::Again => {
            with_app(|a| a.action = Some(job));
            unsafe {
                SetTimer(Some(hwnd), TIMER_ACTION, actions::poll_interval_ms(), None);
            }
        }
        actions::Next::Finished(ending, why) => {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ACTION);
            }
            with_app(|a| {
                a.action = None;
                a.action_cancel = None;
                a.debug_line(&format!("  hotkey result - {why}"));
                // Harmless endings (nothing selected, nothing to change) stay silent; real failures
                // are shown, so "nothing happened" always has a reason. The text never has content.
                if ending == actions::Ending::Failed {
                    a.balloon("lmswitch - hotkey failed", &why);
                }
            });
        }
    }
}

/// Tray menu -> Start with Windows.
fn toggle_autostart() {
    let cfg = with_app(|a| a.cfg_path.clone()).flatten();
    match autostart::toggle(cfg.as_deref()) {
        Ok(msg) => {
            with_app(|a| a.balloon("lmswitch", &msg));
        }
        Err(e) => message_box("lmswitch - Start with Windows", &e),
    }
}

/// Tray menu -> Hotkeys...: a modal dialog. No borrow of the app may be held while it is open,
/// because the keyboard hook keeps firing inside the dialog's message loop.
fn open_hotkeys(hwnd: HWND) {
    if with_app(|a| a.settings_open).unwrap_or(true) {
        return; // already open (or the app is busy): a second dialog would clobber the first
    }
    let Some(current) = with_app(|a| {
        a.settings_open = true;
        a.cancel_action();
        a.core.reset();
        a.core.cfg.bindings()
    }) else {
        return;
    };
    let edited = hotkeys_dialog::edit(hwnd, current);
    with_app(|a| {
        a.settings_open = false;
        a.core.reset();
        a.skip_word = false;
    });
    let Some(new) = edited else { return };
    let Some(mut cfg) = with_app(|a| a.core.cfg.clone()) else { return };
    cfg.set_bindings(&new);
    let saved = cfg.save_hotkeys();
    with_app(|a| {
        a.core.cfg.set_bindings(&new); // applies at once, saved or not
        match &saved {
            Ok(()) => a.balloon("lmswitch", "Hotkeys saved and active."),
            Err(_) => a.balloon("lmswitch", "Hotkeys active, but could not be saved."),
        }
    });
    if let Err(e) = saved {
        message_box("lmswitch - hotkeys not saved", &format!("{e}\n\nThey stay active until lmswitch exits."));
    }
}

fn on_verify_timer(hwnd: HWND) {
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_VERIFY);
    }
    let job = with_app(|app| app.verify.take().map(|v| (v, app.core.cfg.layout_chord.clone()))).flatten();
    if let Some(((tid, _win, target), chord)) = job {
        if send::layout_of_thread(tid) != Some(target) {
            send::chord(&chord); // the polite request was ignored: press the layout hotkey
        }
    }
}

// ---------------------------------------------------------------------------------------
// Tray window
// ---------------------------------------------------------------------------------------

fn reload_all() {
    let (path, base_cfg) = match with_app(|a| (a.cfg_path.clone(), a.core.cfg.clone())) {
        Some(x) => x,
        None => return,
    };
    let result = (|| -> Result<(Config, Exceptions, crate::model::Engine, String, Vec<String>), String> {
        let (cfg, warnings) = match &path {
            Some(p) => Config::load(p)?,
            None => (base_cfg, Vec::new()),
        };
        let exceptions = Exceptions::load(&cfg.exceptions_file);
        let (engine, source) = crate::loader::load_engine(cfg.models_dir.as_deref())?;
        Ok((cfg, exceptions, engine, source, warnings))
    })();
    match result {
        Ok((cfg, exceptions, engine, source, warnings)) => {
            let n = exceptions.len();
            with_app(|app| {
                app.core.set_config(cfg, exceptions);
                app.core.set_scorer(Box::new(engine));
                app.model_source = source;
                app.proc_cache = None;
                app.skip_word = false;
                app.refresh_layouts();
                let mut msg = format!("Config and {n} exception(s) reloaded.");
                if !warnings.is_empty() {
                    msg.push_str(&format!(" {} warning(s): {}", warnings.len(), warnings.join("; ")));
                }
                app.debug_line(&msg);
                app.balloon("lmswitch", &msg);
                app.tray_refresh();
            });
        }
        Err(e) => message_box("lmswitch - reload failed (old settings kept)", &e),
    }
}

fn show_menu(hwnd: HWND) {
    let autostart = autostart::state();
    let Some((paused, debug, status, auto, sound, dialog_open)) = with_app(|a| {
        (a.core.paused, a.debug, a.model_source.clone(), a.core.cfg.auto_correct, a.core.cfg.sound, a.settings_open)
    }) else {
        return;
    };
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let add = |flags: MENU_ITEM_FLAGS, id: usize, text: &str| {
            let t = wide(text);
            let _ = AppendMenuW(menu, flags, id, PCWSTR(t.as_ptr()));
        };
        add(MF_STRING | MF_GRAYED, 0, &format!("lmswitch ({status})"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add(MF_STRING, ID_PAUSE, if paused { "Resume" } else { "Pause" });
        let checked = |on: bool| if on { MF_STRING | MF_CHECKED } else { MF_STRING };
        add(checked(auto), ID_AUTO, "Auto-correct on Space");
        add(checked(sound), ID_SOUND, "Sound on auto-correct");
        add(if dialog_open { MF_STRING | MF_GRAYED } else { MF_STRING }, ID_HOTKEYS, "Hotkeys...");
        add(
            if autostart == autostart::State::Off { MF_STRING } else { MF_STRING | MF_CHECKED },
            ID_AUTOSTART,
            "Start with Windows",
        );
        add(MF_STRING, ID_RELOAD, "Reload config && exceptions");
        add(if debug { MF_STRING | MF_CHECKED } else { MF_STRING }, ID_DEBUG, "Debug mode (console)");
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add(MF_STRING, ID_EXIT, "Exit");

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd); // required, or the menu never closes on outside click
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, Some(0), hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

fn toggle_pause() {
    with_app(|app| {
        app.core.paused = !app.core.paused;
        app.core.reset();
        app.tray_refresh();
    });
}

fn toggle_debug() {
    let now = with_app(|app| {
        app.debug = !app.debug;
        app.debug
    })
    .unwrap_or(false);
    if now {
        console::open();
        console::println("lmswitch debug console - prints the decision and the score only.");
        console::println("Typed text is never shown here and never written to disk.");
        console::println("one line per finished word: len = letters, cur = layout it was typed in,");
        console::println("LL = per-character log-likelihood under each model, d = LL(alt) - LL(cur) vs. the needed margin.");
    } else {
        console::close();
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let r = catch_unwind(AssertUnwindSafe(|| handle_message(hwnd, msg, wparam, lparam)));
    match r {
        Ok(Some(l)) => l,
        Ok(None) | Err(_) => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn handle_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if msg != 0 && msg == TASKBAR_CREATED.with(|t| t.get()) {
        // Explorer restarted: our icon is gone, put it back.
        with_app(|a| a.tray_add());
        return Some(LRESULT(0));
    }
    match msg {
        WM_APP_REPLACE => {
            run_pending();
            Some(LRESULT(0))
        }
        WM_APP_REFRESH => {
            with_app(|a| a.tray_refresh());
            Some(LRESULT(0))
        }
        WM_APP_ACTION => {
            drive_action(hwnd);
            Some(LRESULT(0))
        }
        WM_APP_TRAY => {
            match (lparam.0 & 0xFFFF) as u32 {
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                WM_LBUTTONDBLCLK => toggle_pause(),
                _ => {}
            }
            Some(LRESULT(0))
        }
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                ID_PAUSE => toggle_pause(),
                ID_AUTO => {
                    with_app(|a| {
                        a.core.cfg.auto_correct = !a.core.cfg.auto_correct;
                        a.core.reset();
                    });
                }
                ID_SOUND => {
                    // Turning it on plays the chime once, like the volume slider does: an instant
                    // way to hear whether the sound reaches the speakers.
                    if with_app(|a| {
                        a.core.cfg.sound = !a.core.cfg.sound;
                        a.core.cfg.sound
                    }) == Some(true)
                    {
                        sound::chime();
                    }
                }
                ID_HOTKEYS => open_hotkeys(hwnd),
                ID_AUTOSTART => toggle_autostart(),
                ID_RELOAD => reload_all(),
                ID_DEBUG => toggle_debug(),
                ID_EXIT => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                _ => {}
            }
            Some(LRESULT(0))
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_TICK => {
                    with_app(|a| {
                        a.core.tick();
                        a.refresh_layouts();
                        if a.shown_paused != a.core.paused {
                            a.tray_refresh();
                        }
                    });
                }
                TIMER_VERIFY => on_verify_timer(hwnd),
                TIMER_ACTION => drive_action(hwnd),
                TIMER_LAYOUT => {
                    with_app(|a| a.poll_layout());
                }
                _ => {}
            }
            Some(LRESULT(0))
        }
        WM_CLOSE => unsafe {
            let _ = DestroyWindow(hwnd);
            Some(LRESULT(0))
        },
        WM_DESTROY => {
            with_app(|a| {
                let nid = a.nid(NIF_MESSAGE);
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                }
            });
            unsafe { PostQuitMessage(0) };
            Some(LRESULT(0))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------------------

/// Installs everything and runs until the user chooses Exit.
pub fn run(opts: Options) -> Result<(), String> {
    unsafe {
        // One instance only: two daemons would "correct" each other's output.
        let _mutex = CreateMutexW(None, true, w!("Local\\lmswitch-daemon-single-instance"))
            .map_err(|e| format!("CreateMutex failed: {e}"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Err("lmswitch is already running (look for its icon in the tray).".into());
        }

        let hmod = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandle: {e}"))?;
        let hinst = HINSTANCE(hmod.0);

        TASKBAR_CREATED.with(|t| t.set(RegisterWindowMessageW(w!("TaskbarCreated"))));

        let class = w!("LMSwitchTrayWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            lpszClassName: class,
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return Err("RegisterClass failed".into());
        }
        // A normal (hidden) top-level window, not HWND_MESSAGE: message-only windows
        // do not receive the TaskbarCreated broadcast.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!("lmswitch"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        )
        .map_err(|e| format!("CreateWindow failed: {e}"))?;

        let mk = |bg: u32, badge: icon::Badge| icon::make(bg, badge).ok_or("cannot create tray icon");
        let icons = Icons {
            on: [mk(BLUE, icon::Badge::En)?, mk(RED, icon::Badge::Ru)?, mk(DARK_BLUE, icon::Badge::Arrows)?],
            off: [mk(GREY, icon::Badge::En)?, mk(GREY, icon::Badge::Ru)?, mk(GREY, icon::Badge::Arrows)?],
        };

        let debug = opts.debug || opts.cfg.debug;
        let core = Core::new(opts.cfg.clone(), Box::new(opts.engine), Exceptions::load(&opts.cfg.exceptions_file));
        let (en, ru) = send::installed_layouts();
        let app = App {
            shown_paused: core.paused,
            core,
            cfg_path: opts.cfg_path,
            hwnd,
            en,
            ru,
            pending: None,
            queue: Vec::new(),
            queued_downs: HashSet::new(),
            swallowed: HashSet::new(),
            skip_word: false,
            settle: None,
            verify: None,
            proc_cache: None,
            debug,
            icons,
            shown_layout: send::focus().and_then(|f| send::layout_of_thread(f.tid)),
            model_source: opts.model_source.clone(),
            action: None,
            action_cancel: None,
            settings_open: false,
        };
        app.tray_add();
        APP.with(|c| *c.borrow_mut() = Some(app));

        if debug {
            console::open();
            console::println(&format!("lmswitch started ({}).", opts.model_source));
            console::println("debug console: decision + score only, typed text is never shown or saved.");
            if en.is_none() || ru.is_none() {
                console::println("WARNING: both an English (US) and a Russian keyboard layout must be installed.");
            }
        }

        let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), Some(hinst), 0)
            .map_err(|e| format!("cannot install the keyboard hook: {e}"))?;
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(hinst), 0).ok();
        let fg_hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(foreground_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        sound::warm_up();
        autostart::refresh_task_cache();
        SetTimer(Some(hwnd), TIMER_TICK, 3000, None);
        SetTimer(Some(hwnd), TIMER_LAYOUT, LAYOUT_POLL_MS, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = UnhookWindowsHookEx(kb);
        if let Some(m) = mouse {
            let _ = UnhookWindowsHookEx(m);
        }
        if !fg_hook.0.is_null() {
            let _ = UnhookWinEvent(fg_hook);
        }
        let _ = KillTimer(Some(hwnd), TIMER_TICK);
        let _ = KillTimer(Some(hwnd), TIMER_LAYOUT);
        let _ = KillTimer(Some(hwnd), TIMER_ACTION);
        APP.with(|c| *c.borrow_mut() = None);
    }
    Ok(())
}

/// Convenience for `main`: a path relative to the executable.
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}
