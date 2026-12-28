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
pub mod awake;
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

/// What the host does when the power prefs change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerStep {
    /// Disable Armoury Crate if it runs (elevated copy, UAC).
    DisableArmoury,
    Apply(PowerMode),
    /// Back to Balanced and stop reasserting.
    Off,
    StartHotkey,
    StopHotkey,
    /// Tell the user Armoury Crate can be restored in settings.
    OfferRestore,
}

pub fn power_transition(
    old: &crate::model::PowerPrefs,
    new: &crate::model::PowerPrefs,
) -> Vec<PowerStep> {
    match (old.enabled, new.enabled) {
        (false, true) => vec![
            PowerStep::DisableArmoury,
            PowerStep::Apply(new.mode),
            PowerStep::StartHotkey,
        ],
        (true, true) if old.mode != new.mode => vec![PowerStep::Apply(new.mode)],
        (true, false) => {
            let mut steps = vec![PowerStep::Off, PowerStep::StopHotkey];
            if new.armoury_disabled {
                steps.push(PowerStep::OfferRestore);
            }
            steps
        }
        _ => Vec::new(),
    }
}

/// Gaming with power control on: no sleep, no screen-off, no disk power-down.
pub fn keeps_awake(p: &crate::model::PowerPrefs) -> bool {
    p.enabled && p.mode == PowerMode::Gaming
}

fn lever_name(locale: crate::view::strings::Locale, l: Lever) -> &'static str {
    let key = match l {
        Lever::Asus => "power.lever.asus",
        Lever::Overlay => "power.lever.overlay",
        Lever::Eco => "power.lever.eco",
        Lever::Refresh => "power.lever.refresh",
        Lever::Brightness => "power.lever.brightness",
    };
    crate::view::strings::label(locale, key)
}

/// Notification body for an applied mode; `None` when everything applied.
/// Only localised reasons (`power.*` keys) are shown; raw errors go to the log.
pub fn report_notice(locale: crate::view::strings::Locale, r: &apply::Report) -> Option<String> {
    use crate::view::strings::label;
    let mut lines = Vec::new();
    if let Some(b) = &r.eco_blocked {
        lines.push(if b.external_display {
            label(locale, "power.notice.eco_display").to_owned()
        } else if b.unchecked && b.apps.is_empty() {
            label(locale, "power.notice.eco_unchecked").to_owned()
        } else {
            label(locale, "power.notice.eco_apps").replace("{apps}", &b.apps.join(", "))
        });
    }
    if !r.failed.is_empty() {
        let levers: Vec<String> = r
            .failed
            .iter()
            .map(|(l, e)| {
                let name = lever_name(locale, *l);
                if e.starts_with("power.") {
                    format!("{name} ({})", label(locale, e))
                } else {
                    name.to_owned()
                }
            })
            .collect();
        lines.push(label(locale, "power.notice.failed").replace("{levers}", &levers.join(", ")));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

pub fn drift_notice(locale: crate::view::strings::Locale, levers: &[Lever]) -> String {
    let names: Vec<&str> = levers.iter().map(|l| lever_name(locale, *l)).collect();
    crate::view::strings::label(locale, "power.notice.drift").replace("{levers}", &names.join(", "))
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

    use crate::model::PowerPrefs;

    #[test]
    fn enabling_disables_armoury_then_applies() {
        let off = PowerPrefs::default();
        let on = PowerPrefs {
            enabled: true,
            ..off.clone()
        };
        assert_eq!(
            power_transition(&off, &on),
            vec![
                PowerStep::DisableArmoury,
                PowerStep::Apply(PowerMode::Balanced),
                PowerStep::StartHotkey
            ]
        );
    }

    #[test]
    fn mode_change_applies_only_when_enabled() {
        let on = PowerPrefs {
            enabled: true,
            ..Default::default()
        };
        let gaming = PowerPrefs {
            mode: PowerMode::Gaming,
            ..on.clone()
        };
        assert_eq!(
            power_transition(&on, &gaming),
            vec![PowerStep::Apply(PowerMode::Gaming)]
        );
        let off = PowerPrefs::default();
        assert_eq!(
            power_transition(
                &off,
                &PowerPrefs {
                    mode: PowerMode::Gaming,
                    ..off.clone()
                }
            ),
            vec![]
        );
    }

    #[test]
    fn disabling_reverts_and_offers_restore() {
        let on = PowerPrefs {
            enabled: true,
            mode: PowerMode::Battery,
            armoury_disabled: true,
            ..Default::default()
        };
        let off = PowerPrefs {
            enabled: false,
            mode: PowerMode::Balanced,
            armoury_disabled: true,
            ..Default::default()
        };
        assert_eq!(
            power_transition(&on, &off),
            vec![
                PowerStep::Off,
                PowerStep::StopHotkey,
                PowerStep::OfferRestore
            ]
        );
    }

    #[test]
    fn only_gaming_with_power_control_on_keeps_awake() {
        let on = |mode| PowerPrefs {
            enabled: true,
            mode,
            ..Default::default()
        };
        assert!(keeps_awake(&on(PowerMode::Gaming)));
        assert!(!keeps_awake(&on(PowerMode::Balanced)));
        assert!(!keeps_awake(&on(PowerMode::Battery)));
        assert!(!keeps_awake(&PowerPrefs {
            mode: PowerMode::Gaming,
            ..Default::default()
        }));
    }

    #[test]
    fn report_notice_texts() {
        use crate::view::strings::Locale;
        use apply::{EcoBlock, Report};
        assert_eq!(report_notice(Locale::Ru, &Report::default()), None);
        let blocked = Report {
            failed: vec![],
            eco_blocked: Some(EcoBlock {
                external_display: false,
                apps: vec!["game".into(), "steam".into()],
                unchecked: false,
            }),
        };
        assert_eq!(
            report_notice(Locale::Ru, &blocked).unwrap(),
            "Видеокарта не выключена: её используют game, steam"
        );
        let display = Report {
            failed: vec![
                (Lever::Overlay, "power.error.not_balanced_scheme".into()),
                (Lever::Refresh, "x".into()),
            ],
            eco_blocked: Some(EcoBlock {
                external_display: true,
                apps: vec!["game".into()],
                unchecked: false,
            }),
        };
        assert_eq!(
            report_notice(Locale::Ru, &display).unwrap(),
            "Видеокарта не выключена: подключён внешний монитор\n\
             Не применено: режим питания Windows (активна не сбалансированная схема Windows), частота экрана"
        );
        let unchecked = Report {
            failed: vec![],
            eco_blocked: Some(EcoBlock {
                unchecked: true,
                ..Default::default()
            }),
        };
        assert_eq!(
            report_notice(Locale::Ru, &unchecked).unwrap(),
            "Видеокарта не выключена: не удалось проверить, какие программы её используют"
        );
        assert_eq!(
            drift_notice(Locale::Ru, &[Lever::Eco, Lever::Overlay]),
            "Режим сбивается: видеокарта, режим питания Windows"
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
