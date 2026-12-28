//! Disabling and restoring Armoury Crate so it stops overriding the power
//! modes. Changing services needs admin rights: the tray app starts an
//! elevated copy of itself with `--disable-armoury-crate` / `--restore-armoury-crate`.
//!
//! Only Armoury Crate's own parts are touched; the other ASUS services (Fn keys
//! for brightness/volume, touchpad, switch) keep running.

use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError, WAIT_OBJECT_0},
    System::{
        Services::{
            ChangeServiceConfigW, CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW,
            QueryServiceStatus, SC_MANAGER_CONNECT, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG,
            SERVICE_CONTROL_STOP, SERVICE_DISABLED, SERVICE_NO_CHANGE, SERVICE_QUERY_STATUS,
            SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS, SERVICE_STOP, StartServiceW,
        },
        SystemInformation::GetSystemDirectoryW,
        Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
    },
    UI::{
        Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
        WindowsAndMessaging::SW_HIDE,
    },
};

/// Armoury Crate's services (stopped and disabled).
pub const SERVICES: &[&str] = &["ArmouryCrateControlInterface"];
/// Armoury Crate's scheduled tasks (disabled).
pub const TASKS: &[&str] = &["ArmourySocketServer"];
/// Armoury Crate's background processes (ended).
pub const PROCESSES: &[&str] = &["ArmouryCrateKeyControl.exe"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Disable,
    Restore,
}

pub fn parse_flag(arg: &str) -> Option<Action> {
    match arg {
        "--disable-armoury-crate" => Some(Action::Disable),
        "--restore-armoury-crate" => Some(Action::Restore),
        _ => None,
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Run `f` with an open service handle having `access`.
fn with_service<T>(
    name: &str,
    scm_access: u32,
    access: u32,
    f: impl FnOnce(*mut core::ffi::c_void) -> T,
) -> Option<T> {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), scm_access);
        if scm.is_null() {
            return None;
        }
        let svc = OpenServiceW(scm, wide(name).as_ptr(), access);
        let out = (!svc.is_null()).then(|| f(svc));
        if !svc.is_null() {
            CloseServiceHandle(svc);
        }
        CloseServiceHandle(scm);
        out
    }
}

/// Any Armoury Crate service running (no admin rights needed).
pub fn running() -> bool {
    SERVICES.iter().any(|name| {
        with_service(
            name,
            SC_MANAGER_CONNECT,
            SERVICE_QUERY_STATUS,
            |svc| unsafe {
                let mut st: SERVICE_STATUS = std::mem::zeroed();
                QueryServiceStatus(svc, &mut st) != 0 && st.dwCurrentState == SERVICE_RUNNING
            },
        )
        .unwrap_or(false)
    })
}

fn system_exe(name: &str) -> String {
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    format!("{}\\{name}", String::from_utf16_lossy(&buf[..n]))
}

fn run_system(exe: &str, args: &[&str]) -> Result<(), String> {
    let st = std::process::Command::new(system_exe(exe))
        .args(args)
        .output()
        .map_err(|e| format!("{exe}: {e}"))?;
    if st.status.success() {
        Ok(())
    } else {
        Err(format!("{exe} {args:?}: {}", st.status))
    }
}

const ALL_ACCESS: u32 = 0x000F_003F; // SC_MANAGER_ALL_ACCESS

fn set_service(name: &str, start: u32) -> Result<(), String> {
    let access = SERVICE_CHANGE_CONFIG | SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS;
    with_service(name, ALL_ACCESS, access, |svc| unsafe {
        let none = std::ptr::null();
        if ChangeServiceConfigW(
            svc,
            SERVICE_NO_CHANGE,
            start,
            SERVICE_NO_CHANGE,
            none,
            none,
            std::ptr::null_mut(),
            none,
            none,
            none,
            none,
        ) == 0
        {
            return Err(format!("ChangeServiceConfig {name}: {}", GetLastError()));
        }
        let mut st: SERVICE_STATUS = std::mem::zeroed();
        if start == SERVICE_DISABLED {
            ControlService(svc, SERVICE_CONTROL_STOP, &mut st);
        } else {
            StartServiceW(svc, 0, std::ptr::null());
        }
        Ok(())
    })
    .unwrap_or_else(|| Err(format!("OpenService {name}")))
}

/// Elevated: stop and disable Armoury Crate's parts.
pub fn disable() -> Result<(), String> {
    let mut errors = Vec::new();
    for s in SERVICES {
        if let Err(e) = set_service(s, SERVICE_DISABLED) {
            errors.push(e);
        }
    }
    for t in TASKS {
        // Missing task: nothing to disable.
        let _ = run_system("schtasks.exe", &["/Change", "/TN", t, "/Disable"]);
    }
    for p in PROCESSES {
        let _ = run_system("taskkill.exe", &["/F", "/IM", p]);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Elevated: re-enable and start Armoury Crate's parts.
pub fn restore() -> Result<(), String> {
    let mut errors = Vec::new();
    for s in SERVICES {
        if let Err(e) = set_service(s, SERVICE_AUTO_START) {
            errors.push(e);
        }
    }
    for t in TASKS {
        let _ = run_system("schtasks.exe", &["/Change", "/TN", t, "/Enable"]);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// For `main`: handle an Armoury flag, returning the process exit code.
pub fn cli(arg: &str) -> Option<i32> {
    let result = match parse_flag(arg)? {
        Action::Disable => disable(),
        Action::Restore => restore(),
    };
    Some(match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    })
}

/// Start this exe elevated with `arg` and wait. `Ok(false)`: the user declined UAC.
pub fn run_elevated(arg: &str) -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let file = wide(&exe.to_string_lossy());
    let verb = wide("runas");
    let params = wide(arg);
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 {
            return match GetLastError() {
                ERROR_CANCELLED => Ok(false),
                e => Err(format!("ShellExecuteEx: {e}")),
            };
        }
        if info.hProcess.is_null() {
            return Err("no process".into());
        }
        let waited = WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        if waited != WAIT_OBJECT_0 {
            return Err("wait failed".into());
        }
        if code == 0 {
            Ok(true)
        } else {
            Err(format!("exit code {code}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_recognises_only_armoury_flags() {
        assert_eq!(parse_flag("--disable-armoury-crate"), Some(Action::Disable));
        assert_eq!(parse_flag("--restore-armoury-crate"), Some(Action::Restore));
        assert_eq!(parse_flag("--preview"), None);
    }

    /// Prints whether Armoury Crate runs (no admin); `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_running() {
        println!("armoury running {}", running());
    }

    #[test]
    fn fn_keys_services_are_never_touched() {
        for keep in [
            "ASUSOptimization",
            "AsusAppService",
            "AsusSwitch",
            "AsusPTPService",
        ] {
            assert!(!SERVICES.iter().any(|s| s.eq_ignore_ascii_case(keep)));
        }
    }
}
