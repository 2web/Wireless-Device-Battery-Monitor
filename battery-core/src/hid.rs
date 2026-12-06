//! HID discovery and polling sessions.
use crate::{
    BatteryCapability, ConnectionKind, Descriptor, DeviceCategory, DeviceIdentity, EngineMode,
    Kind, ModelSource, ProbedRoute, Reading, codec, sinowealth,
};
use hidapi::HidApi;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Non-fatal discovery problems surfaced in the panel (upstream vendors; never produced here).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DiscoveryWarning {
    LogiLongEndpoint(u16),
    LogiDeviceType,
    OmniPairingPort,
    OmniPairingList,
    OmniDeviceEndpoint,
}

/// A receiver-connected keyboard physically present in the latest inventory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyboardPresence {
    pub id: String,
    pub serial: Option<String>,
}

/// Result of one complete HID scan.
pub struct Inventory {
    pub targets: Vec<Target>,
    pub keyboards: Vec<KeyboardPresence>,
    pub unpaired: Vec<Descriptor>,
    pub warnings: Vec<DiscoveryWarning>,
}

/// Identity change observed while polling (none of the implemented protocols emit one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityUpdate {
    pub identity: DeviceIdentity,
}

/// Stable logical id: the same mouse keeps its name and alias across receiver and cable.
const SINOWEALTH_ID: &str = "hid:258a:002f:Mouse:sinowealth";

/// A pollable HID device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub info: Descriptor,
    serial: Option<String>,
}

impl Target {
    fn sinowealth(endpoints: &[sinowealth::Endpoint]) -> Self {
        let wired = endpoints.iter().all(|e| e.pid == sinowealth::PID_WIRED);
        Self {
            info: Descriptor {
                id: SINOWEALTH_ID.into(),
                name: "ThunderRobot ML701 Pro".into(),
                kind: Kind::Mouse,
                legacy_ids: Vec::new(),
                identity: Some(DeviceIdentity {
                    model_key: Some("sinowealth:258a:002f".into()),
                    category: DeviceCategory::Mouse,
                    connection: if wired {
                        ConnectionKind::Usb
                    } else {
                        ConnectionKind::Rf24
                    },
                    battery: BatteryCapability::Present,
                    model_source: Some(ModelSource::CatalogRule),
                }),
                generic_name: None,
            },
            serial: endpoints.iter().find_map(|e| e.serial.clone()),
        }
    }

    pub fn same_endpoint(&self, prior: &Self) -> bool {
        self.info.id == prior.info.id
    }

    pub fn retain_identity(&mut self, prior: &Self) {
        if self.same_endpoint(prior) && self.info.identity.is_none() {
            self.info.identity.clone_from(&prior.info.identity);
        }
    }

    /// The physical peripheral behind the endpoint changed (samples must not carry over).
    pub fn association_changed_from(&self, prior: &Self) -> bool {
        !self.same_endpoint(prior)
    }

    pub fn open(&self) -> Result<Session, String> {
        let api = HidApi::new().map_err(|e| format!("HID init: {e}"))?;
        if sinowealth::endpoints(&api).is_empty() {
            return Err("Receiver is not connected".into());
        }
        Ok(Session { api, named: false })
    }

    /// Look the device up again after its endpoint disappeared.
    pub fn rediscover(&self) -> Result<Option<Target>, String> {
        let api = HidApi::new().map_err(|e| format!("HID init: {e}"))?;
        let found = sinowealth::endpoints(&api);
        Ok((!found.is_empty()).then(|| Target::sinowealth(&found)))
    }

    pub fn apply_identity_update(&mut self, update: IdentityUpdate) -> bool {
        let changed = self.info.identity.as_ref() != Some(&update.identity);
        self.info.identity = Some(update.identity);
        changed
    }

    /// Record a name reported by the device; returns whether the association changed.
    pub fn apply_legacy_name(&mut self, name: String) -> bool {
        if !self.info.legacy_ids.contains(&name) {
            self.info.legacy_ids.push(name);
        }
        false
    }

    pub fn serial(&self) -> Option<&str> {
        self.serial.as_deref()
    }

    /// USB VID/PID of the peripheral, so XInput discovery does not list it twice.
    pub fn usb_vid_pid(&self) -> Option<(u16, u16)> {
        Some((sinowealth::VID, sinowealth::PID_RECEIVER))
    }

    /// Protocol-imposed lower bound on the poll interval (none for Sinowealth).
    pub fn minimum_poll_interval(&self) -> Duration {
        Duration::ZERO
    }

    /// Route found by unknown-device probing; known devices never have one.
    pub fn probed_route(&self) -> Option<ProbedRoute> {
        None
    }
}

/// An open polling session.
pub struct Session {
    api: HidApi,
    named: bool,
}

impl Session {
    pub fn reset_filter(&mut self) {}

    pub fn reset_identity_query(&mut self) {}

