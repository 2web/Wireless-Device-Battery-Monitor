//! Fn+F5 (fan mode key) from the ASUS WMI event `AsusAtkWmiEvent` in `root\wmi`.

use super::brightness::{connect, get};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::{
    Win32::System::Wmi::{IWbemClassObject, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY},
    core::BSTR,
};

/// `EventID` of the fan mode key on TUF/ROG.
pub const FAN_MODE_KEY: u32 = 0xAE;

pub fn is_fan_mode_key(event_id: u32) -> bool {
    event_id == FAN_MODE_KEY
}

/// Stops the listener thread when dropped (within about a second).
pub struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Each ASUS hotkey event id, or `None` when the subscription cannot be made.
fn listen(stop: &AtomicBool, mut on_event: impl FnMut(u32)) -> Result<(), String> {
    let services = connect()?;
    let events = unsafe {
        services.ExecNotificationQuery(
            &BSTR::from("WQL"),
            &BSTR::from("SELECT * FROM AsusAtkWmiEvent"),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )
    }
    .map_err(|e| e.to_string())?;
    while !stop.load(Ordering::Relaxed) {
        let mut row: [Option<IWbemClassObject>; 1] = [None];
        let mut returned = 0;
        let hr = unsafe { events.Next(1000, &mut row, &mut returned) };
        if hr.is_err() {
            return Err(hr.to_string());
        }
        if returned == 0 {
            continue;
        }
        if let Some(id) = row[0]
            .take()
            .and_then(|o| get(&o, "EventID"))
            .and_then(|v| i32::try_from(&v).ok())
        {
            on_event(id as u32);
        }
    }
    Ok(())
}

/// Call `on_key` on every Fn+F5 until the returned `Stop` is dropped.
pub fn spawn(on_key: impl Fn() + Send + 'static) -> std::io::Result<Stop> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::Builder::new()
        .name("power-hotkey".into())
        .spawn(move || {
            if let Err(e) = listen(&flag, |id| {
                if is_fan_mode_key(id) {
                    on_key()
                }
            }) {
                eprintln!("ASUS hotkey events: {e}");
            }
        })?;
    Ok(Stop(stop))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fn_f5_event_code() {
        assert!(is_fan_mode_key(0xAE));
        assert!(!is_fan_mode_key(0xC5));
    }

    /// Prints ASUS hotkey event ids for 20 s; `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_events() {
        let stop = AtomicBool::new(false);
        let t = std::time::Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                while t.elapsed().as_secs() < 20 {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                stop.store(true, Ordering::Relaxed);
            });
            println!("listen {:?}", listen(&stop, |id| println!("EVENT {id:#x}")));
        });
    }
}
