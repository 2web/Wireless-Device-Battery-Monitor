//! Gaming keeps the PC awake: no sleep, no screen-off (thread execution state)
//! and no disk power-down (the active scheme's DISKIDLE, restored afterwards).

use super::windows_levers::powrprof;
use windows_sys::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        System::Power::{
            ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
        },
    },
    core::GUID,
};

/// DISKIDLE (AC, DC) seconds; 0 = never turn the disk off.
pub type DiskIdle = (u32, u32);
pub const NEVER: DiskIdle = (0, 0);

const SUB_DISK: GUID = GUID::from_u128(0x0012ee47_9041_4b5d_9b77_535fba8b1442);
const DISK_IDLE: GUID = GUID::from_u128(0x6738e2c4_e8a5_4a42_b16a_e040e769756e);

/// `(value to write, saved original)` for the disk timeout.
pub fn disk_step(
    gaming: bool,
    saved: Option<DiskIdle>,
    current: DiskIdle,
) -> (Option<DiskIdle>, Option<DiskIdle>) {
    match (gaming, saved) {
        (true, None) => (Some(NEVER), Some(current)),
        (true, Some(s)) => ((current != NEVER).then_some(NEVER), Some(s)),
        (false, Some(s)) => (Some(s), None),
        (false, None) => (None, None),
    }
}

type GetActive = unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut GUID) -> u32;
type ReadIndex = unsafe extern "system" fn(
    *mut core::ffi::c_void,
    *const GUID,
    *const GUID,
    *const GUID,
    *mut u32,
) -> u32;
type WriteIndex = unsafe extern "system" fn(
    *mut core::ffi::c_void,
    *const GUID,
    *const GUID,
    *const GUID,
    u32,
) -> u32;
type SetActive = unsafe extern "system" fn(*mut core::ffi::c_void, *const GUID) -> u32;

/// Run `f` with the active scheme GUID.
fn with_active<T>(f: impl FnOnce(&GUID) -> Result<T, String>) -> Result<T, String> {
    let get = powrprof(b"PowerGetActiveScheme\0").ok_or("PowerGetActiveScheme")?;
    let get: GetActive = unsafe { std::mem::transmute(get) };
    let mut scheme: *mut GUID = std::ptr::null_mut();
    let rc = unsafe { get(std::ptr::null_mut(), &mut scheme) };
    if rc != 0 || scheme.is_null() {
        return Err(format!("PowerGetActiveScheme: {rc}"));
    }
    let out = f(unsafe { &*scheme });
    unsafe { LocalFree(scheme as HLOCAL) };
    out
}

pub fn read_disk_idle() -> Result<DiskIdle, String> {
    with_active(|scheme| {
        let mut out = [0u32; 2];
        for (i, name) in [&b"PowerReadACValueIndex\0"[..], b"PowerReadDCValueIndex\0"]
            .iter()
            .enumerate()
        {
            let f = powrprof(name).ok_or("PowerRead*ValueIndex")?;
            let f: ReadIndex = unsafe { std::mem::transmute(f) };
            let rc = unsafe {
                f(
                    std::ptr::null_mut(),
                    scheme,
                    &SUB_DISK,
                    &DISK_IDLE,
                    &mut out[i],
                )
            };
            if rc != 0 {
                return Err(format!("PowerRead*ValueIndex: {rc}"));
            }
        }
        Ok((out[0], out[1]))
    })
}

pub fn write_disk_idle((ac, dc): DiskIdle) -> Result<(), String> {
    with_active(|scheme| {
        for (name, v) in [
            (&b"PowerWriteACValueIndex\0"[..], ac),
            (b"PowerWriteDCValueIndex\0", dc),
        ] {
            let f = powrprof(name).ok_or("PowerWrite*ValueIndex")?;
            let f: WriteIndex = unsafe { std::mem::transmute(f) };
            let rc = unsafe { f(std::ptr::null_mut(), scheme, &SUB_DISK, &DISK_IDLE, v) };
            if rc != 0 {
                return Err(format!("PowerWrite*ValueIndex: {rc}"));
            }
        }
        // Re-activating the scheme makes the new value take effect.
        let set = powrprof(b"PowerSetActiveScheme\0").ok_or("PowerSetActiveScheme")?;
        let set: SetActive = unsafe { std::mem::transmute(set) };
        match unsafe { set(std::ptr::null_mut(), scheme) } {
            0 => Ok(()),
            rc => Err(format!("PowerSetActiveScheme: {rc}")),
        }
    })
}

/// Call on a long-lived thread: the request lasts until the next call or thread exit.
pub fn keep_awake(on: bool) {
    let flags = if on {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    unsafe { SetThreadExecutionState(flags) };
}

/// Bring sleep/screen/disk in line with `gaming`; returns the saved disk value to persist.
pub fn sync(gaming: bool, saved: Option<DiskIdle>) -> Option<DiskIdle> {
    keep_awake(gaming);
    let current = match read_disk_idle() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Disk timeout: {e}");
            return saved;
        }
    };
    let (write, next) = disk_step(gaming, saved, current);
    match write.map(write_disk_idle) {
        Some(Err(e)) => {
            eprintln!("Disk timeout: {e}");
            saved
        }
        _ => next,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prints the active scheme's disk timeout (read only); `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_read_disk_idle() {
        println!("disk idle {:?}", read_disk_idle());
    }

    /// Writes "never", reads it back, restores the original; `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_disk_roundtrip() {
        let before = read_disk_idle().unwrap();
        write_disk_idle(NEVER).unwrap();
        let during = read_disk_idle().unwrap();
        write_disk_idle(before).unwrap();
        println!(
            "disk idle {before:?} -> {during:?} -> {:?}",
            read_disk_idle()
        );
        assert_eq!(during, NEVER);
    }

    #[test]
    fn disk_is_saved_once_and_restored_on_leaving_gaming() {
        // Entering Gaming: remember the user's (AC, DC) values, write "never".
        assert_eq!(
            disk_step(true, None, (30, 30)),
            (Some(NEVER), Some((30, 30)))
        );
        // Still Gaming, someone changed it back: write again, keep the original.
        assert_eq!(
            disk_step(true, Some((30, 30)), (60, 30)),
            (Some(NEVER), Some((30, 30)))
        );
        // Still Gaming and already "never": nothing to write.
        assert_eq!(
            disk_step(true, Some((30, 30)), NEVER),
            (None, Some((30, 30)))
        );
        // Leaving Gaming (or the next start after a crash): write the original back.
        assert_eq!(
            disk_step(false, Some((30, 30)), NEVER),
            (Some((30, 30)), None)
        );
        // Never touched: nothing.
        assert_eq!(disk_step(false, None, (30, 30)), (None, None));
    }
}
