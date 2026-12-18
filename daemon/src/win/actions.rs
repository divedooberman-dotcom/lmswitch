//! The selection and clipboard hotkeys: convert layout / transliterate / cycle case of the
//! selected text, and paste without formatting.
//!
//! Everything runs as a small state machine driven by a 20 ms timer, never as a loop that
//! waits: lmswitch's keyboard hook shares a thread with the message loop, and a wait of more
//! than a few hundred milliseconds there makes Windows drop the hook.
//!
//! Safety rules (each one is a way these hotkeys could otherwise go wrong):
//!   * our own Ctrl+C / Ctrl+V are only sent once Shift, Ctrl, Alt and Win are physically up,
//!     otherwise the target would see Ctrl+Shift+C (browser DevTools) or Ctrl+Alt+V again;
//!   * the user's clipboard is copied in full before we touch it and put back afterwards,
//!     but only if nobody else wrote to it meanwhile; if it cannot be preserved we do nothing;
//!   * a copy is only accepted when the clipboard sequence number moved *and* the clipboard
//!     owner is the program we pressed Ctrl+C in;
//!   * password and read-only edit controls are never read;
//!   * a key press, a mouse click or a focus change while we wait cancels the action;
//!   * the debug text never contains the selection.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::HKL;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetWindowLongW, GetWindowThreadProcessId, SendMessageTimeoutW, GWL_STYLE, SMTO_ABORTIFHUNG,
};

use super::{clip, send};
use crate::hotkey::Action;
use crate::keymap::Layout;
use crate::texttools;

const POLL: Duration = Duration::from_millis(20);
/// Give up waiting for the user to let go of the hotkey.
const RELEASE_TIMEOUT: Duration = Duration::from_millis(600);
/// How long to wait for the program to answer our Ctrl+C.
const COPY_TIMEOUT: Duration = Duration::from_millis(700);
/// The clipboard sequence number must stay put this long before we read: many programs clear
/// and then set, which bumps it twice.
const COPY_SETTLE: Duration = Duration::from_millis(40);
/// Retyping more than this many characters is refused (it is one blocking `SendInput`).
const MAX_TYPED: usize = 10_000;
/// Per-message budget for talking to an Edit control.
const MSG_TIMEOUT_MS: u32 = 120;

const VK_C: u32 = 0x43;
const VK_V: u32 = 0x56;
const EM_GETSEL: u32 = 0x00B0;
const EM_REPLACESEL: u32 = 0x00C2;
const WM_GETTEXT: u32 = 0x000D;
const ES_PASSWORD: u32 = 0x0020;
const ES_READONLY: u32 = 0x0800;

/// How an action ended, so the tray can stay quiet for the harmless cases (nothing selected,
/// nothing to change, the user pressed a key) and say something for the real failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Ok,
    Quiet,
    Failed,
}

pub enum Next {
    /// Call `step` again in `POLL` milliseconds.
    Again,
    /// Finished (or abandoned); the text only says why, never what was selected.
    Finished(Ending, String),
}

struct Copying {
    saved: clip::Saved,
    seq0: u32,
    deadline: Instant,
    seen: u32,
    seen_at: Instant,
    /// Was the clipboard owner the program we asked at any moment while the copy arrived?
    /// LayoutFix looks at the owner the instant the clipboard changes; a clipboard manager or
    /// a sync tool may take it over a few milliseconds later, which must not count against the copy.
    owner_was_target: bool,
}

enum Stage {
    WaitRelease,
    WaitCopy(Copying),
    Done,
}

pub struct Job {
    pub action: Action,
    /// Set by the hooks (through a shared handle, because the job is borrowed while it runs)
    /// when a key, a click or a focus change should abandon it.
    pub cancel: Rc<Cell<bool>>,
    first: bool,
    alt_held: bool,
    focus: send::Focus,
    /// Process of the focused *control*. Often the same as `focus.pid`, but WebView2 hosts
    /// (new Outlook, new Teams, WhatsApp) show a window of the host app while the control
    /// and the clipboard belong to `msedgewebview2.exe`.
    focus_pid: u32,
    layout: Layout,
    trigger: u32,
    started: Instant,
    stage: Stage,
    owner: HWND,
    en: Option<HKL>,
    ru: Option<HKL>,
    selection_blocked: Vec<String>,
}

pub struct Start {
    pub action: Action,
    pub focus: send::Focus,
    pub layout: Layout,
    pub trigger: u32,
    pub alt_held: bool,
    pub owner: HWND,
    pub en: Option<HKL>,
    pub ru: Option<HKL>,
    /// Lower-case program names where selection actions must not run (config `selection_processes`).
    pub selection_blocked: Vec<String>,
}

