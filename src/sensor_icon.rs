//! Tray bitmaps for the CPU/GPU sensor icons: up to three characters drawn with
//! GDI, plus a colour bar (CPU blue, GPU green; dashed for fans, solid for temps).

use crate::model::SensorIcons;
use crate::sensors::{ALL, Metric, Snapshot, Tone};
use windows_sys::Win32::{
    Foundation::{RECT, SIZE},
    Graphics::Gdi::{
        ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS,
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS,
        DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW,
        FF_SWISS, FW_SEMIBOLD, GdiFlush, GetTextExtentPoint32W, OUT_DEFAULT_PRECIS, SelectObject,
        SetBkMode, SetTextColor, TRANSPARENT, VARIABLE_PITCH,
    },
};

const CPU_BAR: [u8; 3] = [0x0A, 0x84, 0xFF];
const GPU_BAR: [u8; 3] = [0x30, 0xD1, 0x58];
const WARM: [u8; 3] = [0xFF, 0x9F, 0x0A];
const HOT: [u8; 3] = [0xFF, 0x45, 0x3A];

pub fn bar_height(size: u32) -> u32 {
    (size / 10).max(2)
}

/// Stable tray icon id for each metric.
pub fn tray_id(m: Metric) -> &'static str {
    match m {
        Metric::CpuTemp => "sensor-cpu-temp",
        Metric::GpuTemp => "sensor-gpu-temp",
        Metric::CpuFan => "sensor-cpu-fan",
        Metric::GpuFan => "sensor-gpu-fan",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventTarget {
    Battery,
    Sensor,
}

/// Which icon a tray event came from: only the battery icon has the custom tooltip.
pub fn event_target(id: &str) -> EventTarget {
    if id.starts_with("sensor-") {
        EventTarget::Sensor
    } else {
        EventTarget::Battery
    }
}

/// What to do with one sensor tray slot. Slots are created once, in fixed order,
/// and only hidden/shown afterwards: Windows remembers "show on taskbar" per
/// icon id, and tray-icon hands out ids in creation order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotChange {
    Nothing,
    Hide,
    Redraw,
    Show { redraw: bool },
}

/// `drawn`: what the slot's bitmap shows; `visible`: whether it is shown;
/// `next`: what it should show, `None` to hide it.
pub fn slot_change<K: PartialEq>(drawn: Option<K>, visible: bool, next: Option<K>) -> SlotChange {
    let Some(next) = next else {
        return if visible {
            SlotChange::Hide
        } else {
            SlotChange::Nothing
        };
    };
    let redraw = drawn.as_ref() != Some(&next);
    match (visible, redraw) {
        (true, false) => SlotChange::Nothing,
        (true, true) => SlotChange::Redraw,
        (false, redraw) => SlotChange::Show { redraw },
    }
}

/// Icons to show: a value exists and the user did not switch the metric off.
pub fn wanted(snap: &Snapshot, prefs: &SensorIcons) -> [bool; 4] {
    ALL.map(|m| snap[m as usize].is_some() && prefs.enabled(m))
}

