//! "Start with Windows" from the tray menu.
//!
//! One value, `lmswitch`, under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`: per-user,
//! no admin rights, no scheduled task, and Windows' own *Settings -> Apps -> Startup* page lists
//! and can switch it off too. The value is the full command line, so the daemon starts with
//! the same executable and the same `config.toml` it is running with now.
//!
//! `scripts\install-startup.ps1` creates a Task Scheduler task with the same name; having both would
//! start two copies, so the menu reports the task instead of adding a second entry.

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, KEY_WRITE, REG_BINARY, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Windows records "turned off in Settings > Apps > Startup / Task Manager": a binary value
/// with the same name as the `Run` value. First byte even (02, 06) = enabled, odd (03, 07) = disabled.
/// The `Run` value itself is left in place, so the menu has to read this too or its tick would lie.
pub const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
pub const VALUE: &str = "lmswitch";
const TASK_NAME: &str = "lmswitch";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Where, if anywhere, the program is set to start at logon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    /// Our `Run` registry value.
    RunKey,
    /// A Task Scheduler task called `lmswitch` (from `install-startup.ps1`).
    Task,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `"C:\path\lmswitch.exe" --config "C:\path\config.toml"`: every path quoted, so a folder with
/// spaces ("Clonning of apps") works.
pub fn command_line(exe: &Path, config: Option<&Path>) -> String {
    let mut s = format!("\"{}\"", exe.display());
    if let Some(c) = config {
        s.push_str(&format!(" --config \"{}\"", c.display()));
    }
    s
}

fn absolute(p: &Path) -> std::path::PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    // `\\?\C:\x` is valid but ugly, and some launchers reject it in a Run value
    match abs.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) => rest.into(),
        None => abs,
    }
}

// ---- registry -----------------------------------------------------------------------

/// Raw type and bytes of `subkey\\name` in HKCU, if the value exists.
fn read_raw(subkey: &str, name: &str) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
    unsafe {
        let mut key = HKEY::default();
        let sub = wide(subkey);
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), Some(0), KEY_READ, &mut key) != ERROR_SUCCESS {
            return None;
        }
        let n = wide(name);
        let mut ty = REG_VALUE_TYPE(0);
        let mut size = 0u32;
        let mut out = None;
        if RegQueryValueExW(key, PCWSTR(n.as_ptr()), None, Some(&mut ty), None, Some(&mut size)) == ERROR_SUCCESS {
            let mut buf = vec![0u8; size as usize];
            if RegQueryValueExW(key, PCWSTR(n.as_ptr()), None, Some(&mut ty), Some(buf.as_mut_ptr()), Some(&mut size)) == ERROR_SUCCESS {
                buf.truncate(size as usize);
                out = Some((ty, buf));
            }
        }
        let _ = RegCloseKey(key);
        out
    }
}

/// The string stored under `subkey\\name` in HKCU, if any.
pub fn read_value(subkey: &str, name: &str) -> Option<String> {
    let (ty, buf) = read_raw(subkey, name)?;
    if ty != REG_SZ || buf.len() < 2 {
        return None;
    }
    let units: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    Some(String::from_utf16_lossy(&units))
}

/// Create `subkey` if needed and store `data` as a string value.
pub fn write_value(subkey: &str, name: &str, data: &str) -> Result<(), String> {
    unsafe {
        let mut key = HKEY::default();
        let sub = wide(subkey);
        let r = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_WRITE,
            None,
            &mut key,
            None,
        );
        if r != ERROR_SUCCESS {
            return Err(format!("cannot open the registry key (error {})", r.0));
        }
        let bytes: Vec<u8> = wide(data).into_iter().flat_map(u16::to_le_bytes).collect();
        let n = wide(name);
        let r = RegSetValueExW(key, PCWSTR(n.as_ptr()), None, REG_SZ, Some(&bytes));
        let _ = RegCloseKey(key);
        if r != ERROR_SUCCESS {
            return Err(format!("cannot write the registry value (error {})", r.0));
        }
        Ok(())
    }
}

/// Store raw bytes (only the tests write the StartupApproved marker; the program itself only deletes it).
#[cfg(test)]
fn write_binary(subkey: &str, name: &str, data: &[u8]) {
    unsafe {
        let mut key = HKEY::default();
        let sub = wide(subkey);
        let r = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_WRITE,
            None,
            &mut key,
            None,
        );
        assert_eq!(r, ERROR_SUCCESS);
        let n = wide(name);
        assert_eq!(RegSetValueExW(key, PCWSTR(n.as_ptr()), None, REG_BINARY, Some(data)), ERROR_SUCCESS);
        let _ = RegCloseKey(key);
    }
}

