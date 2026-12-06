//! GPU temperature and fan speed from the WDDM driver (`D3DKMTQueryAdapterInfo`,
//! `KMTQAITYPE_ADAPTERPERFDATA`), the same source Task Manager uses. Works for any
//! vendor and never initialises a GPU API, so it does not wake a sleeping dGPU.

use super::Value;
use std::collections::HashSet;
use std::ffi::c_void;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdapterReading {
    pub luid: u64,
    pub software: bool,
    pub hybrid_discrete: bool,
    /// Tenths of °C; 0 = no sensor or GPU asleep.
    pub temp_dc: u32,
    pub fan_rpm: u32,
}

/// Remembers which adapters have ever reported a temperature (and a fan), so a
/// later 0 means "asleep" for those and is never shown for sensorless ones.
#[derive(Default)]
pub struct GpuTracker {
    seen: HashSet<u64>,
    fans: HashSet<u64>,
}

impl GpuTracker {
    /// Returns `(gpu_temp, gpu_fan)`.
    pub fn update(&mut self, adapters: &[AdapterReading]) -> (Option<Value>, Option<Value>) {
        let real = || adapters.iter().filter(|a| !a.software);
        for a in real() {
            if a.temp_dc > 0 {
                self.seen.insert(a.luid);
            }
            if a.fan_rpm > 0 {
                self.fans.insert(a.luid);
            }
        }
        let candidates = || real().filter(|a| self.seen.contains(&a.luid));
        let chosen = candidates()
            .filter(|a| a.hybrid_discrete)
            .max_by_key(|a| a.temp_dc)
            .or_else(|| candidates().max_by_key(|a| a.temp_dc));
        let Some(a) = chosen else {
            return (None, None);
        };
        if a.temp_dc == 0 {
            return (Some(Value::Asleep), None);
        }
        let fan = self.fans.contains(&a.luid).then_some(Value::Rpm(a.fan_rpm));
        (Some(Value::Celsius(a.temp_dc as f32 / 10.0)), fan)
    }
}

#[repr(C)]
struct EnumAdapters2 {
    num_adapters: u32,
    adapters: *mut AdapterInfo,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AdapterInfo {
    h_adapter: u32,
    luid_low: u32,
    luid_high: i32,
    num_of_sources: u32,
    precise_present_regions_preferred: i32,
}

#[repr(C)]
struct QueryAdapterInfo {
    h_adapter: u32,
    kind: i32,
    data: *mut c_void,
    size: u32,
}

#[repr(C)]
struct CloseAdapter {
    h_adapter: u32,
}

const KMTQAITYPE_ADAPTERTYPE: i32 = 15;
const KMTQAITYPE_ADAPTERPERFDATA: i32 = 62;
const SOFTWARE_DEVICE: u32 = 1 << 2;
const HYBRID_DISCRETE: u32 = 1 << 4;

#[link(name = "gdi32")]
unsafe extern "system" {
    fn D3DKMTEnumAdapters2(args: *mut EnumAdapters2) -> i32;
    fn D3DKMTQueryAdapterInfo(args: *const QueryAdapterInfo) -> i32;
    fn D3DKMTCloseAdapter(args: *const CloseAdapter) -> i32;
}

fn query<const N: usize>(h_adapter: u32, kind: i32) -> Option<[u8; N]> {
    let mut buf = [0u8; N];
    let q = QueryAdapterInfo {
        h_adapter,
        kind,
        data: buf.as_mut_ptr().cast(),
        size: N as u32,
    };
    (unsafe { D3DKMTQueryAdapterInfo(&q) } == 0).then_some(buf)
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// Every adapter whose performance data can be read.
pub fn enumerate() -> Vec<AdapterReading> {
    let mut e = EnumAdapters2 {
        num_adapters: 0,
        adapters: std::ptr::null_mut(),
    };
    if unsafe { D3DKMTEnumAdapters2(&mut e) } != 0 || e.num_adapters == 0 {
        return Vec::new();
    }
    let mut infos = vec![AdapterInfo::default(); e.num_adapters as usize];
    e.adapters = infos.as_mut_ptr();
    if unsafe { D3DKMTEnumAdapters2(&mut e) } != 0 {
        return Vec::new();
    }
    infos.truncate(e.num_adapters as usize);
    let mut out = Vec::new();
    for info in &infos {
        let flags = query::<4>(info.h_adapter, KMTQAITYPE_ADAPTERTYPE).map_or(0, |b| u32_at(&b, 0));
        // D3DKMT_ADAPTER_PERFDATA: FanRPM at 48, Temperature (tenths of °C) at 56.
        if let Some(perf) = query::<64>(info.h_adapter, KMTQAITYPE_ADAPTERPERFDATA) {
            out.push(AdapterReading {
                luid: (info.luid_high as u32 as u64) << 32 | info.luid_low as u64,
                software: flags & SOFTWARE_DEVICE != 0,
                hybrid_discrete: flags & HYBRID_DISCRETE != 0,
                temp_dc: u32_at(&perf, 56),
                fan_rpm: u32_at(&perf, 48),
            });
        }
        unsafe {
            D3DKMTCloseAdapter(&CloseAdapter {
                h_adapter: info.h_adapter,
            })
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::Value;

    fn gpu(luid: u64, temp_dc: u32, fan_rpm: u32) -> AdapterReading {
        AdapterReading {
            luid,
            software: false,
            hybrid_discrete: false,
            temp_dc,
            fan_rpm,
        }
    }
    fn dgpu(luid: u64, temp_dc: u32) -> AdapterReading {
        AdapterReading {
            hybrid_discrete: true,
            ..gpu(luid, temp_dc, 0)
        }
    }

    #[test]
    fn laptop_dgpu_temperature_then_sleep() {
        let mut t = GpuTracker::default();
        assert_eq!(
            t.update(&[gpu(1, 0, 0), dgpu(2, 576)]),
            (Some(Value::Celsius(57.6)), None)
        );
        assert_eq!(
            t.update(&[gpu(1, 0, 0), dgpu(2, 0)]),
            (Some(Value::Asleep), None)
        );
    }

    #[test]
    fn integrated_gpu_without_sensor_never_shows() {
        let mut t = GpuTracker::default();
        for _ in 0..3 {
            assert_eq!(t.update(&[gpu(1, 0, 0)]), (None, None));
        }
    }

    #[test]
    fn discrete_adapter_wins_even_if_cooler() {
        let mut t = GpuTracker::default();
        assert_eq!(
            t.update(&[gpu(1, 700, 0), dgpu(2, 500)]).0,
            Some(Value::Celsius(50.0))
        );
        let mut t = GpuTracker::default();
        assert_eq!(
            t.update(&[gpu(1, 700, 0), gpu(2, 500, 0)]).0,
            Some(Value::Celsius(70.0))
        );
    }

    #[test]
    fn software_adapter_is_ignored() {
        let mut t = GpuTracker::default();
        let soft = AdapterReading {
            software: true,
            ..gpu(3, 450, 0)
        };
        assert_eq!(t.update(&[soft]), (None, None));
    }

    #[test]
    fn desktop_fan_rpm_including_stop_once_seen() {
        let mut t = GpuTracker::default();
        assert_eq!(t.update(&[gpu(1, 450, 1500)]).1, Some(Value::Rpm(1500)));
        assert_eq!(t.update(&[gpu(1, 440, 0)]).1, Some(Value::Rpm(0)));
    }

    /// Prints live values; run with `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_read() {
        let adapters = enumerate();
        println!("{adapters:?}");
        println!("{:?}", GpuTracker::default().update(&adapters));
    }
}
