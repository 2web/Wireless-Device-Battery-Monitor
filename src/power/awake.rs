//! Gaming keeps the PC awake: no sleep, no screen-off (thread execution state)
//! and no disk power-down (the active scheme's DISKIDLE, restored afterwards).

use super::windows_levers::powrprof;
use crate::model::DiskSaved;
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

/// `(scheme and value to write, saved original)` for the disk timeout; `active`
/// is the active scheme with its `current` value.
pub fn disk_step(
    gaming: bool,
    saved: Option<DiskSaved>,
    active: &str,
    current: DiskIdle,
) -> (Option<(String, DiskIdle)>, Option<DiskSaved>) {
    match (gaming, saved) {
        // Already "never": there is no user value to keep.
        (true, None) if current == NEVER => (None, None),
        (true, None) => (
            Some((active.into(), NEVER)),
            Some(DiskSaved {
                scheme: active.into(),
                ac: current.0,
                dc: current.1,
            }),
        ),
        (true, Some(s)) => {
            let write = (s.scheme == active && current != NEVER).then(|| (active.into(), NEVER));
            (write, Some(s))
        }
        (false, Some(s)) => {
            let scheme = if s.scheme.is_empty() {
                active.into()
            } else {
                s.scheme.clone()
            };
            (Some((scheme, (s.ac, s.dc))), None)
        }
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

pub fn guid_hex(g: &GUID) -> String {
    let tail = u64::from_be_bytes(g.data4);
    format!("{:08x}{:04x}{:04x}{tail:016x}", g.data1, g.data2, g.data3)
}

pub fn parse_guid(s: &str) -> Option<GUID> {
    (s.len() == 32)
        .then(|| u128::from_str_radix(s, 16).ok())
        .flatten()
        .map(GUID::from_u128)
}

/// The active power scheme (copied; the system's buffer is freed).
pub fn active_scheme() -> Result<GUID, String> {
    let get = powrprof(b"PowerGetActiveScheme\0").ok_or("PowerGetActiveScheme")?;
    let get: GetActive = unsafe { std::mem::transmute(get) };
    let mut scheme: *mut GUID = std::ptr::null_mut();
    let rc = unsafe { get(std::ptr::null_mut(), &mut scheme) };
    if rc != 0 || scheme.is_null() {
        return Err(format!("PowerGetActiveScheme: {rc}"));
    }
    let g = unsafe { *scheme };
    unsafe { LocalFree(scheme as HLOCAL) };
    Ok(g)
}

pub fn read_disk_idle(scheme: &GUID) -> Result<DiskIdle, String> {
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
}

/// Write into `scheme`; re-activated (so it takes effect) only if it is the active one.
pub fn write_disk_idle(scheme: &GUID, (ac, dc): DiskIdle) -> Result<(), String> {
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
    if active_scheme().is_ok_and(|a| guid_hex(&a) == guid_hex(scheme)) {
        let set = powrprof(b"PowerSetActiveScheme\0").ok_or("PowerSetActiveScheme")?;
        let set: SetActive = unsafe { std::mem::transmute(set) };
        match unsafe { set(std::ptr::null_mut(), scheme) } {
            0 => {}
            rc => return Err(format!("PowerSetActiveScheme: {rc}")),
        }
    }
    Ok(())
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
pub fn sync(gaming: bool, saved: Option<DiskSaved>) -> Option<DiskSaved> {
    keep_awake(gaming);
    let step = || -> Result<Option<DiskSaved>, String> {
        let active = active_scheme()?;
        let current = read_disk_idle(&active)?;
        let (write, next) = disk_step(gaming, saved.clone(), &guid_hex(&active), current);
        if let Some((scheme, value)) = write {
            let g = parse_guid(&scheme).ok_or("bad saved scheme")?;
            write_disk_idle(&g, value)?;
        }
        Ok(next)
    };
    step().unwrap_or_else(|e| {
        eprintln!("Disk timeout: {e}");
        saved.clone()
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Prints the active scheme's disk timeout (read only); `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_read_disk_idle() {
        println!(
            "disk idle {:?}",
            active_scheme().and_then(|g| read_disk_idle(&g))
        );
    }

    /// Writes "never", reads it back, restores the original; `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_disk_roundtrip() {
        let g = active_scheme().unwrap();
        let before = read_disk_idle(&g).unwrap();
        write_disk_idle(&g, NEVER).unwrap();
        let during = read_disk_idle(&g).unwrap();
        write_disk_idle(&g, before).unwrap();
        println!(
            "disk idle {before:?} -> {during:?} -> {:?}",
            read_disk_idle(&g)
        );
        assert_eq!(during, NEVER);
    }

    #[test]
    fn scheme_guid_survives_prefs() {
        let balanced = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);
        let hex = guid_hex(&balanced);
        assert_eq!(hex, "381b4222f69441f09685ff5bb260df2e");
        assert_eq!(parse_guid(&hex).map(|g| guid_hex(&g)), Some(hex));
        assert!(parse_guid("nope").is_none());
    }

    #[test]
    fn disk_is_saved_with_its_scheme_and_restored_there() {
        let saved = |scheme: &str| {
            Some(DiskSaved {
                scheme: scheme.into(),
                ac: 30,
                dc: 30,
            })
        };
        // Entering Gaming: remember the scheme and its values, write "never".
        assert_eq!(
            disk_step(true, None, "bal", (30, 30)),
            (Some(("bal".into(), NEVER)), saved("bal"))
        );
        // Already "never" with nothing saved: nothing to restore later.
        assert_eq!(disk_step(true, None, "bal", NEVER), (None, None));
        // Still Gaming, changed back in the same scheme: write again.
        assert_eq!(
            disk_step(true, saved("bal"), "bal", (60, 30)),
            (Some(("bal".into(), NEVER)), saved("bal"))
        );
        // Still Gaming, another scheme is active now: leave it alone.
        assert_eq!(
            disk_step(true, saved("bal"), "high", (30, 30)),
            (None, saved("bal"))
        );
        // Leaving Gaming: restore into the scheme it came from, whatever is active.
        assert_eq!(
            disk_step(false, saved("bal"), "high", NEVER),
            (Some(("bal".into(), (30, 30))), None)
        );
        assert_eq!(disk_step(false, None, "bal", (30, 30)), (None, None));
        // A legacy value without a scheme goes back into the active one.
        let legacy = Some(DiskSaved {
            scheme: String::new(),
            ac: 30,
            dc: 30,
        });
        assert_eq!(
            disk_step(true, legacy.clone(), "bal", NEVER),
            (None, legacy.clone())
        );
        assert_eq!(
            disk_step(false, legacy, "bal", NEVER),
            (Some(("bal".into(), (30, 30))), None)
        );
    }
}