/// Grayscale coverage (0..=255 per pixel) of `text` rendered white on black
/// into the top `height` rows of a `size`-wide bitmap.
fn text_coverage(text: &str, size: u32, height: u32) -> Vec<u8> {
    let n = (size * size) as usize;
    let mut coverage = vec![0u8; n];
    let wide: Vec<u16> = text.encode_utf16().collect();
    // GDI text calls crash on an empty (dangling-pointer) string.
    if wide.is_empty() {
        return coverage;
    }
    let face: Vec<u16> = "Segoe UI Semibold".encode_utf16().chain([0]).collect();
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return coverage;
        }
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(
            dc,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if bmp.is_null() || bits.is_null() {
            DeleteDC(dc);
            return coverage;
        }
        let old_bmp = SelectObject(dc, bmp);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, 0x00FF_FFFF);
        // Largest font whose text fits the width (and the text band height).
        let mut font_px = height as i32;
        let mut font = std::ptr::null_mut();
        let mut old_font = std::ptr::null_mut();
        while font_px >= 6 {
            font = CreateFontW(
                -font_px,
                0,
                0,
                0,
                FW_SEMIBOLD as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                ANTIALIASED_QUALITY as u32,
                (VARIABLE_PITCH | FF_SWISS) as u32,
                face.as_ptr(),
            );
            let prev = SelectObject(dc, font);
            let mut ext = SIZE { cx: 0, cy: 0 };
            GetTextExtentPoint32W(dc, wide.as_ptr(), wide.len() as i32, &mut ext);
            if ext.cx <= size as i32 {
                old_font = prev;
                break;
            }
            SelectObject(dc, prev);
            DeleteObject(font);
            font = std::ptr::null_mut();
            font_px -= 1;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: size as i32,
            bottom: height as i32,
        };
        let mut text_buf = wide.clone();
        DrawTextW(
            dc,
            text_buf.as_mut_ptr(),
            text_buf.len() as i32,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        GdiFlush();
        let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), n * 4);
        for (c, bgra) in coverage.iter_mut().zip(pixels.chunks_exact(4)) {
            *c = bgra[0].max(bgra[1]).max(bgra[2]);
        }
        SelectObject(dc, old_bmp);
        if !font.is_null() {
            // A GDI object must be deselected before it is deleted.
            SelectObject(dc, old_font);
            DeleteObject(font);
        }
        DeleteObject(bmp);
        DeleteDC(dc);
    }
    coverage
}

/// RGBA pixels (row-major, top-down) for one sensor icon.
pub fn rgba(text: &str, metric: Metric, tone: Tone, dark: bool, size: u32) -> Vec<u8> {
    let bar = bar_height(size);
    let text_height = size - bar - 1;
    let ink = match tone {
        Tone::Normal if dark => [0xFF, 0xFF, 0xFF],
        Tone::Normal => [0x1C, 0x1C, 0x1C],
        Tone::Warm => WARM,
        Tone::Hot => HOT,
    };
    let coverage = text_coverage(text, size, text_height);
    let mut out = vec![0u8; (size * size * 4) as usize];
    for (px, c) in out.chunks_exact_mut(4).zip(&coverage) {
        if *c > 0 {
            px[..3].copy_from_slice(&ink);
            px[3] = *c;
        }
    }
    let colour = if metric.is_gpu() { GPU_BAR } else { CPU_BAR };
    let dash = (size / 8).max(2);
    for y in size - bar..size {
        for x in 0..size {
            if metric.is_fan() && (x / dash) % 2 == 1 {
                continue;
            }
            let i = ((y * size + x) * 4) as usize;
            out[i..i + 3].copy_from_slice(&colour);
            out[i + 3] = 0xFF;
        }
    }
    out
}

