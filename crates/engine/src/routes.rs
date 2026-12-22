//! Routes are logical editor endpoints. Only the physical PID goes to HID.
//! A shared receiver additionally requires an exact, awake slot match.
use crate::model::{Model, Route, naga_v3_pro};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    Cable,
    Receiver,
    HyperPolling { receiver: u16 },
    Dock { mouse: u16 },
}

pub static ROUTES: &[Route] = &[
    naga_v3_pro::DOCK_ROUTE,
    naga_v3_pro::CABLE_ROUTE,
    naga_v3_pro::RADIO_ROUTE,
];

/// The default library stays stable if contributors reorder/add probe routes.
pub fn default_route() -> &'static Route {
    route(naga_v3_pro::DOCK_ROUTE.id)
}

pub fn route(id: u16) -> &'static Route {
    ROUTES
        .iter()
        .find(|r| r.id == id)
        .expect("registered route")
}

pub fn paired_route(receiver: u16, mouse: u16) -> Option<&'static Route> {
    ROUTES
        .iter()
        .find(|r| r.pid == receiver && r.paired() == Some(mouse))
}

impl Model {
    pub fn cable(&self) -> Option<&'static Route> {
        ROUTES
            .iter()
            .find(|r| r.model.key == self.key && r.connection == Connection::Cable)
    }
    pub fn direct_connection(&self, usb: &[u16]) -> bool {
        ROUTES
            .iter()
            .any(|r| r.model.key == self.key && r.paired().is_none() && usb.contains(&r.pid))
    }
}

impl Route {
    /// The 231 middleware selects USB high-speed polling only on a
    /// HyperPolling master (UMA, ZIA or ZIA Refresh). The original dock
    /// and UMA expose the mouse as a radio child. They don't own V2 LEDs.
    pub fn via(mut self, receiver: Option<u16>) -> Self {
        use crate::pairing::{DOCK_PRO, HYPERPOLLING};
        if self.id == naga_v3_pro::DONGLE
            && let Some(receiver @ (DOCK_PRO | HYPERPOLLING)) = receiver
        {
            self.connection = Connection::HyperPolling { receiver };
            self.rates = &[125, 500, 1000, 2000, 4000, 8000];
        }
        self
    }

    pub(crate) fn receiver_polling(&self) -> bool {
        matches!(
            self.connection,
            Connection::Dock { .. } | Connection::HyperPolling { .. }
        )
    }

    pub fn paired(&self) -> Option<u16> {
        match self.connection {
            Connection::Dock { mouse } => Some(mouse),
            _ => None,
        }
    }
    pub fn fallback_rate(&self) -> u16 {
        if self.rates.contains(&1000) {
            1000
        } else {
            self.rates[0]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v3_feature_reports_use_the_control_collection() {
        let rules = include_str!("../../../devices/70-unsynapsed-local.rules");
        for (pid, usage) in [
            (naga_v3_pro::WIRED, (1, 3)),
            (naga_v3_pro::DONGLE, (1, 3)),
            (naga_v3_pro::DOCK, (12, 1)),
        ] {
            let r = route(pid);
            assert_eq!((r.interface, r.usage), (3, usage));
            let rule = format!(
                "ATTRS{{idVendor}}==\"1532\", ATTRS{{idProduct}}==\"{pid:04x}\", ENV{{.UNSYNAPSED_IFACE}}==\"{:02x}\", TAG+=\"uaccess\"",
                r.interface
            );
            assert!(rules.lines().any(|line| line == rule), "{rule}");
        }
    }
    #[test]
    fn shared_hardware_is_not_evidence_of_the_paired_mouse() {
        let dock = default_route();
        let usb = [dock.pid];
        assert!(!dock.model.direct_connection(&usb));
        assert!(paired_route(dock.pid, 0).is_none());
        let radio = dock.paired().unwrap();
        assert_eq!(paired_route(dock.pid, radio).unwrap().id, dock.id);
        assert!(dock.model.direct_connection(&[radio]));
        assert!(
            dock.model
                .direct_connection(&[dock.model.cable().unwrap().pid])
        );
    }
}
