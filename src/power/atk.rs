//! ASUS ATK levers: thermal policy (Silent/Balanced/Turbo) and GPU Eco.

pub const THERMAL_POLICY: u32 = 0x0012_0075;
pub const GPU_ECO: u32 = 0x0009_0020;
const PRESENT: u32 = 0x0001_0000;
const UNSUPPORTED: u32 = 0xFFFF_FFFE;

/// A `DSTS` result for a device the firmware has.
pub fn supported(status: Option<u32>) -> bool {
    status.is_some_and(|s| s != UNSUPPORTED && s & PRESENT != 0)
}

/// Discrete GPU switched off (Eco) according to a `DSTS(GPU_ECO)` result.
pub fn eco_on(status: u32) -> bool {
    status & 1 != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presence_and_eco_bits() {
        assert!(supported(Some(0x0001_0003)));
        assert!(supported(Some(0x0001_0000)));
        assert!(!supported(Some(0x0000_0000)));
        assert!(!supported(Some(0xFFFF_FFFE)));
        assert!(!supported(None));
        assert!(!eco_on(0x0001_0000));
        assert!(eco_on(0x0001_0001));
    }

    /// Sets Balanced and prints DSTS before/after; `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_policy_roundtrip() {
        let a = crate::sensors::asus::Asus::open().unwrap();
        println!("before {:x?}", a.dsts(THERMAL_POLICY));
        println!("devs {:x?}", a.devs(THERMAL_POLICY, 0));
        println!("after {:x?}", a.dsts(THERMAL_POLICY));
        println!("eco {:x?}", a.dsts(GPU_ECO));
    }
}