pub fn poll_interval_ms() -> u32 {
    POLL.as_millis() as u32
}

impl Job {
    pub fn new(s: Start) -> Job {
        Job {
            action: s.action,
            cancel: Rc::new(Cell::new(false)),
            first: true,
            alt_held: s.alt_held,
            focus: s.focus,
            focus_pid: pid_of(s.focus.focus),
            layout: s.layout,
            trigger: s.trigger,
            started: Instant::now(),
            stage: Stage::WaitRelease,
            owner: s.owner,
            en: s.en,
            ru: s.ru,
            selection_blocked: s.selection_blocked,
        }
    }

    /// Is `pid` the program we pressed Ctrl+C in?
    fn is_target_pid(&self, pid: u32) -> bool {
        pid != 0 && (pid == self.focus.pid || pid == self.focus_pid)
    }

    fn hkl(&self, l: Layout) -> Option<HKL> {
        match l {
            Layout::En => self.en,
            Layout::Ru => self.ru,
        }
    }

    fn same_target(&self) -> bool {
        send::focus().is_some_and(|f| f.foreground == self.focus.foreground && f.focus == self.focus.focus && f.tid == self.focus.tid)
    }

    /// Put the user's clipboard back, but only if it still holds the copy we caused.
    fn restore(&self, saved: &clip::Saved, copy_seq: u32, owner_was_target: bool) {
        // An unchanged sequence number means nobody wrote after the copy we accepted.
        if clip::sequence() == copy_seq && (owner_was_target || self.is_target_pid(clip::owner_pid())) {
            clip::restore(self.owner, saved);
        }
    }

    fn quiet(&mut self, why: &str) -> Next {
        self.end(Ending::Quiet, why)
    }

    fn fail(&mut self, why: &str) -> Next {
        self.end(Ending::Failed, why)
    }

    fn ok(&mut self, why: &str) -> Next {
        self.end(Ending::Ok, why)
    }

    fn end(&mut self, ending: Ending, why: &str) -> Next {
        // A job that is abandoned while waiting for the copy must not leave our Ctrl+C
        // result on the user's clipboard.
        if let Stage::WaitCopy(c) = std::mem::replace(&mut self.stage, Stage::Done) {
            let now = clip::sequence();
            if now != c.seq0 {
                self.restore(&c.saved, now, c.owner_was_target);
            }
        }
        Next::Finished(ending, format!("{}: {why}", self.action.name()))
    }
}

/// One tick of the state machine.
pub fn step(job: &mut Job) -> Next {
    if job.first {
        job.first = false;
        // The Alt key goes up on its own later; mask it now while it is still down.
        if job.alt_held && modifier_alt_down() {
            send::mask_alt();
        }
    }
    if job.cancel.get() {
        return job.quiet("cancelled (input or focus changed)");
    }
    if job.started.elapsed() > Duration::from_secs(3) {
        return job.fail("timed out");
    }
    if matches!(job.stage, Stage::WaitRelease) {
        if send::modifiers_or_key_down(job.trigger) {
            return if job.started.elapsed() > RELEASE_TIMEOUT { job.quiet("keys were not released") } else { Next::Again };
        }
        if !job.same_target() {
            return job.quiet("focus changed");
        }
        return match job.action {
            Action::PastePlain => paste_plain(job),
            _ if embeds_terminal(job) => job.fail(
                "not available in this program: it hosts a terminal where Ctrl+C would interrupt the running command (see [exclude] selection_processes)",
            ),
            _ if in_terminal(job) => {
                job.fail("not available in a console or terminal (Ctrl+C there would interrupt the running program)")
            }
            _ => start_selection(job),
        };
    }
    if matches!(job.stage, Stage::WaitCopy(_)) {
        return wait_copy(job);
    }
    Next::Finished(Ending::Quiet, format!("{}: nothing to do", job.action.name()))
}

