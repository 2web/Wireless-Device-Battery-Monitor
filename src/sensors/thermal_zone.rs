//! Approximate CPU temperature from the ACPI thermal zone performance counter.
//! Coarse and slow, but readable without admin rights on most laptops.

use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_LONG, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW,
};

/// Zones whose name suggests the CPU (or the main ACPI zone).
const NAMES: [&str; 3] = ["THRM", "CPU", "TZ00"];
/// Many firmwares expose a fixed 27.8 °C (301.0 K) placeholder zone.
const STUB_DECI_KELVIN: u32 = 3010;

/// Pick the CPU temperature from `(instance name, tenths of kelvin)` pairs.
pub fn pick_zone(zones: &[(String, u32)]) -> Option<f32> {
    zones
        .iter()
        .filter(|(name, _)| {
            let name = name.to_ascii_uppercase();
            NAMES.iter().any(|n| name.contains(n))
        })
        .filter(|(_, v)| *v != STUB_DECI_KELVIN)
        .map(|(_, v)| *v as f32 / 10.0 - 273.15)
        .filter(|c| (30.0..=110.0).contains(c))
        .max_by(f32::total_cmp)
}

/// Open PDH query on `\Thermal Zone Information(*)\High Precision Temperature`.
pub struct ThermalZones {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

// PDH handles are used only by the polling thread that owns them.
unsafe impl Send for ThermalZones {}

impl ThermalZones {
    pub fn open() -> Option<Self> {
        let path: Vec<u16> = r"\Thermal Zone Information(*)\High Precision Temperature"
            .encode_utf16()
            .chain([0])
            .collect();
        let mut query: PDH_HQUERY = std::ptr::null_mut();
        let mut counter: PDH_HCOUNTER = std::ptr::null_mut();
        unsafe {
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                PdhCloseQuery(query);
                return None;
            }
        }
        Some(Self { query, counter })
    }

    pub fn read(&mut self) -> Option<f32> {
        let mut zones = Vec::new();
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let (mut size, mut count) = (0u32, 0u32);
            let rc = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_LONG,
                &mut size,
                &mut count,
                std::ptr::null_mut(),
            );
            if rc != PDH_MORE_DATA || size == 0 {
                return None;
            }
            // u64 storage keeps the item array aligned.
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_LONG,
                &mut size,
                &mut count,
                items,
            ) != 0
            {
                return None;
            }
            for item in std::slice::from_raw_parts(items, count as usize) {
                if item.FmtValue.CStatus != 0 || item.szName.is_null() {
                    continue;
                }
                let mut len = 0;
                while *item.szName.add(len) != 0 {
                    len += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len));
                let value = item.FmtValue.Anonymous.longValue;
                if value > 0 {
                    zones.push((name, value as u32));
                }
            }
        }
        pick_zone(&zones)
    }
}

impl Drop for ThermalZones {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deci_kelvin(k: f32) -> u32 {
        (k * 10.0).round() as u32
    }

    #[test]
    fn converts_tenths_of_kelvin() {
        let c = pick_zone(&[(r"\_TZ.THRM".into(), 3682)]).unwrap();
        assert!((c - 95.05).abs() < 0.01, "{c}");
    }

    #[test]
    fn ignores_zones_outside_the_whitelist() {
        assert_eq!(
            pick_zone(&[(r"\_TZ.BAT0".into(), deci_kelvin(330.0))]),
            None
        );
    }

    #[test]
    fn rejects_the_27_8_stub_and_implausible_values() {
        assert_eq!(pick_zone(&[(r"\_TZ.TZ00".into(), 3010)]), None);
        assert_eq!(
            pick_zone(&[(r"\_TZ.THRM".into(), deci_kelvin(400.0))]),
            None
        );
    }

    #[test]
    fn highest_whitelisted_zone_wins() {
        let zones = [
            (r"\_TZ.CPUZ".into(), deci_kelvin(310.0)),
            (r"\_TZ.THRM".into(), deci_kelvin(340.0)),
        ];
        assert_eq!(pick_zone(&zones).map(f32::round), Some(67.0));
    }

    /// Prints live values; run with `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_read() {
        let mut z = ThermalZones::open();
        println!("{:?}", z.as_mut().map(|z| z.read()));
    }
}
