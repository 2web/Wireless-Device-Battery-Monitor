//! The `power` thread: owns the system levers, applies modes on request and
//! pulls drifted levers back every 10 s.

use super::apply::{EcoBlock, Levers, Report, apply, reassert};
use super::{AsusPolicy, Guard, Lever, Overlay, Plan, PowerMode, Refresh, atk, brightness, plan};
use super::{gpu_users, windows_levers as win};
use crate::sensors::asus::Asus;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

/// Error text that the host shows localised (see `power.error.*` strings).
pub const NOT_BALANCED_SCHEME: &str = "power.error.not_balanced_scheme";

pub enum PowerMsg {
    /// The user picked a mode.
    Apply(PowerMode),
    /// App start in a saved mode: everything but brightness.
    Resume(PowerMode),
    /// Power control switched off: back to Balanced, stop reasserting.
    Off,
}

pub enum PowerEvent {
    Applied(PowerMode, Report),
    /// Levers that could not be pulled back three times in a row.
    Drift(Vec<Lever>),
}

/// The real levers; which exist is probed once.
struct SystemLevers {
    asus: Option<Asus>,
    has_asus: bool,
    has_eco: bool,
    has_refresh: bool,
    has_brightness: bool,
}

impl SystemLevers {
    fn probe() -> Self {
        let asus = Asus::open();
        let status = |dev| asus.as_ref().and_then(|a| a.dsts(dev));
        Self {
            has_asus: atk::supported(status(atk::THERMAL_POLICY)),
            has_eco: atk::supported(status(atk::GPU_ECO)),
            has_refresh: win::internal_display(),
            has_brightness: brightness::brightness_supported(),
            asus,
        }
    }

    fn devs(&self, device: u32, value: u32) -> Result<(), String> {
        match self.asus.as_ref().and_then(|a| a.devs(device, value)) {
            Some(1) => Ok(()),
            other => Err(format!("ATK {device:#010x} = {value}: {other:?}")),
        }
    }
}

impl Levers for SystemLevers {
    fn has(&self, l: Lever) -> bool {
        match l {
            Lever::Asus => self.has_asus,
            Lever::Eco => self.has_eco,
            // Reported as a failure with a reason when the scheme is not Balanced.
            Lever::Overlay => true,
            Lever::Refresh => self.has_refresh,
            Lever::Brightness => self.has_brightness,
        }
    }
    /// DSTS does not report the current thermal policy on TUF (see ledger).
    fn read_asus(&self) -> Option<AsusPolicy> {
        None
    }
    fn set_asus(&mut self, p: AsusPolicy) -> Result<(), String> {
        self.devs(atk::THERMAL_POLICY, p as u32)
    }
    fn read_overlay(&self) -> Option<Overlay> {
        win::balanced_scheme_active()
            .then(win::get_overlay)
            .and_then(Result::ok)
    }
    fn set_overlay(&mut self, o: Overlay) -> Result<(), String> {
        if !win::balanced_scheme_active() {
            return Err(NOT_BALANCED_SCHEME.into());
        }
        win::set_overlay(o)
    }
    fn read_eco(&self) -> Option<bool> {
        self.asus.as_ref()?.dsts(atk::GPU_ECO).map(atk::eco_on)
    }
    fn set_eco(&mut self, on: bool) -> Result<(), String> {
        self.devs(atk::GPU_ECO, on as u32)
    }
    /// `None` at any other rate than 60 Hz or the maximum (not reasserted).
    fn read_refresh(&self) -> Option<Refresh> {
        if win::refresh_matches(Refresh::Max)? {
            Some(Refresh::Max)
        } else if win::refresh_matches(Refresh::Hz60)? {
            Some(Refresh::Hz60)
        } else {
            None
        }
    }
    fn set_refresh(&mut self, r: Refresh) -> Result<(), String> {
        win::set_refresh(r)
    }
    fn set_brightness(&mut self, percent: u8) -> Result<(), String> {
        brightness::set_brightness(percent)
    }
    fn eco_blockers(&self) -> EcoBlock {
        let users = gpu_users::dgpu_users();
        if let Err(e) = &users {
            eprintln!("dGPU users: {e}");
        }
        EcoBlock {
            external_display: win::external_display_connected(),
            unchecked: users.is_err(),
            apps: users.unwrap_or_default(),
        }
    }
}

/// True when the AC/battery state changed since the last reading.
pub fn source_flipped(last: &mut Option<bool>, on_ac: bool) -> bool {
    let flipped = last.is_some_and(|l| l != on_ac);
    *last = Some(on_ac);
    flipped
}

fn on_ac() -> Option<bool> {
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    (unsafe { GetSystemPowerStatus(&mut s) } != 0 && s.ACLineStatus != 255)
        .then_some(s.ACLineStatus == 1)
}

const TICK: Duration = Duration::from_secs(10);

fn run(rx: Receiver<PowerMsg>, post: impl Fn(PowerEvent)) {
    let mut levers = SystemLevers::probe();
    let mut current: Option<Plan> = None;
    let mut guard = Guard::default();
    let mut last_ac = None;
    loop {
        match rx.recv_timeout(TICK) {
            Ok(m @ (PowerMsg::Apply(mode) | PowerMsg::Resume(mode))) => {
                let p = plan(mode);
                current = Some(p);
                guard = Guard::default();
                let brightness = matches!(m, PowerMsg::Apply(_));
                post(PowerEvent::Applied(mode, apply(p, &mut levers, brightness)));
            }
            Ok(PowerMsg::Off) => {
                current = None;
                let r = apply(plan(PowerMode::Balanced), &mut levers, true);
                post(PowerEvent::Applied(PowerMode::Balanced, r));
            }
            Err(RecvTimeoutError::Timeout) => {
                let Some(p) = current else { continue };
                // The ASUS mode cannot be read back; firmware may reset it on a
                // power source change, so write it again then.
                if let Some(ac) = on_ac()
                    && source_flipped(&mut last_ac, ac)
                    && levers.has(Lever::Asus)
                {
                    let _ = levers.set_asus(p.asus);
                }
                let failed = reassert(p, &mut levers, &mut guard, Instant::now());
                if !failed.is_empty() {
                    post(PowerEvent::Drift(failed));
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Start the `power` thread; it exits when the returned sender is dropped.
pub fn spawn(post: impl Fn(PowerEvent) + Send + 'static) -> std::io::Result<Sender<PowerMsg>> {
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("power".into())
        .spawn(move || run(rx, post))?;
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_source_flip_is_seen_once_per_change() {
        let mut last = None;
        assert!(
            !source_flipped(&mut last, true),
            "first reading is not a flip"
        );
        assert!(!source_flipped(&mut last, true));
        assert!(source_flipped(&mut last, false));
        assert!(!source_flipped(&mut last, false));
        assert!(source_flipped(&mut last, true));
    }
}
