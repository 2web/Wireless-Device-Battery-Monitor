//! LibreHardwareMonitor's WMI provider (`root\LibreHardwareMonitor`), available
//! while LHM runs. Most precise source on any hardware.

use super::Value;
use windows::{
    Win32::System::{
        Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
        },
        Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
        Variant::VARIANT,
        Wmi::{
            IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
            WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_S_TIMEDOUT, WbemLocator,
        },
    },
    core::{BSTR, HSTRING, PCWSTR},
};

#[derive(Clone, Debug, PartialEq)]
pub struct LhmSensor {
    pub identifier: String,
    pub name: String,
    pub sensor_type: String,
    pub value: f32,
}

const CPU: [&str; 2] = ["/intelcpu/", "/amdcpu/"];
const GPU: [&str; 2] = ["/gpu-nvidia/", "/gpu-amd/"];
const BOARD: &str = "/lpc/";

/// Hardware part of a sensor identifier: "/gpu-nvidia/0/temperature/0" → "/gpu-nvidia/0/".
fn hardware(identifier: &str) -> Option<&str> {
    let mut slashes = identifier.match_indices('/').map(|(i, _)| i);
    let end = slashes.nth(2)?;
    Some(&identifier[..=end])
}

fn under(s: &LhmSensor, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| s.identifier.starts_with(p))
}

/// Map LHM sensors to `[cpu_temp, gpu_temp, cpu_fan, gpu_fan]`.
pub fn map_sensors(sensors: &[LhmSensor]) -> [Option<Value>; 4] {
    let temps = |prefixes: &'static [&str]| {
        sensors.iter().filter(move |s| {
            s.sensor_type == "Temperature"
                && under(s, prefixes)
                && !s.name.contains("Distance")
                && s.value > 0.0
        })
    };
    let fans = |prefixes: &'static [&str]| {
        sensors
            .iter()
            .filter(move |s| s.sensor_type == "Fan" && under(s, prefixes))
    };
    let hottest =
        |it: &mut dyn Iterator<Item = &LhmSensor>| it.map(|s| s.value).max_by(f32::total_cmp);

    let cpu_temp = temps(&CPU)
        .find(|s| s.name.contains("Package"))
        .map(|s| s.value)
        .or_else(|| hottest(&mut temps(&CPU)));
    // One GPU for both values: the first NVIDIA, else AMD, hardware with a
    // temperature ("/gpu-nvidia/0/"); AMD APUs list their iGPU as /gpu-amd/ too.
    let gpu_hw: Option<&str> = GPU.iter().find_map(|vendor| {
        temps(&GPU)
            .find(|s| s.identifier.starts_with(vendor))
            .and_then(|s| hardware(&s.identifier))
    });
    let gpu_scope: [&str; 1] = [gpu_hw.unwrap_or("/none/")];
    let gpu_temps = || {
        sensors
            .iter()
            .filter(|s| s.sensor_type == "Temperature" && under(s, &gpu_scope) && s.value > 0.0)
    };
    let gpu_temp = gpu_temps()
        .find(|s| s.name == "GPU Core")
        .map(|s| s.value)
        .or_else(|| hottest(&mut gpu_temps()));
    let cpu_fan = fans(&[BOARD])
        .find(|s| s.name.to_ascii_uppercase().contains("CPU"))
        .or_else(|| fans(&[BOARD]).find(|s| s.value > 0.0))
        .map(|s| s.value);
    let gpu_fan = sensors
        .iter()
        .find(|s| s.sensor_type == "Fan" && under(s, &gpu_scope))
        .map(|s| s.value);

    [
        cpu_temp.map(Value::Celsius),
        gpu_temp.map(Value::Celsius),
        cpu_fan.map(|v| Value::Rpm(v.round() as u32)),
        gpu_fan.map(|v| Value::Rpm(v.round() as u32)),
    ]
}

const READ_TIMEOUT_MS: i32 = 1000;

/// WMI connection to LHM. Create and use it on one thread.
pub struct Lhm {
    services: IWbemServices,
}

impl Lhm {
    /// `None` while LHM (or its WMI provider) is not running.
    pub fn connect() -> Option<Self> {
        unsafe {
            // Ignored: already initialised on this thread is fine.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let locator: IWbemLocator =
                CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
            let services = locator
                .ConnectServer(
                    &BSTR::from(r"root\LibreHardwareMonitor"),
                    &BSTR::new(),
                    &BSTR::new(),
                    &BSTR::new(),
                    0,
                    &BSTR::new(),
                    None,
                )
                .ok()?;
            CoSetProxyBlanket(
                &services,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                None,
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )
            .ok()?;
            Some(Self { services })
        }
    }