/// Remove the value (a value that is not there counts as removed).
pub fn delete_value(subkey: &str, name: &str) -> Result<(), String> {
    unsafe {
        let mut key = HKEY::default();
        let sub = wide(subkey);
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), Some(0), KEY_SET_VALUE, &mut key) != ERROR_SUCCESS {
            return Ok(());
        }
        let n = wide(name);
        let r = RegDeleteValueW(key, PCWSTR(n.as_ptr()));
        let _ = RegCloseKey(key);
        if r == ERROR_SUCCESS || r.0 == 2 {
            Ok(()) // 2 = ERROR_FILE_NOT_FOUND
        } else {
            Err(format!("cannot remove the registry value (error {})", r.0))
        }
    }
}

/// Delete a whole (empty or not) key: only the tests use it, for their scratch key.
pub fn delete_key(subkey: &str) {
    let sub = wide(subkey);
    unsafe {
        let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()));
    }
}

// ---- state --------------------------------------------------------------------------

/// Is there a Task Scheduler task called `lmswitch`? Asking costs a process start (20-60 ms), and
/// the menu is built on the thread that also runs the keyboard hook, so the answer is looked up
/// once on a helper thread at start-up (and after each toggle) and only read from here.
static TASK_EXISTS: AtomicBool = AtomicBool::new(false);

fn task_exists() -> bool {
    Command::new("schtasks")
        .args(["/Query", "/TN", TASK_NAME])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success())
}

/// Look the task up in the background; `state()` sees the result as soon as it arrives.
pub fn refresh_task_cache() {
    let _ = std::thread::Builder::new().name("autostart-task-probe".into()).spawn(|| {
        TASK_EXISTS.store(task_exists(), Ordering::Relaxed);
    });
}

/// `Run` value present, and not switched off in Windows' own Startup settings.
/// Returns (value present, enabled).
fn run_entry(run_key: &str, approved_key: &str) -> (bool, bool) {
    if read_value(run_key, VALUE).is_none() {
        return (false, false);
    }
    let disabled = read_raw(approved_key, VALUE).is_some_and(|(ty, b)| ty == REG_BINARY && b.first().is_some_and(|f| f & 1 == 1));
    (true, !disabled)
}

fn state_in(run_key: &str, approved_key: &str) -> State {
    match run_entry(run_key, approved_key) {
        (true, true) => State::RunKey,
        _ if TASK_EXISTS.load(Ordering::Relaxed) => State::Task,
        _ => State::Off,
    }
}

pub fn state() -> State {
    state_in(RUN_KEY, APPROVED_KEY)
}

/// Flip the setting in the given keys. Returns the sentence to show the user.
fn toggle_in(run_key: &str, approved_key: &str, exe_cmd: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    match state_in(run_key, approved_key) {
        State::RunKey => {
            delete_value(run_key, VALUE)?;
            delete_value(approved_key, VALUE)?;
            Ok("lmswitch will no longer start with Windows.".to_string())
        }
        State::Task => Err(format!(
            "Starting with Windows is already set by the Task Scheduler task \"{TASK_NAME}\" (scripts\\install-startup.ps1).\n\n\
             Adding a second entry would only start a second copy, which exits at once. To let this menu manage it instead, run:\n    scripts\\install-startup.ps1 -Remove\n\
             and then tick \"Start with Windows\" here."
        )),
        State::Off => {
            write_value(run_key, VALUE, &exe_cmd()?)?;
            // an earlier "turned off" in Windows' Startup settings would keep the new entry disabled
            delete_value(approved_key, VALUE)?;
            Ok("lmswitch will start with Windows (Settings > Apps > Startup lists it too).".to_string())
        }
    }
}

