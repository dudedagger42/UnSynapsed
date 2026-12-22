//! HCI event framing. The serial API returns arbitrary chunks, including
//! battery and wheel notifications that may precede the expected reply.
use super::{Read, Result, State, Write, bail, ensure};
use std::{
    io, thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Query {
    Serial,
    Battery,
    Monitor,
    Idle,
    Intensity,
    Color,
    Level,
}
impl Query {
    fn code(self, set: bool) -> Result<(u8, Option<u8>, usize)> {
        Ok(match self {
            Self::Serial if !set => (33, None, 10),
            Self::Battery if !set => (36, None, 10),
            Self::Serial | Self::Battery => bail!("Read-only request"),
            Self::Monitor => (37, None, 10),
            Self::Idle => (38, None, 10),
            Self::Intensity => (64, Some(if set { 138 } else { 139 }), 13),
            Self::Color => (64, Some(if set { 140 } else { 141 }), 14),
            Self::Level => (64, Some(if set { 142 } else { 143 }), 14),
        })
    }
    fn frame(self, edit: Option<State>) -> Result<[u8; 28]> {
        let (op, extension, offset) = self.code(edit.is_some())?;
        let mut out = [0; 28];
        out[..7].copy_from_slice(&[1, 243, 255, 24, 2, if edit.is_some() { 33 } else { 32 }, op]);
        if let Some(id) = extension {
            out[7] = id;
        }
        if let Some(s) = edit {
            let data = s.payload()?;
            ensure!(State::decode(self, &data)? == s, "Invalid command payload");
            // The controller inserts an extra status byte for MCU replies.
            let start = offset - if extension.is_some() { 4 } else { 3 };
            out[start..start + data.len()].copy_from_slice(&data);
        }
        out[27] = out[7..27].iter().fold(0u8, |a, v| a.wrapping_sub(*v));
        Ok(out)
    }
}

pub(super) struct Board<'a, T>(pub(super) &'a mut T);
impl<T: Read + Write> Board<'_, T> {
    fn event(&mut self, until: Instant) -> Result<Vec<u8>> {
        let mut buffer = [0; 258];
        let mut n = 0;
        let mut want = 3;
        loop {
            ensure!(Instant::now() < until, "Headset did not reply");
            match self.0.read(&mut buffer[n..want]) {
                Ok(0) => thread::sleep(Duration::from_millis(3)),
                Ok(len) => n += len,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(3))
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
            if n >= 3 {
                ensure!(buffer[0] == 4 && buffer[2] >= 1, "Invalid headset event");
                want = 3 + usize::from(buffer[2]);
                if n == want {
                    return Ok(buffer[..n].to_vec());
                }
            }
        }
    }
    pub(super) fn connected(&mut self) -> Result<()> {
        ensure!(self.online()?, "Headset is disconnected or asleep");
        Ok(())
    }
    pub(super) fn online(&mut self) -> Result<bool> {
        self.0.write_all(&[1, 154, 252, 0])?;
        let until = Instant::now() + Duration::from_secs(2);
        for _ in 0..16 {
            let b = self.event(until)?;
            if b.get(4..6) == Some(&[154, 252]) {
                // AudioNXPDevice.getLinkStatus distinguishes disconnected (0),
                // connected (1) and streaming (2) on the same serial port.
                return match b.as_slice() {
                    [4, 14, _, _, 154, 252, 0, state @ 0..=2, ..] => Ok(*state != 0),
                    _ => bail!("Invalid headset link status"),
                };
            }
        }
        bail!("No headset link status")
    }
    fn exchange(&mut self, q: Query, edit: Option<State>) -> Result<Vec<u8>> {
        let frame = q.frame(edit)?;
        let (op, extension, offset) = q.code(edit.is_some())?;
        self.0.write_all(&frame)?;
        let until = Instant::now() + Duration::from_secs(2);
        for _ in 0..16 {
            let b = self.event(until)?;
            if b.get(4..6) == Some(&[154, 252]) && !matches!(b.get(7), Some(1 | 2)) {
                bail!("Headset disconnected")
            }
            if b.get(4..6) != Some(&[243, 255]) || b.get(7..10) != Some(&[2, frame[5], op]) {
                continue;
            }
            ensure!(b[6] == 0, "Headset rejected the command");
            if let Some(id) = extension {
                if b.get(10) != Some(&id) {
                    continue;
                }
                ensure!(
                    b.get(11).is_some_and(|&s| s != 0),
                    "Headset controller rejected the command"
                );
            }
            if edit.is_some() {
                return Ok(vec![]);
            }
            ensure!(b.len() > offset, "Incomplete headset value");
            return Ok(b[offset..].to_vec());
        }
        bail!("No matching response from headset")
    }
    pub(super) fn identify(&mut self) -> Result<Vec<u8>> {
        self.connected()?;
        let mut serial = self.exchange(Query::Serial, None)?;
        if let Some(i) = serial.iter().position(|&n| n == 0) {
            serial.truncate(i);
        }
        ensure!(
            (4..=20).contains(&serial.len())
                && serial.iter().all(u8::is_ascii_graphic)
                && serial.iter().any(|&x| x != b'0'),
            "Headset did not return a valid serial"
        );
        Ok(serial)
    }
    pub(super) fn read(&mut self, q: Query) -> Result<State> {
        State::decode(q, &self.exchange(q, None)?)
    }
    /// Ordinary editing can display a normalized effect. A temporary
    /// game frame needs a losslessly restorable original, including the
    /// palette count, unused RGB channels and meter interval.
    pub(super) fn lighting(&mut self) -> Result<super::Effect> {
        let data = self.exchange(Query::Color, None)?;
        let fx = super::Effect::decode(&data)?;
        ensure!(
            data.starts_with(&fx.payload()),
            "The headset lighting cannot be restored exactly"
        );
        Ok(fx)
    }
    pub(super) fn write(&mut self, q: Query, after: State) -> Result<()> {
        self.exchange(q, Some(after)).map(|_| ())
    }
}