    /// `None` when the query fails (LHM exited); reconnect later.
    pub fn read(&self) -> Option<Vec<LhmSensor>> {
        let query = "SELECT Identifier, Name, SensorType, Value FROM Sensor \
                     WHERE SensorType='Temperature' OR SensorType='Fan'";
        let mut out = Vec::new();
        unsafe {
            let rows = self
                .services
                .ExecQuery(
                    &BSTR::from("WQL"),
                    &BSTR::from(query),
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )
                .ok()?;
            loop {
                let mut row: [Option<IWbemClassObject>; 1] = [None];
                let mut returned = 0;
                // A hung provider must not stall the polling thread: give up and reconnect later.
                let hr = rows.Next(READ_TIMEOUT_MS, &mut row, &mut returned);
                if hr.0 == WBEM_S_TIMEDOUT.0 {
                    return None;
                }
                if hr.is_err() || returned == 0 {
                    break;
                }
                let Some(obj) = row[0].take() else { break };
                let text = |name: &str| get(&obj, name).map(|v| v.to_string());
                let (Some(identifier), Some(name), Some(sensor_type)) =
                    (text("Identifier"), text("Name"), text("SensorType"))
                else {
                    continue;
                };
                let Some(value) = get(&obj, "Value").and_then(|v| f64::try_from(&v).ok()) else {
                    continue;
                };
                out.push(LhmSensor {
                    identifier,
                    name,
                    sensor_type,
                    value: value as f32,
                });
            }
        }
        Some(out)
    }
}

fn get(obj: &IWbemClassObject, name: &str) -> Option<VARIANT> {
    let name = HSTRING::from(name);
    let mut v = VARIANT::default();
    unsafe { obj.Get(PCWSTR(name.as_ptr()), 0, &mut v, None, None) }.ok()?;
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::Value;

    fn s(identifier: &str, name: &str, sensor_type: &str, value: f32) -> LhmSensor {
        LhmSensor {
            identifier: identifier.into(),
            name: name.into(),
            sensor_type: sensor_type.into(),
            value,
        }
    }

    const CPU_TEMP: usize = 0;
    const GPU_TEMP: usize = 1;
    const CPU_FAN: usize = 2;
    const GPU_FAN: usize = 3;

    #[test]
    fn cpu_package_wins_over_cores() {
        let v = map_sensors(&[
            s(
                "/intelcpu/0/temperature/0",
                "CPU Core #1",
                "Temperature",
                69.0,
            ),
            s(
                "/intelcpu/0/temperature/1",
                "CPU Core #2",
                "Temperature",
                74.0,
            ),
            s(
                "/intelcpu/0/temperature/5",
                "CPU Package",
                "Temperature",
                71.0,
            ),
        ]);
        assert_eq!(v[CPU_TEMP], Some(Value::Celsius(71.0)));
    }

    #[test]
    fn hottest_core_without_package() {
        let v = map_sensors(&[
            s(
                "/intelcpu/0/temperature/0",
                "CPU Core #1",
                "Temperature",
                69.0,
            ),
            s(
                "/intelcpu/0/temperature/1",
                "CPU Core #2",
                "Temperature",
                74.0,
            ),
        ]);
        assert_eq!(v[CPU_TEMP], Some(Value::Celsius(74.0)));
        let amd = map_sensors(&[s(
            "/amdcpu/0/temperature/2",
            "Core (Tctl/Tdie)",
            "Temperature",
            65.0,
        )]);
        assert_eq!(amd[CPU_TEMP], Some(Value::Celsius(65.0)));
    }

    #[test]
    fn gpu_core_and_gpu_fan() {
        let v = map_sensors(&[
            s(
                "/gpu-nvidia/0/temperature/0",
                "GPU Core",
                "Temperature",
                58.0,
            ),
            s("/gpu-nvidia/0/fan/0", "GPU Fan", "Fan", 0.0),
            s(
                "/gpu-intel-integrated/0/temperature/0",
                "GPU Core",
                "Temperature",
                90.0,
            ),
        ]);
        assert_eq!(v[GPU_TEMP], Some(Value::Celsius(58.0)));
        assert_eq!(v[GPU_FAN], Some(Value::Rpm(0)));
    }

    #[test]
    fn cpu_fan_from_board_by_name_then_first_nonzero() {
        let named = map_sensors(&[
            s("/lpc/nct6798d/fan/0", "Fan #1", "Fan", 900.0),
            s("/lpc/nct6798d/fan/1", "CPU Fan", "Fan", 1200.0),
        ]);
        assert_eq!(named[CPU_FAN], Some(Value::Rpm(1200)));
        let unnamed = map_sensors(&[
            s("/lpc/nct6798d/fan/0", "Fan #1", "Fan", 0.0),
            s("/lpc/nct6798d/fan/1", "Fan #2", "Fan", 850.0),
        ]);
        assert_eq!(unnamed[CPU_FAN], Some(Value::Rpm(850)));
    }

    #[test]
    fn discrete_nvidia_wins_over_amd_igpu_and_fan_comes_from_the_same_gpu() {
        let v = map_sensors(&[
            s("/gpu-amd/0/temperature/0", "GPU Core", "Temperature", 48.0),
            s("/gpu-amd/0/fan/0", "GPU Fan", "Fan", 0.0),
            s(
                "/gpu-nvidia/0/temperature/0",
                "GPU Core",
                "Temperature",
                63.0,
            ),
            s("/gpu-nvidia/0/fan/0", "GPU Fan", "Fan", 2100.0),
        ]);
        assert_eq!(v[GPU_TEMP], Some(Value::Celsius(63.0)));
        assert_eq!(v[GPU_FAN], Some(Value::Rpm(2100)));
    }

    #[test]
    fn nothing_without_sensors() {
        assert_eq!(map_sensors(&[]), [None; 4]);
    }

    /// Prints live values while LHM runs; `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_read() {
        let lhm = Lhm::connect();
        println!("connected: {}", lhm.is_some());
        if let Some(sensors) = lhm.and_then(|l| l.read()) {
            println!("{:?}", map_sensors(&sensors));
        }
    }
}
