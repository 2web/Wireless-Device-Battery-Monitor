//! Manual power modes ("On battery", "Balanced", "Gaming"): each mode is a plan
//! for five levers. The types and the pure logic are platform independent; the
//! levers themselves are Windows only.
#![cfg_attr(not(windows), allow(dead_code))]

pub mod apply;
#[cfg(windows)]
pub mod armoury;
#[cfg(windows)]
pub mod atk;
#[cfg(windows)]
pub mod brightness;
#[cfg(windows)]
pub mod gpu_users;
#[cfg(windows)]
pub mod hotkey;
#[cfg(windows)]
pub mod windows_levers;
#[cfg(windows)]
pub mod worker;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PowerMode {
    Battery,
    #[default]
    Balanced,
    Gaming,
}

pub const MODES: [PowerMode; 3] = [PowerMode::Battery, PowerMode::Balanced, PowerMode::Gaming];

impl PowerMode {
    pub fn key(self) -> &'static str {
        match self {
            Self::Battery => "battery",
            Self::Balanced => "balanced",
            Self::Gaming => "gaming",
        }
    }

    /// Fn+F5 order.
    pub fn next(self) -> Self {
        match self {
            Self::Battery => Self::Balanced,
            Self::Balanced => Self::Gaming,
            Self::Gaming => Self::Battery,
        }
    }
}

/// ASUS ATK thermal policy values (TUF/ROG).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsusPolicy {
    Balanced = 0,
    Turbo = 1,
    Silent = 2,
}

/// Windows power mode (overlay on the Balanced scheme).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overlay {
    Efficiency,
    Balanced,
    Performance,
}

/// Built-in display refresh rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh {
    Hz60,
    Max,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub asus: AsusPolicy,
    pub overlay: Overlay,
    /// Discrete GPU switched off.
    pub eco: bool,
    pub refresh: Refresh,
    /// Built-in display brightness, percent; set on apply only.
    pub brightness: u8,
}

pub fn plan(mode: PowerMode) -> Plan {
    match mode {
        PowerMode::Battery => Plan {
            asus: AsusPolicy::Silent,
            overlay: Overlay::Efficiency,
            eco: true,
            refresh: Refresh::Hz60,
            brightness: 50,
        },
        PowerMode::Balanced => Plan {
            asus: AsusPolicy::Balanced,
            overlay: Overlay::Balanced,
            eco: false,
            refresh: Refresh::Max,
            brightness: 100,
        },
        PowerMode::Gaming => Plan {
            asus: AsusPolicy::Turbo,
            overlay: Overlay::Performance,
            eco: false,
            refresh: Refresh::Max,
            brightness: 100,
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lever {
    Asus,
    Overlay,
    Eco,
    Refresh,
    Brightness,
}

const REAPPLY_EVERY: Duration = Duration::from_secs(10);
const FAILURES_TO_REPORT: u32 = 3;

/// Limits how often a drifted lever is re-applied and when its failures are reported.
#[derive(Default)]
pub struct Guard {
    last: HashMap<Lever, Instant>,
    failures: HashMap<Lever, u32>,
}

impl Guard {
    /// At most once per 10 s per lever; records the attempt time when allowed.
    pub fn may_reapply(&mut self, lever: Lever, now: Instant) -> bool {
        let ok = self
            .last
            .get(&lever)
            .is_none_or(|t| now.saturating_duration_since(*t) >= REAPPLY_EVERY);
        if ok {
            self.last.insert(lever, now);
        }
        ok
    }

    /// True exactly once per run of failures, on the third in a row.
    pub fn record(&mut self, lever: Lever, ok: bool) -> bool {
        let n = self.failures.entry(lever).or_default();
        if ok {
            *n = 0;
            return false;
        }
        *n += 1;
        *n == FAILURES_TO_REPORT
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn plans_match_the_spec_table() {
        assert_eq!(
            plan(PowerMode::Battery),
            Plan {
                asus: AsusPolicy::Silent,
                overlay: Overlay::Efficiency,
                eco: true,
                refresh: Refresh::Hz60,
                brightness: 50
            }
        );
        assert_eq!(
            plan(PowerMode::Balanced),
            Plan {
                asus: AsusPolicy::Balanced,
                overlay: Overlay::Balanced,
                eco: false,
                refresh: Refresh::Max,
                brightness: 100
            }
        );
        assert_eq!(
            plan(PowerMode::Gaming),
            Plan {
                asus: AsusPolicy::Turbo,
                overlay: Overlay::Performance,
                eco: false,
                refresh: Refresh::Max,
                brightness: 100
            }
        );
    }

    #[test]
    fn fn_f5_cycles_modes() {
        assert_eq!(PowerMode::Battery.next(), PowerMode::Balanced);
        assert_eq!(PowerMode::Balanced.next(), PowerMode::Gaming);
        assert_eq!(PowerMode::Gaming.next(), PowerMode::Battery);
    }

    #[test]
    fn guard_throttles_and_reports_third_failure_once() {
        let t0 = Instant::now();
        let mut g = Guard::default();
        assert!(g.may_reapply(Lever::Asus, t0));
        assert!(!g.may_reapply(Lever::Asus, t0 + Duration::from_secs(9)));
        assert!(g.may_reapply(Lever::Overlay, t0 + Duration::from_secs(9)));
        assert!(g.may_reapply(Lever::Asus, t0 + Duration::from_secs(10)));
        assert!(!g.record(Lever::Asus, false));
        assert!(!g.record(Lever::Asus, false));
        assert!(g.record(Lever::Asus, false));
        assert!(!g.record(Lever::Asus, false));
        assert!(!g.record(Lever::Asus, true));
        assert!(!g.record(Lever::Asus, false));
    }
}
