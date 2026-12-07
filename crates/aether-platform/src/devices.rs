//! Phones and other devices. A device exists in the registry the moment it is detected, but
//! stays invisible to the UI until the user approves it on the device itself.

use std::collections::BTreeMap;

use aether_core::device::{DeviceMount, PermissionState, Transport};

use crate::error::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedDevice {
    pub id: String,
    pub name: String,
    pub transport: Transport,
}

/// Platform backends (udev/MTP on Linux, WPD on Windows, ...) implement this.
pub trait DeviceProvider: Send + Sync {
    fn detect(&self) -> Result<Vec<DetectedDevice>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceEvent {
    /// Detected, waiting for approval on the device.
    Appeared(String),
    /// Unplugged or out of range. Forgotten entirely, so it must be approved again.
    Disappeared(String),
}

#[derive(Debug)]
pub struct DeviceRegistry {
    enabled: bool,
    devices: BTreeMap<String, DeviceMount>,
}

impl DeviceRegistry {
    /// `enabled` mirrors the `devices.enabled` setting.
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            devices: BTreeMap::new(),
        }
    }

    /// Reconcile the registry with what is currently connected.
    pub fn observe(&mut self, detected: &[DetectedDevice]) -> Vec<DeviceEvent> {
        let mut events = Vec::new();
        if !self.enabled {
            events.extend(self.devices.keys().cloned().map(DeviceEvent::Disappeared));
            self.devices.clear();
            return events;
        }
        let gone: Vec<String> = self
            .devices
            .keys()
            .filter(|id| !detected.iter().any(|d| &d.id == *id))
            .cloned()
            .collect();
        for id in gone {
            self.devices.remove(&id);
            events.push(DeviceEvent::Disappeared(id));
        }
        for d in detected {
            if !self.devices.contains_key(&d.id) {
                self.devices
                    .insert(d.id.clone(), DeviceMount::detected(&d.id, &d.name, d.transport));
                events.push(DeviceEvent::Appeared(d.id.clone()));
            }
        }
        events
    }

    /// Record the user's answer from the device. `false` if unknown or already answered.
    pub fn resolve(&mut self, id: &str, granted: bool) -> bool {
        self.devices.get_mut(id).is_some_and(|d| d.resolve(granted))
    }

    /// Only approved devices. This is what the UI lists.
    pub fn visible(&self) -> Vec<&DeviceMount> {
        self.devices.values().filter(|d| d.is_visible()).collect()
    }

    pub fn awaiting(&self) -> Vec<&DeviceMount> {
        self.devices
            .values()
            .filter(|d| d.state == PermissionState::AwaitingDeviceApproval)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str) -> DetectedDevice {
        DetectedDevice {
            id: id.into(),
            name: format!("Phone {id}"),
            transport: Transport::Usb,
        }
    }

    #[test]
    fn hidden_until_approved_then_forgotten_on_unplug() {
        let mut r = DeviceRegistry::new(true);
        assert_eq!(r.observe(&[dev("a")]), [DeviceEvent::Appeared("a".into())]);
        assert!(r.visible().is_empty());
        assert_eq!(r.awaiting().len(), 1);

        assert!(r.resolve("a", true));
        assert_eq!(r.visible().len(), 1);
        assert!(r.observe(&[dev("a")]).is_empty(), "steady state emits nothing");
        assert_eq!(r.visible().len(), 1, "approval survives re-detection");

        assert_eq!(r.observe(&[]), [DeviceEvent::Disappeared("a".into())]);
        r.observe(&[dev("a")]);
        assert!(r.visible().is_empty(), "replugging requires approval again");
    }

    #[test]
    fn denied_stays_hidden_and_cannot_be_flipped() {
        let mut r = DeviceRegistry::new(true);
        r.observe(&[dev("a")]);
        assert!(r.resolve("a", false));
        assert!(!r.resolve("a", true));
        assert!(r.visible().is_empty());
        assert!(!r.resolve("unknown", true));
    }

    #[test]
    fn disabled_registry_shows_nothing_and_clears() {
        let mut on = DeviceRegistry::new(true);
        on.observe(&[dev("a")]);
        on.enabled = false;
        assert_eq!(on.observe(&[dev("a")]), [DeviceEvent::Disappeared("a".into())]);
        assert!(on.awaiting().is_empty());
    }
}
