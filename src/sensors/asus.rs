//! ASUS laptops: fan speeds (and on some models CPU temperature) through the
//! ATKACPI driver, the same read-only `DSTS` query Armoury Crate and G-Helper use.

use windows_sys::Win32::{
    Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    },
    System::IO::DeviceIoControl,
};

const IOCTL: u32 = 0x0022_240C;
const DSTS: u32 = 0x5354_5344; // "DSTS" little endian
const DEVS: u32 = 0x5356_4544; // "DEVS" little endian
const CPU_FAN: u32 = 0x0011_0013;
const GPU_FAN: u32 = 0x0011_0014;
const CPU_TEMP: u32 = 0x0012_0094;
const PRESENT: u32 = 0x0001_0000;
const UNSUPPORTED: u32 = 0xFFFF_FFFE;

/// Fan speed in rpm: presence bit set, low 16 bits are hundreds of rpm.
pub fn parse_fan(status: u32) -> Option<u32> {
    (status & PRESENT != 0 && status != UNSUPPORTED).then(|| (status & 0xFFFF) * 100)
}

/// Temperature in °C: presence bit set and a plausible value (0 = unsupported model).
pub fn parse_temp(status: u32) -> Option<f32> {
    let c = status & 0xFFFF;
    (status & PRESENT != 0 && status != UNSUPPORTED && (30..=110).contains(&c)).then_some(c as f32)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AsusValues {
    pub cpu_fan: Option<u32>,
    pub gpu_fan: Option<u32>,
    pub cpu_temp: Option<f32>,
}

/// Open handle to `\\.\ATKACPI`; absent on non-ASUS machines.
pub struct Asus(HANDLE);

// The handle is only used from the polling thread that owns it.
unsafe impl Send for Asus {}

impl Asus {
    pub fn open() -> Option<Self> {
        let name: Vec<u16> = r"\\.\ATKACPI".encode_utf16().chain([0]).collect();
        let h = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        (h != INVALID_HANDLE_VALUE && !h.is_null()).then_some(Self(h))
    }

    pub fn dsts(&self, device: u32) -> Option<u32> {
        self.call([DSTS, 8, device, 0])
    }

    /// Set an ATK device; returns the firmware's result word.
    pub fn devs(&self, device: u32, value: u32) -> Option<u32> {
        self.call([DEVS, 8, device, value])
    }

    fn call(&self, input: [u32; 4]) -> Option<u32> {
        let mut output = [0u32; 4];
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                IOCTL,
                input.as_ptr().cast(),
                size_of_val(&input) as u32,
                output.as_mut_ptr().cast(),
                size_of_val(&output) as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        (ok != 0 && returned >= 4).then_some(output[0])
    }

    pub fn read(&self) -> AsusValues {
        AsusValues {
            cpu_fan: self.dsts(CPU_FAN).and_then(parse_fan),
            gpu_fan: self.dsts(GPU_FAN).and_then(parse_fan),
            cpu_temp: self.dsts(CPU_TEMP).and_then(parse_temp),
        }
    }
}

impl Drop for Asus {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_fan_reads_hundreds_of_rpm_when_present() {
        assert_eq!(parse_fan(0x0001_0028), Some(4000));
        assert_eq!(parse_fan(0x0001_0000), Some(0));
        assert_eq!(parse_fan(0x0000_0028), None);
        assert_eq!(parse_fan(0xFFFF_FFFE), None);
    }

    #[test]
    fn parse_temp_accepts_only_plausible_present_values() {
        assert_eq!(parse_temp(0), None);
        assert_eq!(parse_temp(0x0001_0040), Some(64.0));
        assert_eq!(parse_temp(0x0001_00C8), None);
    }

    /// Prints live values; run with `--ignored --nocapture` on an ASUS laptop.
    #[test]
    #[ignore]
    fn live_read() {
        println!("{:?}", Asus::open().map(|a| a.read()));
    }
}
