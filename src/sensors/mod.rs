//! CPU/GPU temperature and fan sensors shown as separate tray icons (Windows).
//! The value types and formatting here are platform independent; the sources
//! and the polling thread are Windows only.
// Only `Metric` (used by Prefs) is reachable outside Windows.
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
pub mod asus;
#[cfg(windows)]
pub mod d3dkmt;
#[cfg(windows)]
pub mod lhm;
#[cfg(windows)]
pub mod thermal_zone;

use crate::view::strings::{Locale, label};
use serde::{Deserialize, Serialize};

/// One of the four values that can get its own tray icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Metric {
    CpuTemp,
    GpuTemp,
    CpuFan,
    GpuFan,
}

/// Every metric, in snapshot order.
pub const ALL: [Metric; 4] = [
    Metric::CpuTemp,
    Metric::GpuTemp,
    Metric::CpuFan,
    Metric::GpuFan,
];

impl Metric {
    pub fn is_gpu(self) -> bool {
        matches!(self, Self::GpuTemp | Self::GpuFan)
    }

    pub fn is_fan(self) -> bool {
        matches!(self, Self::CpuFan | Self::GpuFan)
    }

    fn key(self) -> &'static str {
        match self {
            Self::CpuTemp => "sensor.cpu_temp",
            Self::GpuTemp => "sensor.gpu_temp",
            Self::CpuFan => "sensor.cpu_fan",
            Self::GpuFan => "sensor.gpu_fan",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Celsius(f32),
    Rpm(u32),
    /// The GPU reported a temperature before and now reports none: it is asleep.
    Asleep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SensorSource {
    Lhm,
    Asus,
    D3dkmt,
    ThermalZone,
}

impl SensorSource {
    fn key(self) -> &'static str {
        match self {
            Self::Lhm => "sensor.source.lhm",
            Self::Asus => "sensor.source.asus",
            Self::D3dkmt => "sensor.source.d3dkmt",
            Self::ThermalZone => "sensor.source.thermal_zone",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub value: Value,
    pub source: SensorSource,
}

/// Colour of the icon text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tone {
    Normal,
    Warm,
    Hot,
}

/// The at most three characters drawn on the icon.
pub fn icon_text(v: Value) -> String {
    match v {
        Value::Celsius(c) => {
            let c = c.round() as i32;
            if c >= 100 {
                c.to_string()
            } else {
                format!("{c}°")
            }
        }
        Value::Rpm(0) => "0".into(),
        Value::Rpm(r) if r >= 10_000 => format!("{}k", r / 1000),
        Value::Rpm(r) => format!("{}.{}", r / 1000, r % 1000 / 100),
        Value::Asleep => "—".into(),
    }
}

pub fn tone(v: Value) -> Tone {
    match v {
        Value::Celsius(c) if c >= 90.0 => Tone::Hot,
        Value::Celsius(c) if c >= 80.0 => Tone::Warm,
        _ => Tone::Normal,
    }
}

pub fn tooltip(m: Metric, s: Sample, locale: Locale) -> String {
    let name = label(locale, m.key());
    let approx = if s.source == SensorSource::ThermalZone {
        "≈"
    } else {
        ""
    };
    let value = match s.value {
        Value::Asleep => return format!("{name}: {}", label(locale, "sensor.asleep")),
        Value::Celsius(c) => format!("{approx}{} °C", c.round() as i32),
        Value::Rpm(r) => format!("{r} {}", label(locale, "sensor.rpm")),
    };
    format!("{name}: {value} ({})", label(locale, s.source.key()))
}

/// One entry per metric, in [`ALL`] order.
pub type Snapshot = [Option<Sample>; 4];

/// First available candidate. Order: LHM, ASUS, D3DKMT, thermal zone.
pub fn pick(candidates: [Option<Sample>; 4]) -> Option<Sample> {
    candidates.into_iter().flatten().next()
}

/// Keeps the last value through up to three failed polls, so one hiccup does
/// not make an icon blink away.
#[derive(Default)]
pub struct Holder {
    last: Option<Sample>,
    misses: u8,
}

impl Holder {
    const MAX_MISSES: u8 = 3;

    pub fn update(&mut self, fresh: Option<Sample>) -> Option<Sample> {
        if fresh.is_some() {
            self.last = fresh;
            self.misses = 0;
        } else {
            self.misses = self.misses.saturating_add(1);
            if self.misses > Self::MAX_MISSES {
                self.last = None;
            }
        }
        self.last
    }
}

/// Merge one poll of every source into a snapshot, per metric in priority
/// order LHM → ASUS → D3DKMT → thermal zone.
#[cfg(windows)]
pub fn combine(
    lhm: [Option<Value>; 4],
    asus: &asus::AsusValues,
    gpu: (Option<Value>, Option<Value>),
    zone: Option<f32>,
) -> Snapshot {
    let s = |source| move |value| Sample { value, source };
    let lhm = |m: Metric| lhm[m as usize].map(s(SensorSource::Lhm));
    let asus_value = |m: Metric| {
        match m {
            Metric::CpuTemp => asus.cpu_temp.map(Value::Celsius),
            Metric::CpuFan => asus.cpu_fan.map(Value::Rpm),
            Metric::GpuFan => asus.gpu_fan.map(Value::Rpm),
            Metric::GpuTemp => None,
        }
        .map(s(SensorSource::Asus))
    };
    let driver = |m: Metric| {
        match m {
            Metric::GpuTemp => gpu.0,
            Metric::GpuFan => gpu.1,
            _ => None,
        }
        .map(s(SensorSource::D3dkmt))
    };
    let thermal = |m: Metric| {
        (m == Metric::CpuTemp)
            .then_some(zone)
            .flatten()
            .map(|c| Sample {
                value: Value::Celsius(c),
                source: SensorSource::ThermalZone,
            })
    };
    ALL.map(|m| pick([lhm(m), asus_value(m), driver(m), thermal(m)]))
}

/// Poll every source every 2 s on a dedicated thread; `post` receives each
/// snapshot that differs from the previous one.
#[cfg(windows)]
pub fn spawn(
    post: impl Fn(Snapshot) + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    use std::time::{Duration, Instant};
    const PERIOD: Duration = Duration::from_secs(2);
    const LHM_RETRY: Duration = Duration::from_secs(30);
    std::thread::Builder::new()
        .name("sensors".into())
        .spawn(move || {
            let asus = asus::Asus::open();
            let mut zones = thermal_zone::ThermalZones::open();
            let mut gpu = d3dkmt::GpuTracker::default();
            let mut lhm: Option<lhm::Lhm> = None;
            let mut lhm_tried: Option<Instant> = None;
            let mut holders: [Holder; 4] = Default::default();
            let mut last: Option<Snapshot> = None;
            loop {
                if lhm.is_none() && lhm_tried.is_none_or(|t| t.elapsed() >= LHM_RETRY) {
                    lhm = lhm::Lhm::connect();
                    lhm_tried = Some(Instant::now());
                }
                let lhm_values = match lhm.as_ref().map(lhm::Lhm::read) {
                    Some(Some(sensors)) => lhm::map_sensors(&sensors),
                    Some(None) => {
                        lhm = None;
                        [None; 4]
                    }
                    None => [None; 4],
                };
                let asus_values = asus.as_ref().map(asus::Asus::read).unwrap_or_default();
                let gpu_values = gpu.update(&d3dkmt::enumerate());
                let zone = zones.as_mut().and_then(thermal_zone::ThermalZones::read);
                let fresh = combine(lhm_values, &asus_values, gpu_values, zone);
                let mut snap: Snapshot = [None; 4];
                for (i, h) in holders.iter_mut().enumerate() {
                    snap[i] = h.update(fresh[i]);
                }
                if last != Some(snap) {
                    last = Some(snap);
                    post(snap);
                }
                std::thread::sleep(PERIOD);
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::strings::Locale;

    #[test]
    fn icon_text_formats() {
        assert_eq!(icon_text(Value::Celsius(61.6)), "62°");
        assert_eq!(icon_text(Value::Celsius(105.2)), "105");
        assert_eq!(icon_text(Value::Rpm(0)), "0");
        assert_eq!(icon_text(Value::Rpm(4000)), "4.0");
        assert_eq!(icon_text(Value::Rpm(9990)), "9.9");
        assert_eq!(icon_text(Value::Rpm(12400)), "12k");
        assert_eq!(icon_text(Value::Asleep), "—");
    }

    #[test]
    fn tone_thresholds() {
        assert_eq!(tone(Value::Celsius(79.9)), Tone::Normal);
        assert_eq!(tone(Value::Celsius(80.0)), Tone::Warm);
        assert_eq!(tone(Value::Celsius(90.0)), Tone::Hot);
        assert_eq!(tone(Value::Rpm(9000)), Tone::Normal);
    }

    #[test]
    fn tooltip_names_metric_value_and_source() {
        let s = Sample {
            value: Value::Rpm(4000),
            source: SensorSource::Asus,
        };
        assert_eq!(
            tooltip(Metric::CpuFan, s, Locale::Ru),
            "Вентилятор CPU: 4000 об/мин (ASUS)"
        );
        let t = Sample {
            value: Value::Celsius(94.0),
            source: SensorSource::ThermalZone,
        };
        assert_eq!(
            tooltip(Metric::CpuTemp, t, Locale::Ru),
            "Температура CPU: ≈94 °C (термозона ACPI)"
        );
        let a = Sample {
            value: Value::Asleep,
            source: SensorSource::D3dkmt,
        };
        assert_eq!(
            tooltip(Metric::GpuTemp, a, Locale::Ru),
            "Температура GPU: видеокарта в режиме сна"
        );
    }
}

#[cfg(test)]
mod pick_tests {
    use super::*;

    fn s(value: Value, source: SensorSource) -> Option<Sample> {
        Some(Sample { value, source })
    }

    #[test]
    fn pick_prefers_lhm_per_metric() {
        let asus = s(Value::Rpm(4000), SensorSource::Asus);
        let lhm = s(Value::Rpm(3900), SensorSource::Lhm);
        assert_eq!(pick([None, asus, None, None]), asus);
        assert_eq!(pick([lhm, asus, None, None]), lhm);
        assert_eq!(pick([None, None, None, None]), None);
    }

    #[test]
    fn holder_keeps_value_for_three_misses() {
        let v = s(Value::Celsius(60.0), SensorSource::D3dkmt);
        let mut h = Holder::default();
        assert_eq!(h.update(v), v);
        for _ in 0..3 {
            assert_eq!(h.update(None), v);
        }
        assert_eq!(h.update(None), None);
        assert_eq!(h.update(v), v);
    }

    #[test]
    fn holder_never_emits_without_a_first_value() {
        let mut h = Holder::default();
        for _ in 0..5 {
            assert_eq!(h.update(None), None);
        }
    }
}

#[cfg(all(test, windows))]
mod combine_tests {
    use super::*;

    #[test]
    fn combine_routes_each_metric() {
        let lhm = [None, Some(Value::Celsius(60.0)), None, None];
        let asus = asus::AsusValues {
            cpu_fan: Some(4000),
            gpu_fan: Some(0),
            cpu_temp: None,
        };
        let gpu = (Some(Value::Celsius(57.6)), None);
        let snap = combine(lhm, &asus, gpu, Some(94.0));
        let sample = |value, source| Some(Sample { value, source });
        assert_eq!(
            snap[0],
            sample(Value::Celsius(94.0), SensorSource::ThermalZone)
        );
        assert_eq!(snap[1], sample(Value::Celsius(60.0), SensorSource::Lhm));
        assert_eq!(snap[2], sample(Value::Rpm(4000), SensorSource::Asus));
        assert_eq!(snap[3], sample(Value::Rpm(0), SensorSource::Asus));
    }

    #[test]
    fn asus_cpu_temperature_beats_thermal_zone() {
        let asus = asus::AsusValues {
            cpu_temp: Some(70.0),
            ..Default::default()
        };
        let snap = combine([None; 4], &asus, (None, None), Some(94.0));
        assert_eq!(snap[0].map(|s| s.source), Some(SensorSource::Asus));
    }
}
