//! CPU/GPU temperature and fan sensors shown as separate tray icons (Windows).
//! The value types and formatting here are platform independent; the sources
//! and the polling thread are Windows only.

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
