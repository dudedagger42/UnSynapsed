//! Capture controls on the physical USB adapter. The Seiren middleware
//! delegates microphone volume and mute to the audio service. The other
//! models below expose microphone level in their Sound or Mic panel.
//! Core Audio can emulate both functions, so require the hardware flag for
//! each one independently. Nothing here records sound or changes routing.
use super::{Change, Control, Readings, Value};
use anyhow::{Context, Result, bail, ensure};

#[cfg(windows)]
pub(super) mod windows;

pub(super) fn known(pid: u16) -> bool {
    matches!(pid, 0x0542 | 0x0543 | 0x0f1b | 0x0529 | 0x052d | 0x058c)
}

pub(super) fn supported(pid: u16) -> bool {
    cfg!(windows) && known(pid)
}

pub(super) fn controls() -> [Control; 2] {
    [Control::MicrophoneMute, Control::MicrophoneVolume]
}

pub fn connected() -> Vec<u16> {
    #[cfg(windows)]
    {
        windows::present().unwrap_or_default()
    }
    #[cfg(not(windows))]
    Vec::new()
}

// Keep the original scalar while the user edits the rounded percentage.
// Even a change smaller than one percent invalidates the old reading.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reading {
    Mute(bool),
    Volume(f32),
}

impl Reading {
    fn value(self) -> Result<Value> {
        match self {
            Self::Mute(muted) => Ok(Value::Toggle(muted)),
            Self::Volume(level) => {
                ensure!((0.0..=1.0).contains(&level), "Invalid microphone level");
                Ok(Value::MicrophoneVolume((level * 100.).round() as u8))
            }
        }
    }
}

trait Endpoint {
    fn read(&self, control: Control) -> Result<Reading>;
    fn write(&self, setting: Reading) -> Result<()>;
}

pub(super) struct Session {
    pid: u16,
    endpoint: Box<dyn Endpoint>,
    initial: Vec<(Control, Reading)>,
}

pub(super) fn open(pid: u16) -> Result<(Session, Readings)> {
    ensure!(supported(pid), "Microphone controls unavailable");
    #[cfg(windows)]
    {
        Ok(Session::read(pid, Box::new(windows::open(pid)?)))
    }
    #[cfg(not(windows))]
    bail!("Microphone endpoint controls require Windows")
}

impl Session {
    pub(super) fn pid(&self) -> u16 {
        self.pid
    }

    #[cfg(any(windows, test))]
    fn read(pid: u16, endpoint: Box<dyn Endpoint>) -> (Self, Readings) {
        let mut initial = Vec::new();
        let readings = controls()
            .into_iter()
            .map(|control| {
                let value = endpoint.read(control).and_then(|reading| {
                    let value = reading.value()?;
                    initial.push((control, reading));
                    Ok(value)
                });
                (control, value.map_err(|e| format!("{e:#}")))
            })
            .collect();
        (
            Self {
                pid,
                endpoint,
                initial,
            },
            readings,
        )
    }

    pub(super) fn apply(self, change: Change) -> Result<()> {
        let c = change.control;
        let next = match (c, change.next) {
            (Control::MicrophoneMute, Value::Toggle(mute)) => Reading::Mute(mute),
            (Control::MicrophoneVolume, Value::MicrophoneVolume(level @ 0..=100)) => {
                Reading::Volume(f32::from(level) / 100.)
            }
            _ => bail!("Invalid microphone setting"),
        };
        let (_, initial) = self
            .initial
            .iter()
            .find(|(control, _)| *control == c)
            .context("Read the hardware microphone setting first")?;
        ensure!(
            self.pid == change.pid
                && change.previous == initial.value()?
                && change.previous != change.next
                && self.endpoint.read(c)? == *initial,
            "Microphone changed. Read again"
        );
        self.endpoint
            .write(next)
            .context("Microphone write failed. Read again")?;
        let actual = self
            .endpoint
            .read(c)
            .context("Microphone may have changed. Read again")?
            .value()?;
        ensure!(
            actual == change.next,
            "Microphone reported a different setting. Read again"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    #[derive(Default)]
    struct Sim {
        volume: Cell<f32>,
        mute: Cell<bool>,
        software: Cell<bool>,
        ignore: Cell<bool>,
        writes: Cell<usize>,
    }

    impl Endpoint for Rc<Sim> {
        fn read(&self, c: Control) -> Result<Reading> {
            match c {
                Control::MicrophoneMute => Ok(Reading::Mute(self.mute.get())),
                Control::MicrophoneVolume if !self.software.get() => {
                    Ok(Reading::Volume(self.volume.get()))
                }
                _ => bail!("No hardware support"),
            }
        }
        fn write(&self, next: Reading) -> Result<()> {
            self.writes.set(self.writes.get() + 1);
            if !self.ignore.get() {
                match next {
                    Reading::Mute(m) => self.mute.set(m),
                    Reading::Volume(v) => self.volume.set(v),
                }
            }
            Ok(())
        }
    }

    fn change() -> Change {
        Change {
            pid: 0x0542,
            control: Control::MicrophoneVolume,
            previous: Value::MicrophoneVolume(0),
            next: Value::MicrophoneVolume(85),
        }
    }

    #[test]
    fn independent_controls_can_be_reversed_and_require_readback() {
        let io = Rc::new(Sim::default());
        let read = || Session::read(0x0542, Box::new(io.clone())).0;
        read().apply(change()).unwrap();
        assert_eq!(io.volume.get(), 0.85);
        read()
            .apply(Change {
                previous: change().next,
                next: change().previous,
                ..change()
            })
            .unwrap();
        assert_eq!(io.volume.get(), 0.);
        let mute = Change {
            control: Control::MicrophoneMute,
            previous: Value::Toggle(false),
            next: Value::Toggle(true),
            ..change()
        };
        read().apply(mute).unwrap();
        assert!(io.mute.get());
        io.ignore.set(true);
        assert!(read().apply(change()).is_err());
        assert_eq!(io.writes.get(), 4);
    }

    #[test]
    fn rejects_stale_invalid_and_software_only_settings_before_writing() {
        let io = Rc::new(Sim::default());
        let read = || Session::read(0x0542, Box::new(io.clone()));
        for invalid in [
            Change {
                pid: 0x0543,
                ..change()
            },
            Change {
                previous: Value::MicrophoneVolume(1),
                ..change()
            },
            Change {
                next: Value::MicrophoneVolume(101),
                ..change()
            },
            Change {
                next: Value::Toggle(true),
                ..change()
            },
            Change {
                next: Value::MicrophoneVolume(0),
                ..change()
            },
        ] {
            assert!(read().0.apply(invalid).is_err());
        }
        let (session, _) = read();
        io.volume.set(0.001);
        assert!(session.apply(change()).is_err());
        let (session, _) = read();
        io.software.set(true);
        assert!(session.apply(change()).is_err());
        let (session, rows) = read();
        assert!(rows[0].1.is_ok() && rows[1].1.is_err());
        io.software.set(false);
        assert!(session.apply(change()).is_err());
        assert_eq!(io.writes.get(), 0);
        for v in [-0.01, 1.01, f32::NAN, f32::INFINITY] {
            assert!(Reading::Volume(v).value().is_err());
        }
    }
}
