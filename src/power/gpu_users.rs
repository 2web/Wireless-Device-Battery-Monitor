//! Processes using the discrete GPU, from the PDH `GPU Engine` counter instances
//! (`pid_<pid>_luid_0x<high>_0x<low>_phys_..._engtype_...`). An instance exists
//! for every process holding a device on that adapter, i.e. keeping it awake.

use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::{
        Performance::{PDH_MORE_DATA, PERF_DETAIL_WIZARD, PdhEnumObjectItemsW},
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    },
};

/// `(pid, luid)` of one `GPU Engine` instance name.
pub fn parse_instance(name: &str) -> Option<(u32, u64)> {
    let rest = name.strip_prefix("pid_")?;
    let (pid, rest) = rest.split_once("_luid_0x")?;
    let (high, rest) = rest.split_once("_0x")?;
    let low = rest.split('_').next()?;
    let pid = pid.parse().ok()?;
    let high = u64::from_str_radix(high, 16).ok()?;
    let low = u64::from_str_radix(low, 16).ok()?;
    Some((pid, high << 32 | low))
}

/// Distinct pids with an engine instance on adapter `luid`, sorted.
pub fn pids_on(instances: &[String], luid: u64) -> Vec<u32> {
    let mut pids: Vec<u32> = instances
        .iter()
        .filter_map(|n| parse_instance(n))
        .filter(|(_, l)| *l == luid)
        .map(|(p, _)| p)
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

fn engine_instances() -> Result<Vec<String>, String> {
    let object: Vec<u16> = "GPU Engine".encode_utf16().chain([0]).collect();
    let (mut nc, mut ni) = (0u32, 0u32);
    unsafe {
        let rc = PdhEnumObjectItemsW(
            std::ptr::null(),
            std::ptr::null(),
            object.as_ptr(),
            std::ptr::null_mut(),
            &mut nc,
            std::ptr::null_mut(),
            &mut ni,
            PERF_DETAIL_WIZARD,
            0,
        );
        if rc as u32 != PDH_MORE_DATA || ni == 0 {
            return Err(format!("PdhEnumObjectItems: {:#x}", rc as u32));
        }
        let mut counters = vec![0u16; nc as usize];
        let mut instances = vec![0u16; ni as usize];
        if PdhEnumObjectItemsW(
            std::ptr::null(),
            std::ptr::null(),
            object.as_ptr(),
            counters.as_mut_ptr(),
            &mut nc,
            instances.as_mut_ptr(),
            &mut ni,
            PERF_DETAIL_WIZARD,
            0,
        ) != 0
        {
            return Err("PdhEnumObjectItems".into());
        }
        Ok(instances
            .split(|c| *c == 0)
            .filter(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect())
    }
}

fn process_name(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let file = path.rsplit('\\').next()?;
        Some(file.strip_suffix(".exe").unwrap_or(file).to_owned())
    }
}

/// Names of processes holding the discrete GPU, without this app and `dwm`
/// (`pid N` when the name cannot be read). `Err`: the users cannot be checked.
pub fn dgpu_users() -> Result<Vec<String>, String> {
    let luid = crate::sensors::d3dkmt::discrete_luid().ok_or("no discrete GPU LUID")?;
    let me = std::process::id();
    let mut names: Vec<String> = pids_on(&engine_instances()?, luid)
        .into_iter()
        .filter(|p| *p != me)
        .map(|p| process_name(p).unwrap_or_else(|| format!("pid {p}")))
        .filter(|n| !n.eq_ignore_ascii_case("dwm"))
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gpu_engine_instances() {
        assert_eq!(
            parse_instance("pid_1234_luid_0x00000000_0x0000FAB3_phys_0_eng_0_engtype_3D"),
            Some((1234, 0xFAB3))
        );
        assert_eq!(
            parse_instance("pid_7_luid_0x00000001_0x00000002_phys_0_eng_1_engtype_Copy"),
            Some((7, 0x1_0000_0002))
        );
        assert_eq!(parse_instance("_Total"), None);
    }

    #[test]
    fn pids_for_one_adapter() {
        let names = [
            "pid_5_luid_0x00000000_0x0000FAB3_phys_0_eng_0_engtype_3D",
            "pid_5_luid_0x00000000_0x0000FAB3_phys_0_eng_1_engtype_Copy",
            "pid_9_luid_0x00000000_0x0000F6C1_phys_0_eng_0_engtype_3D",
            "pid_3_luid_0x00000000_0x0000FAB3_phys_0_eng_0_engtype_3D",
        ]
        .map(String::from);
        assert_eq!(pids_on(&names, 0xFAB3), vec![3, 5]);
    }

    /// Prints live values; `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_users() {
        println!("luid {:x?}", crate::sensors::d3dkmt::discrete_luid());
        println!("users {:?}", dgpu_users());
    }
}
