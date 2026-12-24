//! Applying a plan to the levers and pulling drifted levers back, independent
//! of the hardware behind the `Levers` trait.

use super::{AsusPolicy, Guard, Lever, Overlay, Plan, Refresh};
use std::time::Instant;

/// The system's power levers. `read_*` gives `None` when the value cannot be
/// read; such a lever is not reasserted.
pub trait Levers {
    fn has(&self, l: Lever) -> bool;
    fn read_asus(&self) -> Option<AsusPolicy>;
    fn set_asus(&mut self, p: AsusPolicy) -> Result<(), String>;
    fn read_overlay(&self) -> Option<Overlay>;
    fn set_overlay(&mut self, o: Overlay) -> Result<(), String>;
    fn read_eco(&self) -> Option<bool>;
    fn set_eco(&mut self, on: bool) -> Result<(), String>;
    fn read_refresh(&self) -> Option<Refresh>;
    fn set_refresh(&mut self, r: Refresh) -> Result<(), String>;
    fn set_brightness(&mut self, percent: u8) -> Result<(), String>;
    fn eco_blockers(&self) -> EcoBlock;
}

/// Why the discrete GPU may not be switched off now.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EcoBlock {
    pub external_display: bool,
    pub apps: Vec<String>,
    /// Its users could not be checked: keep it on rather than crash a game.
    pub unchecked: bool,
}

