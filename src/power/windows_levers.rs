//! Windows levers: power mode overlay, built-in display refresh rate, and
//! external display detection.

use crate::power::{Overlay, Refresh};
use windows_sys::{
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_MODE_INFO,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
            DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo,
            GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
        },
        Foundation::{ERROR_SUCCESS, LocalFree},
        Graphics::Gdi::{
            CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
            DM_DISPLAYFREQUENCY, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
        },
        System::{
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Power::PowerGetActiveScheme,
        },
    },
    core::GUID,
};

const EFFICIENCY: GUID = GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a);
const PERFORMANCE: GUID = GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238);
const BALANCED_OVERLAY: GUID = GUID::from_u128(0);
const BALANCED_SCHEME: GUID = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);

pub fn overlay_guid(o: Overlay) -> GUID {
    match o {
        Overlay::Efficiency => EFFICIENCY,
        Overlay::Balanced => BALANCED_OVERLAY,
        Overlay::Performance => PERFORMANCE,
    }
}

fn same(a: &GUID, b: &GUID) -> bool {
    (a.data1, a.data2, a.data3, a.data4) == (b.data1, b.data2, b.data3, b.data4)
}

pub fn overlay_of(g: &GUID) -> Option<Overlay> {
    [Overlay::Efficiency, Overlay::Balanced, Overlay::Performance]
        .into_iter()
        .find(|o| same(&overlay_guid(*o), g))
}

/// The overlay functions are exported by powrprof.dll but not by its import library.
pub(super) fn powrprof(name: &[u8]) -> Option<unsafe extern "system" fn() -> isize> {
    let dll: Vec<u16> = "powrprof.dll".encode_utf16().chain([0]).collect();
    unsafe {
        // System32 only: never a powrprof.dll planted next to the exe.
        let h = LoadLibraryExW(
            dll.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if h.is_null() {
            return None;
        }
        GetProcAddress(h, name.as_ptr())
    }
}

pub fn set_overlay(o: Overlay) -> Result<(), String> {
    let f = powrprof(b"PowerSetActiveOverlayScheme\0").ok_or("PowerSetActiveOverlayScheme")?;
    let f: unsafe extern "system" fn(GUID) -> u32 = unsafe { std::mem::transmute(f) };
    match unsafe { f(overlay_guid(o)) } {
        0 => Ok(()),
        e => Err(format!("PowerSetActiveOverlayScheme: {e}")),
    }
}

pub fn get_overlay() -> Result<Overlay, String> {
    let f =
        powrprof(b"PowerGetEffectiveOverlayScheme\0").ok_or("PowerGetEffectiveOverlayScheme")?;
    let f: unsafe extern "system" fn(*mut GUID) -> u32 = unsafe { std::mem::transmute(f) };
    let mut g = BALANCED_OVERLAY;
    match unsafe { f(&mut g) } {
        0 => overlay_of(&g).ok_or_else(|| "unknown overlay".into()),
        e => Err(format!("PowerGetEffectiveOverlayScheme: {e}")),
    }
}

/// Overlays only apply on top of the built-in Balanced scheme.
pub fn balanced_scheme_active() -> bool {
    let mut p: *mut GUID = std::ptr::null_mut();
    unsafe {
        if PowerGetActiveScheme(std::ptr::null_mut(), &mut p) != ERROR_SUCCESS || p.is_null() {
            return false;
        }
        let ok = same(&*p, &BALANCED_SCHEME);
        LocalFree(p.cast());
        ok
    }
}

/// Refresh rate to use among `(width, height, hz)` modes at `current` resolution.
pub fn pick_refresh(modes: &[(u32, u32, u32)], current: (u32, u32), r: Refresh) -> Option<u32> {
    let mut at = modes.iter().filter(|m| (m.0, m.1) == current).map(|m| m.2);
    match r {
        Refresh::Hz60 => at.find(|hz| *hz == 60),
        Refresh::Max => at.max(),
    }
}

pub fn is_internal(tech: i32) -> bool {
    [
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
    ]
    .contains(&tech)
}

/// Active display paths: (output technology, GDI source name like `\\.\DISPLAY1`).
fn active_paths() -> Vec<(i32, Vec<u16>)> {
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut paths = vec![std::mem::zeroed::<DISPLAYCONFIG_PATH_INFO>(); np as usize];
        let mut modes = vec![std::mem::zeroed::<DISPLAYCONFIG_MODE_INFO>(); nm as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            std::ptr::null_mut(),
        ) != ERROR_SUCCESS
        {
            return Vec::new();
        }
        paths.truncate(np as usize);
        paths
            .iter()
            .map(|p| {
                let mut src: DISPLAYCONFIG_SOURCE_DEVICE_NAME = std::mem::zeroed();
                src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
                src.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
                src.header.adapterId = p.sourceInfo.adapterId;
                src.header.id = p.sourceInfo.id;
                DisplayConfigGetDeviceInfo(&mut src.header);
                let name = src.viewGdiDeviceName;
                let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
                let mut name = name[..len].to_vec();
                name.push(0);
                (p.targetInfo.outputTechnology, name)
            })
            .collect()
    }
}