pub fn draw(
    text: &str,
    metric: Metric,
    tone: Tone,
    a: crate::icon::Appearance,
) -> Result<tray_icon::Icon, String> {
    tray_icon::Icon::from_rgba(rgba(text, metric, tone, a.dark, a.size), a.size, a.size)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SensorIcons;
    use crate::sensors::{Metric, Sample, SensorSource, Tone, Value};

    fn px(buf: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        buf[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn rgba_has_text_and_bar() {
        let size = 32;
        let bar = bar_height(size);
        let buf = rgba("94°", Metric::CpuTemp, Tone::Hot, true, size);
        assert_eq!(buf.len(), (size * size * 4) as usize);
        let text_rows = (0..size - bar - 1).flat_map(|y| (0..size).map(move |x| (x, y)));
        assert!(
            text_rows
                .clone()
                .any(|(x, y)| px(&buf, size, x, y)[3] > 128)
        );
        for x in 0..size {
            assert_eq!(px(&buf, size, x, size - 1), [0x0A, 0x84, 0xFF, 0xFF]);
        }
        let fan = rgba("4.0", Metric::GpuFan, Tone::Normal, true, size);
        let row: Vec<_> = (0..size).map(|x| px(&fan, size, x, size - 1)).collect();
        assert!(row.contains(&[0x30, 0xD1, 0x58, 0xFF]));
        assert!(row.iter().any(|p| p[3] == 0), "fan bar must be dashed");
    }

    #[test]
    fn sensor_tray_set_follows_prefs() {
        let v = |value| {
            Some(Sample {
                value,
                source: SensorSource::Asus,
            })
        };
        let snap = [
            v(Value::Celsius(90.0)),
            None,
            v(Value::Rpm(4000)),
            v(Value::Rpm(0)),
        ];
        let mut prefs = SensorIcons::default();
        assert_eq!(wanted(&snap, &prefs), [true, false, true, true]);
        prefs.set(Metric::GpuFan, false);
        assert_eq!(wanted(&snap, &prefs), [true, false, true, false]);
    }

    /// Writes a preview strip to `$SENSOR_ICON_PREVIEW`; `--ignored`.
    #[test]
    #[ignore]
    fn preview() {
        let path = std::env::var("SENSOR_ICON_PREVIEW").unwrap();
        let icons = [
            ("94°", Metric::CpuTemp, Tone::Hot),
            ("58°", Metric::GpuTemp, Tone::Normal),
            ("4.0", Metric::CpuFan, Tone::Normal),
            ("0", Metric::GpuFan, Tone::Normal),
            ("—", Metric::GpuTemp, Tone::Normal),
            ("83°", Metric::CpuTemp, Tone::Warm),
        ];
        for (size, scale) in [(32u32, 4u32), (24, 4)] {
            let mut img = image::RgbaImage::new(size * icons.len() as u32, size * 2);
            for (i, (t, m, tone)) in icons.iter().enumerate() {
                for (row, dark) in [(0, true), (1, false)] {
                    let buf = rgba(t, *m, *tone, dark, size);
                    let bg = if dark { [32, 32, 32] } else { [240, 240, 240] };
                    for y in 0..size {
                        for x in 0..size {
                            let p = px(&buf, size, x, y);
                            let a = p[3] as u32;
                            let mix =
                                |c: usize| ((p[c] as u32 * a + bg[c] * (255 - a)) / 255) as u8;
                            img.put_pixel(
                                i as u32 * size + x,
                                row * size + y,
                                image::Rgba([mix(0), mix(1), mix(2), 255]),
                            );
                        }
                    }
                }
            }
            let big = image::imageops::resize(
                &img,
                img.width() * scale,
                img.height() * scale,
                image::imageops::FilterType::Nearest,
            );
            big.save(format!("{path}-{size}.png")).unwrap();
        }
    }

    #[test]
    fn rendering_does_not_leak_gdi_objects() {
        use windows_sys::Win32::System::Threading::{
            GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources,
        };
        let count = || unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
        rgba("94°", Metric::CpuTemp, Tone::Hot, true, 32);
        let before = count();
        for i in 0..200 {
            rgba(
                &format!("{}°", i % 100),
                Metric::CpuTemp,
                Tone::Normal,
                true,
                32,
            );
        }
        let after = count();
        assert!(
            after <= before + 5,
            "GDI objects grew from {before} to {after}"
        );
    }

    #[test]
    fn empty_placeholder_renders_only_the_bar() {
        let size = 32;
        let buf = rgba("", Metric::CpuTemp, Tone::Normal, true, size);
        assert!(
            (0..size - bar_height(size)).all(|y| (0..size).all(|x| px(&buf, size, x, y)[3] == 0))
        );
    }

    #[test]
    fn switching_a_metric_off_hides_its_icon_instead_of_dropping_it() {
        use SlotChange::*;
        let shown = Some("94°");
        assert_eq!(slot_change(shown, true, None), Hide);
        assert_eq!(slot_change(shown, false, None), Nothing);
        assert_eq!(
            slot_change(shown, false, Some("94°")),
            Show { redraw: false }
        );
        assert_eq!(
            slot_change(shown, false, Some("95°")),
            Show { redraw: true }
        );
        assert_eq!(slot_change(shown, true, Some("94°")), Nothing);
        assert_eq!(slot_change(shown, true, Some("95°")), Redraw);
        assert_eq!(slot_change(None, false, Some("95°")), Show { redraw: true });
    }

    #[test]
    fn event_routing_by_icon_id() {
        assert_eq!(event_target("battery"), EventTarget::Battery);
        for m in crate::sensors::ALL {
            assert_eq!(event_target(tray_id(m)), EventTarget::Sensor);
        }
    }
}
