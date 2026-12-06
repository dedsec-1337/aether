use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Usb,
    LocalMesh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionState {
    /// Detected, waiting for the user to approve on the device itself.
    AwaitingDeviceApproval,
    Granted,
    Denied,
    Disconnected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceMount {
    pub id: String,
    pub name: String,
    pub transport: Transport,
    pub state: PermissionState,
}

impl DeviceMount {
    pub fn detected(id: impl Into<String>, name: impl Into<String>, transport: Transport) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            transport,
            state: PermissionState::AwaitingDeviceApproval,
        }
    }

    /// Devices appear in the UI only after on-device approval.
    pub fn is_visible(&self) -> bool {
        self.state == PermissionState::Granted
    }

    /// Only an awaiting device can be granted or denied; other states are terminal until re-detect.
    pub fn resolve(&mut self, granted: bool) -> bool {
        if self.state != PermissionState::AwaitingDeviceApproval {
            return false;
        }
        self.state = if granted {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        };
        true
    }

    pub fn disconnect(&mut self) {
        self.state = PermissionState::Disconnected;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_until_granted() {
        let mut d = DeviceMount::detected("p1", "Pixel", Transport::Usb);
        assert!(!d.is_visible());
        assert!(d.resolve(true));
        assert!(d.is_visible());
        assert!(!d.resolve(false), "already resolved");
        d.disconnect();
        assert!(!d.is_visible());
    }

    #[test]
    fn denied_stays_hidden() {
        let mut d = DeviceMount::detected("p1", "Pixel", Transport::LocalMesh);
        d.resolve(false);
        assert!(!d.is_visible());
    }
}
