//! Receiver polling uses the live selector on the dock. Direct connections
//! store a rate per onboard profile, even when two profiles have the same Hz.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Polling {
    route: u16,
    connection: Connection,
    selector: u8,
    pub hz: u16,
}

impl Polling {
    pub fn from_snapshot(r: Route, s: &Snapshot) -> Option<Self> {
        let selector = if r.receiver_polling() {
            0
        } else if (1..=5).contains(&s.slot) {
            s.slot
        } else {
            return None;
        };
        Some(Self {
            route: r.id,
            connection: r.connection,
            selector,
            hz: s.hz?,
        })
    }

    pub(super) fn matches_slot(self, slot: u8) -> bool {
        self.selector == 0 || self.selector == slot
    }
}

impl Link {
    pub fn polling_route(&self) -> Route {
        route(self.pid).via(self.io.paired_receiver().map(|(pid, _)| pid))
    }

    pub fn polling(&mut self) -> Result<Polling> {
        let r = self.polling_route();
        let (selector, base, divisor) = if r.receiver_polling() {
            // The V2 dock also echoes the live selector. A valid divisor
            // from a stale stored-profile reply cannot authorize an edit.
            let [0, divisor] = cmd::DOCK_POLL_RATE.read(self, 2, &[0])?[..] else {
                bail!("Unexpected live polling reply")
            };
            (0, 8000, divisor)
        } else {
            let slot = self.slot()?;
            let reply = cmd::POLL_RATE.read(self, 2, &[slot])?;
            let [echo, divisor] = reply[..] else {
                bail!("Malformed polling reply")
            };
            ensure!(
                echo == slot && self.slot()? == slot,
                "Polling profile changed"
            );
            (slot, 1000, divisor)
        };
        ensure!(divisor.is_power_of_two(), "Invalid polling code");
        let hz = base / u16::from(divisor);
        ensure!(r.rates.contains(&hz), "Unexpected rate {hz}");
        Ok(Polling {
            route: self.pid,
            connection: r.connection,
            selector,
            hz,
        })
    }

    pub fn set_rate(&mut self, before: Polling, hz: u16) -> Result<Polling> {
        let r = self.polling_route();
        ensure!(
            self.pid == before.route && r.connection == before.connection,
            "Device connection changed"
        );
        ensure!(r.rates.contains(&hz), "Rate unsupported on this receiver");
        self.verify()?;
        ensure!(
            self.polling()? == before,
            "Polling rate or onboard profile changed. Refresh the mouse"
        );
        if before.hz == hz {
            return Ok(before);
        }
        // Do not select a new write destination if the user cycles profiles.
        let ack = if before.selector == 0 {
            self.check_polling_link(hz)?;
            cmd::DOCK_POLL_RATE.write(self, 2, &[0, (8000 / hz) as u8])
        } else {
            cmd::POLL_RATE.write(self, 2, &[before.selector, (1000 / hz) as u8])
        };
        if let Err(error) = ack {
            // A timeout can follow an applied change. Report only a
            // reading from this route and slot, never repeat the SET.
            let status = if let Ok(rate) = self.polling()
                && rate.selector == before.selector
                && rate.connection == before.connection
                && rate.route == before.route
            {
                format!(
                    "Polling change unconfirmed. The rate now reads {} Hz",
                    rate.hz
                )
            } else {
                "Polling change unconfirmed. Could not verify the original connection and profile"
                    .into()
            };
            return Err(error.context(status));
        }
        let expected = Polling { hz, ..before };
        self.confirm(|l| Ok(l.polling()? == expected), "polling rate")?;
        Ok(expected)
    }
}
