//! Built-in display brightness through WMI (`root\wmi`,
//! `WmiMonitorBrightnessMethods.WmiSetBrightness`). No admin rights needed.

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
            WBEM_FLAG_RETURN_IMMEDIATELY, WbemLocator,
        },
    },
    core::{BSTR, HSTRING, PCWSTR},
};

/// `root\wmi` services for the calling thread (also used by `hotkey`).
pub(super) fn connect() -> Result<IWbemServices, String> {
    unsafe {
        // Already initialised on this thread is fine.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| e.to_string())?;
        let services = locator
            .ConnectServer(
                &BSTR::from(r"root\wmi"),
                &BSTR::new(),
                &BSTR::new(),
                &BSTR::new(),
                0,
                &BSTR::new(),
                None,
            )
            .map_err(|e| e.to_string())?;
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
        .map_err(|e| e.to_string())?;
        Ok(services)
    }
}

fn first(services: &IWbemServices, class: &str) -> Option<IWbemClassObject> {
    unsafe {
        let rows = services
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from(format!("SELECT * FROM {class}")),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .ok()?;
        let mut row: [Option<IWbemClassObject>; 1] = [None];
        let mut returned = 0;
        let hr = rows.Next(2000, &mut row, &mut returned);
        if hr.is_err() || returned == 0 {
            return None;
        }
        row[0].take()
    }
}

pub(super) fn get(obj: &IWbemClassObject, name: &str) -> Option<VARIANT> {
    let name = HSTRING::from(name);
    let mut v = VARIANT::default();
    unsafe { obj.Get(PCWSTR(name.as_ptr()), 0, &mut v, None, None) }.ok()?;
    Some(v)
}

fn put(obj: &IWbemClassObject, name: &str, v: &VARIANT) -> Result<(), String> {
    let name = HSTRING::from(name);
    unsafe { obj.Put(PCWSTR(name.as_ptr()), 0, v, 0) }.map_err(|e| e.to_string())
}

/// A panel whose brightness WMI can set (laptop built-in display).
pub fn brightness_supported() -> bool {
    connect().is_ok_and(|s| first(&s, "WmiMonitorBrightnessMethods").is_some())
}

/// Current brightness of the built-in panel, percent.
#[cfg(test)]
pub fn current_brightness() -> Option<u8> {
    let s = connect().ok()?;
    let obj = first(&s, "WmiMonitorBrightness")?;
    let v = get(&obj, "CurrentBrightness")?;
    i32::try_from(&v).ok().map(|b| b.clamp(0, 100) as u8)
}

pub fn set_brightness(percent: u8) -> Result<(), String> {
    let s = connect()?;
    let target = first(&s, "WmiMonitorBrightnessMethods").ok_or("no WMI brightness")?;
    let path = get(&target, "__PATH").ok_or("no __PATH")?.to_string();
    unsafe {
        let mut class = None;
        s.GetObject(
            &BSTR::from("WmiMonitorBrightnessMethods"),
            Default::default(),
            None,
            Some(&mut class),
            None,
        )
        .map_err(|e| e.to_string())?;
        let class = class.ok_or("no class")?;
        let method = HSTRING::from("WmiSetBrightness");
        let mut in_def = None;
        class
            .GetMethod(
                PCWSTR(method.as_ptr()),
                0,
                &mut in_def,
                std::ptr::null_mut(),
            )
            .map_err(|e| e.to_string())?;
        let params = in_def
            .ok_or("no in-params")?
            .SpawnInstance(0)
            .map_err(|e| e.to_string())?;
        put(&params, "Timeout", &VARIANT::from(1i32))?;
        put(
            &params,
            "Brightness",
            &VARIANT::from(percent.min(100) as i32),
        )?;
        s.ExecMethod(
            &BSTR::from(path),
            &BSTR::from("WmiSetBrightness"),
            Default::default(),
            None,
            &params,
            None,
            None,
        )
        .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Re-sets the current brightness; `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_brightness() {
        println!("supported {}", brightness_supported());
        let cur = current_brightness();
        println!("current {cur:?}");
        if let Some(b) = cur {
            println!("set {:?}", set_brightness(b));
            println!("after {:?}", current_brightness());
        }
    }
}