pub fn external_display_connected() -> bool {
    active_paths().iter().any(|(tech, _)| !is_internal(*tech))
}

fn internal_name() -> Option<Vec<u16>> {
    active_paths()
        .into_iter()
        .find(|(tech, _)| is_internal(*tech))
        .map(|(_, n)| n)
}

fn devmode() -> DEVMODEW {
    let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
    dm.dmSize = size_of::<DEVMODEW>() as u16;
    dm
}

fn current_mode(name: &[u16]) -> Option<DEVMODEW> {
    let mut dm = devmode();
    (unsafe { EnumDisplaySettingsW(name.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) } != 0)
        .then_some(dm)
}

fn all_modes(name: &[u16]) -> Vec<(u32, u32, u32)> {
    let mut out = Vec::new();
    let mut dm = devmode();
    let mut i = 0;
    while unsafe { EnumDisplaySettingsW(name.as_ptr(), i, &mut dm) } != 0 {
        out.push((dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency));
        i += 1;
    }
    out
}

/// Built-in display present (the refresh lever takes part).
pub fn internal_display() -> bool {
    internal_name().is_some()
}

#[cfg(test)]
pub fn current_refresh() -> Option<u32> {
    current_mode(&internal_name()?).map(|dm| dm.dmDisplayFrequency)
}

/// Whether the built-in display currently runs at the rate `r` asks for.
pub fn refresh_matches(r: Refresh) -> Option<bool> {
    let name = internal_name()?;
    let cur = current_mode(&name)?;
    let want = pick_refresh(&all_modes(&name), (cur.dmPelsWidth, cur.dmPelsHeight), r)?;
    Some(cur.dmDisplayFrequency == want)
}

pub fn set_refresh(r: Refresh) -> Result<(), String> {
    let name = internal_name().ok_or("no built-in display")?;
    let mut dm = current_mode(&name).ok_or("EnumDisplaySettings")?;
    let hz = pick_refresh(&all_modes(&name), (dm.dmPelsWidth, dm.dmPelsHeight), r)
        .ok_or("refresh rate not available")?;
    if dm.dmDisplayFrequency == hz {
        return Ok(());
    }
    dm.dmDisplayFrequency = hz;
    dm.dmFields = DM_DISPLAYFREQUENCY;
    let rc = unsafe {
        ChangeDisplaySettingsExW(
            name.as_ptr(),
            &dm,
            std::ptr::null_mut(),
            CDS_UPDATEREGISTRY,
            std::ptr::null(),
        )
    };
    if rc == DISP_CHANGE_SUCCESSFUL {
        Ok(())
    } else {
        Err(format!("ChangeDisplaySettingsEx: {rc}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::power::{Overlay, Refresh};

    #[test]
    fn overlay_guids_roundtrip() {
        for o in [Overlay::Efficiency, Overlay::Balanced, Overlay::Performance] {
            assert_eq!(overlay_of(&overlay_guid(o)), Some(o));
        }
    }

    #[test]
    fn refresh_choice_at_current_resolution() {
        let m = [
            (1920, 1080, 144),
            (1920, 1080, 60),
            (1920, 1080, 120),
            (1280, 720, 165),
        ];
        assert_eq!(pick_refresh(&m, (1920, 1080), Refresh::Hz60), Some(60));
        assert_eq!(pick_refresh(&m, (1920, 1080), Refresh::Max), Some(144));
        assert_eq!(
            pick_refresh(&[(1920, 1080, 144)], (1920, 1080), Refresh::Hz60),
            None
        );
    }

    #[test]
    fn internal_output_technologies() {
        use windows_sys::Win32::Devices::Display::*;
        assert!(is_internal(DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL));
        assert!(is_internal(
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
        ));
        assert!(!is_internal(DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI));
    }

    /// Prints live values; `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_read() {
        println!("overlay {:?}", get_overlay());
        println!("balanced scheme {}", balanced_scheme_active());
        println!(
            "refresh {:?} max? {:?}",
            current_refresh(),
            refresh_matches(Refresh::Max)
        );
        println!("external {}", external_display_connected());
    }
}