/// `name.exe #pid`, `none` or `unknown`: for the failure message.
fn describe_pid(pid: u32) -> String {
    if pid == 0 {
        return "none".to_string();
    }
    let name = send::proc_info(pid).name;
    if name.is_empty() { format!("unknown #{pid}") } else { format!("{name} #{pid}") }
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

/// Programs the user listed (by default the Electron apps with a built-in terminal): from outside, the
/// terminal pane is an ordinary text box, so the only safe choice is to not press Ctrl+C there at all.
fn embeds_terminal(job: &Job) -> bool {
    let name = send::proc_info(job.focus.pid).name.to_ascii_lowercase();
    !name.is_empty() && job.selection_blocked.contains(&name)
}

/// The selection actions copy with Ctrl+C. In a console that is the interrupt key (it would stop
/// the running command or the TUI), so these actions refuse to run there even if the user
/// removed the terminal from the exclusion list.
fn in_terminal(job: &Job) -> bool {
    const CLASSES: [&str; 3] = ["ConsoleWindowClass", "CASCADIA_HOSTING_WINDOW_CLASS", "PseudoConsoleWindow"];
    const PROGRAMS: [&str; 8] =
        ["cmd.exe", "powershell.exe", "pwsh.exe", "windowsterminal.exe", "conhost.exe", "openconsole.exe", "wt.exe", "wezterm-gui.exe"];
    let by_class = [job.focus.foreground, job.focus.focus].iter().any(|h| CLASSES.iter().any(|c| class_name(*h).eq_ignore_ascii_case(c)));
    by_class || {
        let name = send::proc_info(job.focus.pid).name.to_ascii_lowercase();
        PROGRAMS.contains(&name.as_str())
    }
}

fn modifier_alt_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    unsafe { GetAsyncKeyState(0x12) < 0 }
}

// ---------------------------------------------------------------------------------------
// Paste without formatting
// ---------------------------------------------------------------------------------------

fn paste_plain(job: &mut Job) -> Next {
    let Some(text) = clip::read_text(job.owner) else {
        return job.quiet("no text on the clipboard");
    };
    if text.is_empty() {
        return job.quiet("no text on the clipboard");
    }
    // Replacing the clipboard with plain text is the point of this action (same as LayoutFix).
    if !clip::set_text(job.owner, &text) {
        return job.fail("the clipboard is busy");
    }
    if !job.same_target() {
        return job.quiet("focus changed");
    }
    if !send::ctrl_shortcut(VK_V) {
        return job.fail("Windows refused the paste");
    }
    job.ok("pasted")
}

// ---------------------------------------------------------------------------------------
// Selection actions
// ---------------------------------------------------------------------------------------