impl EcoBlock {
    pub fn is_blocked(&self) -> bool {
        self.external_display || !self.apps.is_empty() || self.unchecked
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Report {
    pub failed: Vec<(Lever, String)>,
    pub eco_blocked: Option<EcoBlock>,
}

impl Report {
    #[cfg(test)]
    pub fn is_clean(&self) -> bool {
        self.failed.is_empty() && self.eco_blocked.is_none()
    }
}

/// Write `plan`'s value of one lever. `Ok(Some(block))`: Eco skipped because
/// blocked (one snapshot, reported as is). Eco already as planned is not
/// rewritten: a redundant write may rescan the GPU.
fn write(plan: Plan, l: Lever, levers: &mut dyn Levers) -> Result<Option<EcoBlock>, String> {
    match l {
        Lever::Asus => levers.set_asus(plan.asus),
        Lever::Overlay => levers.set_overlay(plan.overlay),
        Lever::Eco if levers.read_eco() == Some(plan.eco) => Ok(()),
        Lever::Eco if plan.eco => {
            let block = levers.eco_blockers();
            if block.is_blocked() {
                return Ok(Some(block));
            }
            levers.set_eco(true)
        }
        Lever::Eco => levers.set_eco(false),
        Lever::Refresh => levers.set_refresh(plan.refresh),
        Lever::Brightness => levers.set_brightness(plan.brightness),
    }
    .map(|()| None)
}

/// Apply every lever the system has, in order; failures do not stop the rest.
/// `brightness: false` on the startup re-apply: brightness is set only when
/// the user picks a mode.
pub fn apply(plan: Plan, levers: &mut dyn Levers, brightness: bool) -> Report {
    let mut report = Report::default();
    for l in [
        Lever::Asus,
        Lever::Overlay,
        Lever::Eco,
        Lever::Refresh,
        Lever::Brightness,
    ] {
        if !levers.has(l) || (l == Lever::Brightness && !brightness) {
            continue;
        }
        match write(plan, l, levers) {
            Ok(None) => {}
            Ok(Some(block)) => report.eco_blocked = Some(block),
            Err(e) => report.failed.push((l, e)),
        }
    }
    report
}

/// Whether a readable lever is off `plan`. Brightness is never checked: the
/// user may change it within a mode.
fn drifted(plan: Plan, l: Lever, levers: &dyn Levers) -> bool {
    match l {
        Lever::Asus => levers.read_asus().is_some_and(|v| v != plan.asus),
        Lever::Overlay => levers.read_overlay().is_some_and(|v| v != plan.overlay),
        Lever::Eco => levers.read_eco().is_some_and(|v| v != plan.eco),
        Lever::Refresh => levers.read_refresh().is_some_and(|v| v != plan.refresh),
        Lever::Brightness => false,
    }
}

/// Pull drifted levers back to `plan` (throttled by `guard`); returns the levers
/// whose failures should now be reported.
pub fn reassert(
    plan: Plan,
    levers: &mut dyn Levers,
    guard: &mut Guard,
    now: Instant,
) -> Vec<Lever> {
    let mut report = Vec::new();
    for l in [Lever::Asus, Lever::Overlay, Lever::Eco, Lever::Refresh] {
        if !levers.has(l) || !drifted(plan, l, levers) || !guard.may_reapply(l, now) {
            continue;
        }
        // A blocked Eco is not a failure; it is tried again later.
        let ok = write(plan, l, levers).is_ok();
        if guard.record(l, ok) {
            report.push(l);
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::power::{AsusPolicy, Lever, Overlay, PowerMode, Refresh, plan};
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    struct Fake {
        has: HashSet<Lever>,
        asus: Option<AsusPolicy>,
        overlay: Option<Overlay>,
        eco: Option<bool>,
        refresh: Option<Refresh>,
        fail: HashSet<Lever>,
        block: EcoBlock,
        writes: Vec<Lever>,
        brightness: Option<u8>,
    }

    impl Fake {
        fn all() -> Self {
            Self {
                has: [
                    Lever::Asus,
                    Lever::Overlay,
                    Lever::Eco,
                    Lever::Refresh,
                    Lever::Brightness,
                ]
                .into(),
                asus: None,
                overlay: None,
                eco: None,
                refresh: None,
                fail: HashSet::new(),
                block: EcoBlock::default(),
                writes: Vec::new(),
                brightness: None,
            }
        }
        fn write(&mut self, l: Lever) -> Result<(), String> {
            self.writes.push(l);
            if self.fail.contains(&l) {
                Err("boom".into())
            } else {
                Ok(())
            }
        }
    }

    impl Levers for Fake {
        fn has(&self, l: Lever) -> bool {
            self.has.contains(&l)
        }
        fn read_asus(&self) -> Option<AsusPolicy> {
            self.asus
        }
        fn set_asus(&mut self, p: AsusPolicy) -> Result<(), String> {
            self.write(Lever::Asus)?;
            self.asus = Some(p);
            Ok(())
        }
        fn read_overlay(&self) -> Option<Overlay> {
            self.overlay
        }
        fn set_overlay(&mut self, o: Overlay) -> Result<(), String> {
            self.write(Lever::Overlay)?;
            self.overlay = Some(o);
            Ok(())
        }
        fn read_eco(&self) -> Option<bool> {
            self.eco
        }
        fn set_eco(&mut self, on: bool) -> Result<(), String> {
            self.write(Lever::Eco)?;
            self.eco = Some(on);
            Ok(())
        }
        fn read_refresh(&self) -> Option<Refresh> {
            self.refresh
        }
        fn set_refresh(&mut self, r: Refresh) -> Result<(), String> {
            self.write(Lever::Refresh)?;
            self.refresh = Some(r);
            Ok(())
        }
        fn set_brightness(&mut self, percent: u8) -> Result<(), String> {
            self.write(Lever::Brightness)?;
            self.brightness = Some(percent);
            Ok(())
        }
        fn eco_blockers(&self) -> EcoBlock {
            self.block.clone()
        }
    }

    #[test]
    fn battery_mode_applies_everything_on_a_free_dgpu() {
        let mut f = Fake::all();
        let r = apply(plan(PowerMode::Battery), &mut f, true);
        assert!(r.is_clean());
        assert_eq!(
            f.writes,
            [
                Lever::Asus,
                Lever::Overlay,
                Lever::Eco,
                Lever::Refresh,
                Lever::Brightness
            ]
        );
        assert_eq!(
            (f.asus, f.overlay, f.eco, f.refresh, f.brightness),
            (
                Some(AsusPolicy::Silent),
                Some(Overlay::Efficiency),
                Some(true),
                Some(Refresh::Hz60),
                Some(50)
            )
        );
    }

    #[test]
    fn dgpu_in_use_blocks_only_eco() {
        let mut f = Fake::all();
        f.block.apps = vec!["game".into()];
        let r = apply(plan(PowerMode::Battery), &mut f, true);
        assert_eq!(
            f.writes,
            [
                Lever::Asus,
                Lever::Overlay,
                Lever::Refresh,
                Lever::Brightness
            ]
        );
        assert_eq!(
            r.eco_blocked,
            Some(EcoBlock {
                external_display: false,
                apps: vec!["game".into()],
                unchecked: false,
            })
        );
        assert!(r.failed.is_empty());
    }

    #[test]
    fn external_display_blocks_eco() {
        let mut f = Fake::all();
        f.block.external_display = true;
        let r = apply(plan(PowerMode::Battery), &mut f, true);
        assert!(!f.writes.contains(&Lever::Eco));
        assert!(r.eco_blocked.is_some_and(|b| b.external_display));
    }

    #[test]
    fn leaving_eco_is_never_blocked() {
        let mut f = Fake::all();
        f.block.apps = vec!["game".into()];
        let r = apply(plan(PowerMode::Balanced), &mut f, true);
        assert!(f.writes.contains(&Lever::Eco));
        assert_eq!(f.eco, Some(false));
        assert_eq!(r.eco_blocked, None);
    }

    #[test]
    fn missing_levers_are_silent_on_non_asus() {
        let mut f = Fake::all();
        f.has = [Lever::Overlay, Lever::Refresh, Lever::Brightness].into();
        let r = apply(plan(PowerMode::Battery), &mut f, true);
        assert_eq!(
            f.writes,
            [Lever::Overlay, Lever::Refresh, Lever::Brightness]
        );
        assert!(r.is_clean());
    }

    #[test]
    fn one_failing_lever_does_not_stop_the_rest() {
        let mut f = Fake::all();
        f.fail = [Lever::Overlay].into();
        let r = apply(plan(PowerMode::Gaming), &mut f, true);
        assert_eq!(r.failed.len(), 1);
        assert_eq!(r.failed[0].0, Lever::Overlay);
        assert_eq!(
            f.writes,
            [
                Lever::Asus,
                Lever::Overlay,
                Lever::Eco,
                Lever::Refresh,
                Lever::Brightness
            ]
        );
    }

    #[test]
    fn reassert_restores_drifted_lever_and_reports_third_failure() {
        let p = plan(PowerMode::Battery);
        let mut f = Fake::all();
        f.has = [Lever::Asus].into();
        f.asus = Some(AsusPolicy::Balanced);
        f.fail = [Lever::Asus].into();
        let mut g = Guard::default();
        let t0 = Instant::now();
        assert!(reassert(p, &mut f, &mut g, t0).is_empty());
        assert!(reassert(p, &mut f, &mut g, t0 + Duration::from_secs(5)).is_empty());
        assert_eq!(f.writes.len(), 1);
        assert!(reassert(p, &mut f, &mut g, t0 + Duration::from_secs(10)).is_empty());
        assert_eq!(
            reassert(p, &mut f, &mut g, t0 + Duration::from_secs(20)),
            vec![Lever::Asus]
        );
        f.fail.clear();
        assert!(reassert(p, &mut f, &mut g, t0 + Duration::from_secs(30)).is_empty());
        assert_eq!(f.asus, Some(AsusPolicy::Silent));
        let n = f.writes.len();
        assert!(reassert(p, &mut f, &mut g, t0 + Duration::from_secs(40)).is_empty());
        assert_eq!(f.writes.len(), n, "no writes once in plan");
    }

    #[test]
    fn reassert_never_touches_brightness() {
        let p = plan(PowerMode::Battery);
        let mut f = Fake::all();
        f.asus = Some(AsusPolicy::Turbo);
        f.overlay = Some(Overlay::Performance);
        f.eco = Some(false);
        f.refresh = Some(Refresh::Max);
        reassert(p, &mut f, &mut Guard::default(), Instant::now());
        assert_eq!(
            f.writes,
            [Lever::Asus, Lever::Overlay, Lever::Eco, Lever::Refresh]
        );
    }

    #[test]
    fn unverifiable_gpu_users_keep_the_dgpu_on() {
        let mut f = Fake::all();
        f.block = EcoBlock {
            unchecked: true,
            ..Default::default()
        };
        let r = apply(plan(PowerMode::Battery), &mut f, true);
        assert!(!f.writes.contains(&Lever::Eco));
        assert_eq!(r.eco_blocked, Some(f.block.clone()));
    }

    #[test]
    fn eco_already_as_planned_is_neither_rewritten_nor_reported() {
        let mut f = Fake::all();
        f.eco = Some(true);
        f.block = EcoBlock {
            external_display: true,
            ..Default::default()
        };
        let r = apply(plan(PowerMode::Battery), &mut f, true);
        assert!(!f.writes.contains(&Lever::Eco));
        assert_eq!(r.eco_blocked, None);
        f.eco = Some(false);
        f.writes.clear();
        apply(plan(PowerMode::Gaming), &mut f, true);
        assert!(!f.writes.contains(&Lever::Eco));
    }

    #[test]
    fn startup_reapply_leaves_brightness_alone() {
        let mut f = Fake::all();
        apply(plan(PowerMode::Balanced), &mut f, false);
        assert!(!f.writes.contains(&Lever::Brightness));
        assert_eq!(f.brightness, None);
    }
}