pub fn toggle(config: Option<&Path>) -> Result<String, String> {
    let r = toggle_in(RUN_KEY, APPROVED_KEY, || {
        let exe = std::env::current_exe().map_err(|e| format!("cannot find lmswitch.exe: {e}"))?;
        Ok(command_line(&absolute(&exe), config.map(absolute).as_deref()))
    });
    refresh_task_cache();
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn command_line_quotes_every_path() {
        let exe = PathBuf::from(r"C:\MyProjects\Clonning of apps\lmswitch\lmswitch.exe");
        let cfg = PathBuf::from(r"C:\MyProjects\Clonning of apps\lmswitch\config.toml");
        assert_eq!(
            command_line(&exe, Some(&cfg)),
            r#""C:\MyProjects\Clonning of apps\lmswitch\lmswitch.exe" --config "C:\MyProjects\Clonning of apps\lmswitch\config.toml""#
        );
        assert_eq!(command_line(&exe, None), r#""C:\MyProjects\Clonning of apps\lmswitch\lmswitch.exe""#);
    }

    #[test]
    fn paths_become_absolute_without_the_verbatim_prefix() {
        let a = absolute(Path::new(r"scripts\manual-test.config.toml"));
        assert!(a.is_absolute());
        assert!(!a.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(absolute(Path::new(r"\\?\C:\x\y.toml")), PathBuf::from(r"C:\x\y.toml"));
    }

    fn scratch(tag: &str) -> (String, String) {
        let id = std::process::id();
        (format!(r"Software\lmswitch-test-{tag}-{id}\Run"), format!(r"Software\lmswitch-test-{tag}-{id}\Approved"))
    }

    fn cleanup(run: &str, approved: &str) {
        for k in [run, approved] {
            delete_key(k);
        }
        // the parent "Software\lmswitch-test-..." key
        if let Some((parent, _)) = run.rsplit_once('\\') {
            delete_key(parent);
        }
    }

    #[test]
    fn windows_startup_switch_turns_the_tick_off() {
        let (run, approved) = scratch("approved");
        assert_eq!(state_in(&run, &approved), State::Off);
        write_value(&run, VALUE, "x").unwrap();
        assert_eq!(state_in(&run, &approved), State::RunKey, "no marker = enabled");
        write_binary(&approved, VALUE, &[0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(state_in(&run, &approved), State::RunKey, "02 = enabled");
        write_binary(&approved, VALUE, &[0x03, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(state_in(&run, &approved), State::Off, "03 = switched off in Settings or Task Manager");
        write_binary(&approved, VALUE, &[0x06, 0, 0, 0]);
        assert_eq!(state_in(&run, &approved), State::RunKey, "06 = enabled too");
        write_binary(&approved, VALUE, &[0x07, 0, 0, 0]);
        assert_eq!(state_in(&run, &approved), State::Off, "07 = disabled too");
        cleanup(&run, &approved);
    }

    #[test]
    fn toggle_on_clears_a_disabled_marker_and_off_removes_both() {
        let (run, approved) = scratch("toggle");
        write_value(&run, VALUE, "old").unwrap();
        write_binary(&approved, VALUE, &[0x03, 0, 0, 0]);
        assert_eq!(state_in(&run, &approved), State::Off);
        // turning it on must not leave the entry disabled
        toggle_in(&run, &approved, || Ok("new cmd".into())).unwrap();
        assert_eq!(read_value(&run, VALUE).as_deref(), Some("new cmd"));
        assert_eq!(read_raw(&approved, VALUE), None);
        assert_eq!(state_in(&run, &approved), State::RunKey);
        // turning it off removes the value (and any marker)
        write_binary(&approved, VALUE, &[0x02, 0, 0, 0]);
        toggle_in(&run, &approved, || unreachable!()).unwrap();
        assert_eq!(read_value(&run, VALUE), None);
        assert_eq!(read_raw(&approved, VALUE), None);
        assert_eq!(state_in(&run, &approved), State::Off);
        cleanup(&run, &approved);
    }

    #[test]
    fn a_failing_command_line_leaves_the_registry_alone() {
        let (run, approved) = scratch("fail");
        assert!(toggle_in(&run, &approved, || Err("no exe".into())).is_err());
        assert_eq!(read_value(&run, VALUE), None);
        cleanup(&run, &approved);
    }

    /// The registry helpers against a throw-away key (never the real Run key).
    #[test]
    fn registry_value_round_trip() {
        let key = format!(r"Software\lmswitch-test-{}", std::process::id());
        assert_eq!(read_value(&key, VALUE), None);
        let text = r#""C:\Program Files\lm switch\lmswitch.exe" --config "C:\Users\Руслан\config.toml""#;
        write_value(&key, VALUE, text).unwrap();
        assert_eq!(read_value(&key, VALUE).as_deref(), Some(text), "unicode and quotes survive");
        write_value(&key, VALUE, "second").unwrap();
        assert_eq!(read_value(&key, VALUE).as_deref(), Some("second"), "overwrite");
        delete_value(&key, VALUE).unwrap();
        assert_eq!(read_value(&key, VALUE), None);
        delete_value(&key, VALUE).unwrap(); // removing twice is fine
        delete_key(&key);
    }
}