    /// Read the battery. `_now_ms` is the caller's monotonic clock (unused here).
    pub fn read(&mut self, _now_ms: u64) -> Result<Reading, String> {
        // Endpoints come and go when the cable is plugged in; re-enumerate every poll.
        if let Err(e) = self.api.refresh_devices() {
            return Err(format!("HID refresh: {e}"));
        }
        let mut endpoints = sinowealth::endpoints(&self.api);
        if endpoints.is_empty() {
            return Err("Receiver is not connected".into());
        }
        // With the cable in, the mouse turns its radio off and the receiver reports
        // "asleep"; the wired node is then the only honest source.
        endpoints.sort_by_key(|e| e.pid != sinowealth::PID_WIRED);
        let mut last = String::new();
        for e in &endpoints {
            match sinowealth::query(&self.api, &e.path).and_then(|r| codec::sinowealth_status(&r)) {
                Ok(r) => return Ok(r),
                Err(err) => last = err,
            }
        }
        Err(last)
    }

    pub fn take_identity_update(&mut self) -> Option<IdentityUpdate> {
        None
    }

    /// A device-reported name, offered once per session.
    pub fn name_once(&mut self) -> Option<String> {
        self.named = true;
        None
    }
}

/// Scan all supported HID devices.
pub fn discover_inventory_with_diagnostics() -> Result<Inventory, String> {
    let api = HidApi::new().map_err(|e| format!("HID init: {e}"))?;
    let found = sinowealth::endpoints(&api);
    let targets = if found.is_empty() {
        Vec::new()
    } else {
        vec![Target::sinowealth(&found)]
    };
    Ok(Inventory {
        targets,
        keyboards: Vec::new(),
        unpaired: Vec::new(),
        warnings: Vec::new(),
    })
}

/// Mode-aware scan; both modes find the same devices here.
pub fn discover_inventory_with_diagnostics_in_mode(_mode: EngineMode) -> Result<Inventory, String> {
    discover_inventory_with_diagnostics()
}

/// Compatible-mode scan. No probe job is ever produced because no variant is enabled.
pub fn discover_inventory_compatible(
    _options: probe::ProbeScanOptions<'_>,
) -> Result<(Inventory, Option<probe::ProbeJob>), String> {
    discover_inventory_with_diagnostics().map(|inventory| (inventory, None))
}

/// Bluetooth devices reachable only through a vendor HID channel (none implemented).
pub fn discover_private_bluetooth() -> Result<Vec<Target>, String> {
    Ok(Vec::new())
}

pub fn discover_private_bluetooth_in_mode(_mode: EngineMode) -> Result<Vec<Target>, String> {
    discover_private_bluetooth()
}

pub fn discover_private_bluetooth_compatible(
    _options: probe::ProbeScanOptions<'_>,
) -> Result<(Vec<Target>, Option<probe::ProbeJob>), String> {
    discover_private_bluetooth().map(|targets| (targets, None))
}

/// Unknown-device probing. The upstream engine sends audited read-only commands to
/// unrecognized receivers; this crate enables no variants, so the worker stays idle.
pub mod probe {
    use super::{KeyboardPresence, Target};
    use crate::{BusScope, EngineMode, ProbeVariantId, ProbedRoute};
    use serde::{Deserialize, Serialize};
    use std::collections::HashMap;
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    /// A unit of probing work handed to the worker thread.
    pub struct ProbeJob(());

    /// Results of one probe batch, delivered back to the owning discovery thread.
    pub struct ProbeBatchResult {
        pub bus_scope: BusScope,
        pub generation: u64,
        pub targets: Vec<Target>,
        pub probed_keyboards: Vec<KeyboardPresence>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub enum ProbeDiagnosticState {
        Pending,
        Confirmed,
        Rejected,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub enum ProbeDiagnosticReason {
        ConfirmedWired,
        NoResponse,
        InvalidReply,
    }

    /// One redacted diagnostic line shown in settings. Only enums and numbers, so no
    /// path or serial number can leak into a copied report.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub struct ProbeDiagnosticEntry {
        pub bus_scope: BusScope,
        pub vid: u16,
        pub pid: u16,
        pub usage_page: u16,
        pub usage: u16,
        pub variant: ProbeVariantId,
        pub state: ProbeDiagnosticState,
        pub reason: Option<ProbeDiagnosticReason>,
    }

    impl ProbeDiagnosticEntry {
        pub fn sort_key(&self) -> (BusScope, u16, u16, u16, u16, ProbeVariantId) {
            (
                self.bus_scope,
                self.vid,
                self.pid,
                self.usage_page,
                self.usage,
                self.variant,
            )
        }
    }

