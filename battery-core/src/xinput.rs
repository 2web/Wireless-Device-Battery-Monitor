//! XInput gamepads. Not implemented in this fork: discovery returns no controllers.
use crate::{Descriptor, Reading};
use std::collections::HashSet;

/// USB VID/PID of the GameSir Cyclone Pro, which also appears over Bluetooth.
pub const GAMESIR_CYCLONE_PRO_VID_PID: (u16, u16) = (0x3537, 0x1053);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XInputTarget {
    pub info: Descriptor,
}

impl XInputTarget {
    pub fn same_endpoint(&self, prior: &Self) -> bool {
        self.info.id == prior.info.id
    }

    pub fn read(&mut self) -> Result<Reading, String> {
        Err("XInput battery reading is not implemented".into())
    }
}

/// Controllers not already claimed by a HID target (`claimed`) or by Bluetooth Xbox.
pub fn discover(_claimed: &HashSet<(u16, u16)>, _skip_xbox: bool) -> Vec<XInputTarget> {
    Vec::new()
}
