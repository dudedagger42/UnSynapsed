//! Base Station V3 exposes a pair of sensor events on the private key
//! array. It has no keyboard to map. Only the two stand codes are useful.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StandEvent {
    Lift,
    Return,
}
impl StandEvent {
    pub fn index(self) -> usize {
        match self {
            Self::Lift => 0,
            Self::Return => 1,
        }
    }
}

pub struct StandInput {
    input: Device,
    held: Option<StandEvent>,
}
impl StandInput {
    pub const PID: u16 = 0xf6a;
    pub fn open() -> Result<Self> {
        let accepts = |desc: &[u8]| {
            if reports::accepts_descriptor(desc) {
                SPECIAL
            } else {
                0
            }
        };
        #[cfg(target_os = "macos")]
        let mut devices = Device::open(Self::PID, accepts)?;
        #[cfg(not(target_os = "macos"))]
        let mut devices = open(Self::PID, accepts)?;
        ensure!(
            devices.len() <= 1,
            "Connect a single headset stand to enable actions."
        );
        let input = devices
            .pop()
            .context("Stand sensor unavailable. Check the USB connection and HID permissions.")?
            .0;
        let mut dev = Self { input, held: None };
        // Do not trigger anything from a snapshot queued before consent.
        dev.poll()?;
        Ok(dev)
    }
    pub fn poll(&mut self) -> Result<Option<StandEvent>> {
        let mut buf = [0; 256];
        let mut latest = None;
        for _ in 0..32 {
            #[cfg(target_os = "macos")]
            let n = self.input.read(&mut buf)?;
            #[cfg(not(target_os = "macos"))]
            let n = self.input.read_timeout(&mut buf, 0)?;
            if n == 0 {
                break;
            }
            if let Some(action) = edge(&mut self.held, &buf[..n]) {
                latest = Some(action);
            }
        }
        Ok(latest)
    }
}
fn edge(held: &mut Option<StandEvent>, report: &[u8]) -> Option<StandEvent> {
    let keys = reports::decode(report)?;
    let mut events = keys.iter().copied().filter(|&v| v != 0);
    let next = match (events.next(), events.next()) {
        (Some(94), None) => Some(StandEvent::Lift),
        (Some(93), None) => Some(StandEvent::Return),
        (None, None) => None,
        _ => return None,
    };
    let old = std::mem::replace(held, next);
    next.filter(|_| next != old)
}
#[cfg(test)]
#[test]
fn only_stand_edges_on_private_key_arrays_are_actionable() {
    let mut held = None;
    for n in [16, 22, 48] {
        let mut report = vec![0; n];
        report[0] = 4;
        report[n - 1] = 94;
        assert_eq!(edge(&mut held, &report), Some(StandEvent::Lift));
        assert_eq!(edge(&mut held, &report), None);
        report[0] = 5;
        report[n - 1] = 93;
        assert_eq!(edge(&mut held, &report), None);
        report[0] = 4;
        report[1] = 94;
        assert_eq!(edge(&mut held, &report), None);
        report[1] = 0;
        assert_eq!(edge(&mut held, &report), Some(StandEvent::Return));
        report[n - 1] = 0;
        assert_eq!(edge(&mut held, &report), None);
        assert_eq!(held, None);
    }
    assert_eq!(edge(&mut held, &[4, 94]), None);
}