    pub fn format_probe_diagnostics(entries: &[ProbeDiagnosticEntry]) -> String {
        if entries.is_empty() {
            return "No probe diagnostics.".into();
        }
        entries
            .iter()
            .map(|e| {
                let mut line = format!(
                    "[{:?}] {:04x}:{:04x} page 0x{:04x} usage 0x{:04x} {:?} {:?}",
                    e.bus_scope, e.vid, e.pid, e.usage_page, e.usage, e.variant, e.state
                );
                if let Some(reason) = e.reason {
                    line.push_str(&format!(" ({reason:?})"));
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Per-bus probe state: routes remembered for bindings and pending work.
    #[derive(Default)]
    pub struct ProbeCache {
        seeded: HashMap<String, ProbedRoute>,
    }

    impl ProbeCache {
        pub fn reset(&mut self, _scope: BusScope) {
            self.seeded.clear();
        }

        pub fn seed_bound_route(&mut self, id: String, route: ProbedRoute) {
            self.seeded.insert(id, route);
        }

        pub fn commit(&mut self, batch: &ProbeBatchResult) -> bool {
            !batch.targets.is_empty()
        }

        pub fn has_pending(&self, _scope: BusScope) -> bool {
            false
        }

        pub fn next_probe_after_in(&self, _scope: BusScope, _now: Instant) -> Option<Instant> {
            None
        }

        pub fn diagnostics(&self, _scope: BusScope) -> Vec<ProbeDiagnosticEntry> {
            Vec::new()
        }
    }

    pub struct ProbeScanOptions<'a> {
        pub mode: EngineMode,
        pub cache: &'a mut ProbeCache,
        pub generation: u64,
        pub enabled: &'static [ProbeVariantId],
    }

    #[derive(Default)]
    struct ControlState {
        stopped: bool,
        suspended: bool,
        usb: u64,
        bluetooth: u64,
    }

    /// Handle used by discovery threads to steer the worker; clones share state.
    #[derive(Clone, Default)]
    pub struct ProbeControl(Arc<Mutex<ControlState>>);

    impl ProbeControl {
        fn state(&self) -> std::sync::MutexGuard<'_, ControlState> {
            self.0.lock().unwrap_or_else(|e| e.into_inner())
        }

        pub fn set_suspended(&self, suspended: bool) {
            self.state().suspended = suspended;
        }

        /// A new scan generation makes batches of older generations stale.
        pub fn set_generation(&self, scope: BusScope, generation: u64) {
            let mut s = self.state();
            match scope {
                BusScope::Usb => s.usb = generation,
                BusScope::Bluetooth => s.bluetooth = generation,
            }
        }

        /// Whether work for `generation` must stop: stale, suspended or worker stopped.
        pub fn should_abort(&self, scope: BusScope, generation: u64) -> bool {
            let s = self.state();
            let current = match scope {
                BusScope::Usb => s.usb,
                BusScope::Bluetooth => s.bluetooth,
            };
            s.stopped || s.suspended || current != generation
        }

        /// Returns whether the job was accepted (never: no job can be built).
        pub fn submit(&self, _job: ProbeJob) -> bool {
            false
        }
    }

    /// Background prober. Holds the result sender so the forwarder exits on `stop`.
    pub struct ProbeWorker {
        control: ProbeControl,
        _results: Sender<ProbeBatchResult>,
    }

    impl ProbeWorker {
        pub fn start(results: Sender<ProbeBatchResult>) -> std::io::Result<Self> {
            Ok(Self {
                control: ProbeControl::default(),
                _results: results,
            })
        }

        pub fn control(&self) -> ProbeControl {
            self.control.clone()
        }

        pub fn stop(self) -> std::thread::Result<()> {
            self.control.state().stopped = true;
            Ok(())
        }
    }
}

/// `--diag <VID:PID>`: list matching HID interfaces. Probing and listening are not
/// implemented here; the report says so instead of sending anything to the device.
pub mod diag {
    use crate::EngineMode;
    use hidapi::HidApi;
    use std::fmt::Write;

    pub const MAX_LISTEN_MS: u64 = 5000;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct DiagOptions {
        pub vid: u16,
        pub pid: u16,
        pub probe: bool,
        pub mode: EngineMode,
        pub listen_ms: u64,
    }

    /// Parse `VVVV:PPPP` (hex, optional `0x`).
    pub fn parse_vid_pid(text: &str) -> Result<(u16, u16), String> {
        let hex = |s: &str| {
            let s = s.trim();
            let s = s
                .strip_prefix("0x")
                .or_else(|| s.strip_prefix("0X"))
                .unwrap_or(s);
            u16::from_str_radix(s, 16).ok()
        };
        text.split_once(':')
            .and_then(|(v, p)| Some((hex(v)?, hex(p)?)))
            .ok_or_else(|| format!("Invalid VID:PID '{text}', expected e.g. 0c45:fdfd"))
    }

    pub fn run(options: &DiagOptions) -> Result<String, String> {
        let api = HidApi::new().map_err(|e| format!("HID init: {e}"))?;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "Wireless Device Battery Monitor diagnostics for {:04x}:{:04x} (mode {:?})",
            options.vid, options.pid, options.mode
        );
        let mut found = 0;
        for d in api
            .device_list()
            .filter(|d| d.vendor_id() == options.vid && d.product_id() == options.pid)
        {
            found += 1;
            let _ = writeln!(
                out,
                "  interface {} usage_page 0x{:04x} usage 0x{:04x} product {:?}",
                d.interface_number(),
                d.usage_page(),
                d.usage(),
                d.product_string().unwrap_or_default()
            );
        }
        if found == 0 {
            let _ = writeln!(out, "  no matching HID interfaces");
        }
        if options.probe || options.listen_ms > 0 {
            let _ = writeln!(out, "  --probe/--listen are not supported by this build");
        }
        Ok(out)
    }
}