/// What the action does to a piece of text. Returns the new text and, for the layout action,
/// the layout it now reads in.
fn transform(action: Action, text: &str, layout: Layout) -> (String, Option<Layout>) {
    match action {
        Action::Selection => {
            let (out, to) = texttools::convert_layout(text, layout);
            (out, Some(to))
        }
        Action::Translit => (texttools::translit(text), None),
        _ => (texttools::cycle_case(text), None),
    }
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn is_plain_edit(class: &str) -> bool {
    class.eq_ignore_ascii_case("Edit") || class.to_ascii_lowercase().starts_with("windowsforms10.edit.")
}

fn is_edit_family(class: &str) -> bool {
    let c = class.to_ascii_lowercase();
    is_plain_edit(class) || c.starts_with("richedit") || c.starts_with("windowsforms10.richedit")
}

fn style_of(hwnd: HWND) -> u32 {
    unsafe { GetWindowLongW(hwnd, GWL_STYLE) as u32 }
}

/// `SendMessageTimeoutW` that returns the message result, or `None` if the target did not answer.
fn ask(hwnd: HWND, msg: u32, w: usize, l: isize) -> Option<usize> {
    let mut result = 0usize;
    let r = unsafe { SendMessageTimeoutW(hwnd, msg, WPARAM(w), LPARAM(l), SMTO_ABORTIFHUNG, MSG_TIMEOUT_MS, Some(&mut result)) };
    (r.0 != 0).then_some(result)
}

fn replace_selection_in_edit(hwnd: HWND, text: &str) -> bool {
    let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    ask(hwnd, EM_REPLACESEL, 1, w.as_ptr() as isize).is_some()
}

/// Put `text` where the selection is.
fn insert(job: &Job, text: &str) -> bool {
    let class = class_name(job.focus.focus);
    if is_edit_family(&class) {
        return style_of(job.focus.focus) & ES_READONLY == 0 && replace_selection_in_edit(job.focus.focus, text);
    }
    // Custom controls can read a Tab or a line break as a command, and the batch is blocking.
    if texttools::has_control_chars(text) || text.chars().count() > MAX_TYPED {
        return false;
    }
    send::text_then(text, None)
}

fn apply_layout(job: &Job, to: Option<Layout>) {
    if let Some(h) = to.and_then(|l| job.hkl(l)) {
        send::request_layout(job.focus.focus, h);
    }
}

fn start_selection(job: &mut Job) -> Next {
    // Standard Edit controls can be read and written directly: no clipboard involved at all.
    let class = class_name(job.focus.focus);
    if is_plain_edit(&class) {
        return edit_directly(job);
    }
    let saved = match clip::capture(job.owner) {
        Ok(s) => s,
        Err(e) => return job.fail(&format!("clipboard left alone ({e})")),
    };
    let seq0 = clip::sequence();
    if !send::ctrl_shortcut(VK_C) {
        return job.fail("Windows refused the copy");
    }
    let now = Instant::now();
    job.stage = Stage::WaitCopy(Copying { saved, seq0, deadline: now + COPY_TIMEOUT, seen: seq0, seen_at: now, owner_was_target: false });
    Next::Again
}

fn edit_directly(job: &mut Job) -> Next {
    let hwnd = job.focus.focus;
    if style_of(hwnd) & (ES_PASSWORD | ES_READONLY) != 0 {
        return job.quiet("password or read-only field, left alone");
    }
    let (mut start, mut end) = (0u32, 0u32);
    if ask(hwnd, EM_GETSEL, &mut start as *mut u32 as usize, &mut end as *mut u32 as isize).is_none() {
        return job.fail("the text field did not answer");
    }
    if end <= start {
        return job.quiet("nothing selected");
    }
    let (start, end) = (start as usize, end as usize);
    if end > 1 << 20 {
        return job.fail("the selection is too large");
    }
    let mut buf = vec![0u16; end + 1];
    let copied = ask(hwnd, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize).unwrap_or(0);
    if copied < end {
        return job.fail("could not read the text field");
    }
    let selected = String::from_utf16_lossy(&buf[start..end]);
    let (result, to) = transform(job.action, &selected, job.layout);
    if result == selected {
        return job.quiet("no change");
    }
    if !job.same_target() || !replace_selection_in_edit(hwnd, &result) {
        return job.fail("could not replace the selection");
    }
    apply_layout(job, to);
    job.ok("done (edit control)")
}

fn wait_copy(job: &mut Job) -> Next {
    let owner_now = clip::owner_pid();
    let owner_is_target = job.is_target_pid(owner_now);
    let Stage::WaitCopy(c) = &mut job.stage else { return Next::Again };
    let now = Instant::now();
    let seq = clip::sequence();
    if seq == c.seq0 {
        if now > c.deadline {
            // Nothing was copied, so the clipboard is exactly as the user left it.
            return job.quiet("nothing was copied (is anything selected?)");
        }
        return Next::Again;
    }
    if seq != c.seen {
        c.seen = seq;
        c.seen_at = now;
        c.owner_was_target |= owner_is_target;
        return Next::Again;
    }
    c.owner_was_target |= owner_is_target;
    if now.duration_since(c.seen_at) < COPY_SETTLE {
        return Next::Again;
    }
    let copy_seq = seq;
    let Stage::WaitCopy(c) = std::mem::replace(&mut job.stage, Stage::Done) else { return Next::Again };

    // The copy must come from the program we asked, not from something else that happened to write.
    let owner_ok = c.owner_was_target || job.is_target_pid(clip::owner_pid());
    if !owner_ok {
        // We cannot tell our copy from somebody else's write, so we do not restore over it. Our Ctrl+C
        // may have replaced the clipboard with the selection; say so rather than pretend.
        // Program names and process ids only - never any clipboard content.
        return Next::Finished(
            Ending::Failed,
            format!(
                "{}: the clipboard owner ({}) is not the program in focus ({} / {}); the clipboard is left as it is now",
                job.action.name(),
                describe_pid(clip::owner_pid()),
                describe_pid(job.focus_pid),
                describe_pid(job.focus.pid)
            ),
        );
    }
    let (ending, outcome) = convert_copied(job, copy_seq);
    job.restore(&c.saved, copy_seq, c.owner_was_target);
    Next::Finished(ending, format!("{}: {outcome}", job.action.name()))
}

fn convert_copied(job: &Job, copy_seq: u32) -> (Ending, &'static str) {
    let Some(text) = clip::read_text(job.owner).filter(|t| !t.is_empty()) else {
        return (Ending::Quiet, "the selection has no text");
    };
    let (result, to) = transform(job.action, &text, job.layout);
    if result == text {
        return (Ending::Quiet, "no change");
    }
    if !is_edit_family(&class_name(job.focus.focus)) && (texttools::has_control_chars(&result) || result.chars().count() > MAX_TYPED) {
        return (Ending::Failed, "selection has line breaks or is too long for this program");
    }
    if clip::sequence() != copy_seq || !job.same_target() || send::modifiers_or_key_down(0) {
        return (Ending::Quiet, "cancelled (clipboard, focus or keys changed)");
    }
    if !insert(job, &result) {
        return (Ending::Failed, "could not replace the selection");
    }
    apply_layout(job, to);
    (Ending::Ok, "done")
}
