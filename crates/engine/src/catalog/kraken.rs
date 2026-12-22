//! USB Kraken lighting uses output/input reports, not the 90-byte feature
//! report protocol. Wire formats and supported PIDs are documented here:
//! https://github.com/openrazer/openrazer/blob/master/driver/razerkraken_driver.h
//! https://github.com/openrazer/openrazer/blob/master/driver/razerkraken_driver.c
//! Edits only touch RAM. The TE USB controller has a separate monitor level.
use super::{Change, Control, Value};
use anyhow::{Context, Result, bail, ensure};

#[derive(Clone, Copy)]
pub(super) struct Layout {
    mode: u16,
    pub(super) rgb: Option<u16>,
}

pub(super) fn layout(pid: u16) -> Result<Layout> {
    let (mode, rgb) = match pid {
        0x0501 | 0x0506 => (0x1008, None),
        0x0504 => (0x1008, Some(0x15de)),
        0x0510 | 0x0520 | 0x0527 | 0x0560 => (0x172d, Some(0x1741)),
        _ => bail!("No headset lighting protocol for {pid:04X}"),
    };
    Ok(Layout { mode, rgb })
}

trait Reports {
    fn output(&mut self, data: &[u8; 37]) -> Result<()>;
    fn input(&mut self, data: &mut [u8; 34], timeout: i32) -> Result<usize>;
}

fn settle(data: &[u8; 37]) {
    // The device needs 15 ms per written byte. Give a GET 25 ms
    // before taking its asynchronous response from the input queue.
    let delay = if data[1] == 0 {
        25
    } else {
        15 * u64::from(data[2])
    };
    std::thread::sleep(std::time::Duration::from_millis(delay));
}

#[cfg(not(target_os = "macos"))]
impl Reports for hidapi::HidDevice {
    fn output(&mut self, data: &[u8; 37]) -> Result<()> {
        self.send_output_report(data)?;
        settle(data);
        Ok(())
    }
    fn input(&mut self, data: &mut [u8; 34], timeout: i32) -> Result<usize> {
        Ok(self.read_timeout(data, timeout)?)
    }
}

#[cfg(target_os = "macos")]
impl Reports for crate::mac::Headset {
    fn output(&mut self, data: &[u8; 37]) -> Result<()> {
        self.send(data)?;
        settle(data);
        Ok(())
    }
    fn input(&mut self, data: &mut [u8; 34], timeout: i32) -> Result<usize> {
        self.receive(data, timeout)
    }
}

// IOHID input reports are asynchronous. Keep exactly one pending reply:
// extra reports cannot be associated with a request and invalidate the session.
#[cfg(any(target_os = "macos", test))]
pub mod mailbox {
    use anyhow::{Result, bail};
    use std::{
        cell::Cell,
        time::{Duration, Instant},
    };

    #[derive(Clone, Copy)]
    enum State {
        Empty,
        Reply([u8; 65], usize),
        Invalid,
        Closed,
    }
    #[derive(Clone, Copy)]
    pub enum Framing {
        Legacy,
        Numbered,
        Oled,
    }
    pub struct Inbox {
        sender: usize,
        framing: Framing,
        state: Cell<State>,
    }
    impl Inbox {
        pub fn new(sender: usize, framing: Framing) -> Self {
            Self {
                sender,
                framing,
                state: Cell::new(State::Empty),
            }
        }
        pub fn close(&self) {
            self.state.set(State::Closed);
        }
        pub fn accept(&self, sender: usize, result: i32, kind: u32, id: u32, bytes: &[u8]) {
            if matches!(self.state.get(), State::Closed) {
                return;
            }
            let next = if matches!(self.state.get(), State::Empty)
                && sender == self.sender
                && result == 0
                && kind == 0
                && (1..=65).contains(&bytes.len())
                && match self.framing {
                    Framing::Legacy => id == 5 && bytes.len() == 33 && bytes[0] == 5,
                    Framing::Numbered => id == u32::from(bytes[0]),
                    Framing::Oled => id == 0 && bytes.len() == 64,
                } {
                let mut data = [0; 65];
                data[..bytes.len()].copy_from_slice(bytes);
                State::Reply(data, bytes.len())
            } else {
                State::Invalid
            };
            self.state.set(next);
        }

        pub fn receive(
            &self,
            data: &mut [u8],
            timeout: i32,
            mut pump: impl FnMut(f64) -> i32,
        ) -> Result<usize> {
            let budget = Duration::from_millis(timeout.clamp(0, 150) as u64);
            let start = Instant::now();
            let mut pumped = false;
            loop {
                match self.state.get() {
                    State::Invalid => bail!("Unexpected or duplicate headset input"),
                    State::Closed => bail!("Headset disconnected"),
                    State::Reply(reply, n) => {
                        if n > data.len() {
                            self.state.set(State::Invalid);
                            bail!("Oversized input report");
                        }
                        self.state.set(State::Empty);
                        data[..n].copy_from_slice(&reply[..n]);
                        return Ok(n);
                    }
                    State::Empty => (),
                }
                let remaining = budget.saturating_sub(start.elapsed());
                if pumped && remaining.is_zero() {
                    return Ok(0);
                }
                // Pump once even for a zero timeout to detect stale input.
                // The private run-loop mode has exactly one HID device.
                match pump(remaining.as_secs_f64()) {
                    3 => {
                        // kCFRunLoopRunTimedOut
                        if matches!(self.state.get(), State::Empty) {
                            return Ok(0);
                        }
                    }
                    4 => (), // kCFRunLoopRunHandledSource
                    _ => {
                        self.close();
                        bail!("Headset input source stopped");
                    }
                }
                pumped = true;
            }
        }
    }
}

fn request(address: u16, length: u8) -> [u8; 37] {
    let mut report = [0; 37];
    let [hi, lo] = address.to_be_bytes();
    report[..5].copy_from_slice(&[4, 0, length, hi, lo]);
    report
}

fn idle(io: &mut dyn Reports) -> Result<()> {
    ensure!(
        io.input(&mut [0; 34], 0)? == 0,
        "Unexpected headset input. Close other controllers and read again"
    );
    Ok(())
}

fn read<const N: usize>(io: &mut dyn Reports, address: u16) -> Result<[u8; N]> {
    idle(io)?;
    io.output(&request(address, N as u8))?;
    // One extra byte lets us distinguish a truncated oversized packet.
    let mut data = [0; 34];
    ensure!(
        io.input(&mut data, 150)? == 33 && data[0] == 5,
        "Missing or malformed headset reply"
    );
    Ok(data[1..=N].try_into()?)
}

fn write(io: &mut dyn Reports, address: u16, bytes: &[u8]) -> Result<()> {
    idle(io)?;
    let mut report = request(address, bytes.len() as u8);
    report[1] = 0x40;
    report[5..5 + bytes.len()].copy_from_slice(bytes);
    io.output(&report)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct State {
    mode: u8,
    colour: [u8; 4],
}

impl Layout {
    fn snapshot(self, io: &mut dyn Reports) -> Result<State> {
        // Replies have no selector or transaction ID. Require two complete,
        // identical snapshots including the hidden colour and intensity.
        let mut sample = || -> Result<State> {
            let [mode] = read(io, self.mode)?;
            let colour = match self.rgb {
                Some(address) => read(io, address)?,
                None => [0; 4],
            };
            Ok(State { mode, colour })
        };
        let state = sample()?;
        ensure!(
            state == sample()?,
            "Headset lighting is changing. Read again"
        );
        Ok(state)
    }
    fn value(self, state: State) -> Result<Value> {
        if self.rgb.is_none() {
            ensure!(state.mode <= 1, "Unknown logo mode");
            return Ok(Value::Toggle(state.mode == 1));
        }
        let [r, g, b, _] = state.colour;
        Ok(match state.mode {
            0 => Value::Effect(0, [0; 3]),
            1 => Value::Effect(1, [r, g, b]),
            0x0b => Value::Effect(2, [r, g, b]),
            5 => Value::Effect(3, [0; 3]),
            _ => bail!("Current headset effect cannot be edited safely"),
        })
    }
}

pub(super) struct Session {
    pub(super) pid: u16,
    io: Box<dyn Reports>,
    initial: Option<State>,
    monitor: Option<u8>,
}

#[cfg(not(target_os = "macos"))]
fn open_reports(pid: u16) -> Result<Box<dyn Reports>> {
    let api = hidapi::HidApi::new()?;
    let mut devices = api
        .device_list()
        .filter(|d| crate::catalog::units::hid(d))
        .filter(|d| d.vendor_id() == 0x1532 && d.product_id() == pid && d.interface_number() == 3);
    let d = devices
        .next()
        .context("No matching USB headset interface")?;
    ensure!(
        devices.all(|other| cfg!(target_os = "linux") && d.path() == other.path()),
        "Multiple matching headset interfaces. Connect only one device of this type"
    );
    Ok(Box::new(crate::catalog::units::open_hid(d, &api)?))
}

pub const INLINE: u16 = 0x520;
pub const MONITOR: Control = Control::Sidetone(super::sidetone::Field::Inline);
const MIC_LEVEL: u16 = 0x1277;

// The inline controller has one 0..=16 RAM register. Muting it and
// restoring the previous level is one operation, never a system mute.
fn sidetone(io: &mut dyn Reports) -> Result<u8> {
    let [level] = read(io, MIC_LEVEL)?;
    ensure!(
        level <= 16 && read::<1>(io, MIC_LEVEL)? == [level],
        "Unexpected or changing microphone monitor level"
    );
    Ok(level)
}
pub(super) fn open(pid: u16) -> Result<(Session, super::Readings)> {
    let layout = layout(pid)?;
    #[cfg(not(target_os = "macos"))]
    let io = open_reports(pid)?;
    #[cfg(target_os = "macos")]
    let io = Box::new(crate::mac::Headset::open(pid)?);
    snapshot(pid, layout, io)
}
fn snapshot(
    pid: u16,
    layout: Layout,
    mut io: Box<dyn Reports>,
) -> Result<(Session, super::Readings)> {
    let mut rows = vec![];
    let monitor = if pid == INLINE {
        let level = sidetone(&mut *io).context("Read the USB audio controller's sidetone")?;
        rows.push((MONITOR, Ok(Value::MonitorLevel(level))));
        Some(level)
    } else {
        None
    };
    let light = layout.snapshot(&mut *io);
    let initial = light.as_ref().ok().copied();
    rows.insert(
        0,
        (
            Control::Kraken {
                rgb: layout.rgb.is_some(),
            },
            light
                .and_then(|v| layout.value(v))
                .map_err(|e| format!("{e:#}")),
        ),
    );
    Ok((
        Session {
            pid,
            io,
            initial,
            monitor,
        },
        rows,
    ))
}

impl Session {
    fn change_monitor(mut self, change: Change) -> Result<()> {
        let Some(start) = self.monitor else {
            bail!("Read microphone monitoring first")
        };
        let Value::MonitorLevel(next @ 0..=16) = change.next else {
            bail!("Unsupported sidetone level")
        };
        ensure!(
            self.pid == INLINE
                && change.pid == self.pid
                && change.previous == Value::MonitorLevel(start)
                && start != next
                && sidetone(&mut *self.io)? == start,
            "Microphone monitoring changed. Refresh the device."
        );
        write(&mut *self.io, MIC_LEVEL, &[next])
            .context("Sidetone may have changed. Refresh the audio controller.")?;
        ensure!(
            sidetone(&mut *self.io)? == next,
            "The controller did not confirm the requested sidetone."
        );
        Ok(())
    }
    pub(super) fn apply(mut self, change: Change) -> Result<()> {
        if change.control == MONITOR {
            return self.change_monitor(change);
        }
        let initial = self.initial.context("Read headset lighting again")?;
        let layout = layout(self.pid)?;
        let control = Control::Kraken {
            rgb: layout.rgb.is_some(),
        };
        ensure!(
            self.pid == change.pid
                && change.control == control
                && change.previous == layout.value(initial)?
                && change.previous != change.next,
            "Read headset lighting again"
        );
        let mut expected = initial;
        expected.mode = match (layout.rgb, change.next) {
            (None, Value::Toggle(on)) => u8::from(on),
            (Some(_), Value::Effect(0, [0, 0, 0])) => 0,
            (Some(_), Value::Effect(3, [0, 0, 0])) => 5,
            (Some(_), Value::Effect(id @ (1 | 2), rgb)) => {
                expected.colour[..3].copy_from_slice(&rgb);
                if id == 1 { 1 } else { 0x0b }
            }
            _ => bail!("Unsupported headset effect"),
        };
        let io = &mut *self.io;
        ensure!(
            layout.snapshot(io)? == initial,
            "Headset lighting changed. Read again"
        );
        if let Some(address) = layout.rgb
            && expected.colour != initial.colour
        {
            // Only RGB is written. The fourth byte belongs to the firmware.
            write(io, address, &expected.colour[..3])?;
            let after = layout
                .snapshot(io)
                .context("Colour may have changed. Read again")?;
            ensure!(
                after.colour == expected.colour && after.mode == initial.mode,
                "Colour verification failed. Stopped before changing mode"
            );
        }
        // The device applies the selected effect after the RGB transfer,
        // including when only the colour of the current effect changed.
        write(io, layout.mode, &[expected.mode])
            .context("Lighting may have changed. Read again")?;
        ensure!(
            layout.snapshot(io)? == expected,
            "Headset lighting verification failed"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::mailbox::{Framing, Inbox};
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    #[test]
    fn unnumbered_oled_input_does_not_relax_the_numbered_report_checks() {
        for (mode, id, ok) in [
            (Framing::Oled, 0, true),
            (Framing::Oled, 4, false),
            (Framing::Numbered, 0, false),
            (Framing::Numbered, 4, true),
        ] {
            let inbox = Inbox::new(12, mode);
            let mut data = [0; 64];
            let mut packet = [0; 64];
            packet[0] = 4;
            inbox.accept(12, 0, 0, id, &packet);
            let received = inbox.receive(&mut data, 0, |_| 3);
            assert_eq!(received.is_ok(), ok);
            if ok {
                assert_eq!(data, packet);
            }
        }
    }

    #[test]
    fn input_mailbox_pumps_even_when_checking_for_stale_replies() {
        let inbox = Inbox::new(123, Framing::Legacy);
        let mut data = [0; 34];
        let mut packet = [5; 33];
        packet[1] = 0x0b;
        let n = inbox
            .receive(&mut data, 0, |seconds| {
                assert_eq!(seconds, 0.);
                inbox.accept(123, 0, 0, 5, &packet);
                4
            })
            .unwrap();
        assert_eq!(n, 33);
        assert_eq!(&data[..n], &packet);
        assert_eq!(inbox.receive(&mut data, 0, |_| 4).unwrap(), 0);
        assert_eq!(
            inbox
                .receive(&mut data, 900, |seconds| {
                    assert!((0.0..=0.150).contains(&seconds));
                    3
                })
                .unwrap(),
            0
        );
        let n = inbox
            .receive(&mut data, 150, |_| {
                inbox.accept(123, 0, 0, 5, &packet);
                3
            })
            .unwrap();
        assert_eq!(n, 33);
    }

    #[test]
    fn input_mailbox_rejects_foreign_malformed_or_duplicate_replies() {
        for i in 0..8 {
            let inbox = Inbox::new(123, Framing::Legacy);
            match i {
                0 => inbox.accept(999, 0, 0, 5, &[5; 33]),
                1 => inbox.accept(123, -1, 0, 5, &[5; 33]),
                2 => inbox.accept(123, 0, 1, 5, &[5; 33]),
                3 => inbox.accept(123, 0, 0, 4, &[5; 33]),
                4 => inbox.accept(123, 0, 0, 5, &[4; 33]),
                5 => inbox.accept(123, 0, 0, 5, &[5; 32]),
                6 => inbox.accept(123, 0, 0, 5, &[5; 34]),
                _ => {
                    inbox.accept(123, 0, 0, 5, &[5; 33]);
                    inbox.accept(123, 0, 0, 5, &[5; 33]);
                }
            }
            assert!(inbox.receive(&mut [0; 34], 0, |_| unreachable!()).is_err());
            inbox.accept(123, 0, 0, 5, &[5; 33]);
            assert!(inbox.receive(&mut [0; 34], 0, |_| unreachable!()).is_err());
        }
    }

    #[test]
    fn disconnect_and_run_loop_shutdown_discard_pending_input() {
        for reason in [1, 2, 4] {
            let inbox = Inbox::new(123, Framing::Legacy);
            let result = inbox.receive(&mut [0; 34], 150, |_| {
                inbox.accept(123, 0, 0, 5, &[5; 33]);
                if reason == 4 {
                    inbox.close();
                }
                reason
            });
            assert!(result.is_err());
            inbox.close();
            inbox.accept(123, 0, 0, 5, &[5; 33]);
            assert!(inbox.receive(&mut [0; 34], 0, |_| unreachable!()).is_err());
        }
    }

    type Writes = Rc<RefCell<Vec<Vec<u8>>>>;
    struct Device {
        mode: u16,
        rgb: Option<u16>,
        current: State,
        monitor: u8,
        writes: Writes,
        pending: Option<[u8; 33]>,
        ignore_writes: bool,
    }

    impl Reports for Device {
        fn output(&mut self, data: &[u8; 37]) -> Result<()> {
            let address = u16::from_be_bytes([data[3], data[4]]);
            let length = usize::from(data[2]);
            assert_eq!(data[0], 4);
            assert!(data[5 + length..].iter().all(|v| *v == 0));
            let is_mode = address == self.mode;
            let is_monitor = address == MIC_LEVEL;
            assert!(is_mode || is_monitor || Some(address) == self.rgb);
            match data[1] {
                0 => {
                    assert_eq!(length, if is_mode || is_monitor { 1 } else { 4 });
                    let mut reply = [0; 33];
                    reply[0] = 5;
                    if is_monitor {
                        reply[1] = self.monitor;
                    } else if is_mode {
                        reply[1] = self.current.mode;
                    } else {
                        reply[1..5].copy_from_slice(&self.current.colour);
                    }
                    self.pending = Some(reply);
                }
                0x40 => {
                    assert_eq!(length, if is_mode || is_monitor { 1 } else { 3 });
                    self.writes.borrow_mut().push(data[..5 + length].to_vec());
                    if !self.ignore_writes {
                        if is_monitor {
                            self.monitor = data[5];
                        } else if is_mode {
                            self.current.mode = data[5];
                        } else {
                            self.current.colour[..3].copy_from_slice(&data[5..8]);
                        }
                    }
                }
                _ => panic!("unexpected memory destination"),
            }
            Ok(())
        }
        fn input(&mut self, data: &mut [u8; 34], timeout: i32) -> Result<usize> {
            if let Some(reply) = self.pending.take() {
                data[..33].copy_from_slice(&reply);
                return Ok(33);
            }
            assert_eq!(timeout, 0);
            Ok(0)
        }
    }

    fn setup(pid: u16) -> Device {
        let (mode, rgb) = match pid {
            0x501 | 0x506 => (0x1008, None),
            0x504 => (0x1008, Some(0x15de)),
            _ => (0x172d, Some(0x1741)),
        };
        Device {
            mode,
            rgb,
            monitor: 0,
            current: State {
                mode: 0,
                colour: if rgb.is_some() {
                    [11, 12, 13, 99]
                } else {
                    [0; 4]
                },
            },
            writes: Writes::default(),
            pending: None,
            ignore_writes: false,
        }
    }

    fn apply(pid: u16, device: Device, next: Value) -> Result<()> {
        let initial = setup(pid).current;
        let control = Control::Kraken {
            rgb: device.rgb.is_some(),
        };
        assert_eq!(super::super::PRODUCTS[&pid].controls[0], control);
        let previous = layout(pid)?.value(initial)?;
        Session {
            pid,
            io: Box::new(device),
            initial: Some(initial),
            monitor: None,
        }
        .apply(Change {
            pid,
            control,
            previous,
            next,
        })
    }

    #[test]
    fn inline_monitor_only_writes_one_verified_ram_byte() -> Result<()> {
        let p = &super::super::PRODUCTS[&INLINE];
        assert!(p.controls.contains(&MONITOR));
        for raw in 0..=16 {
            use super::super::sidetone::{display, raw as level};
            assert_eq!(level(INLINE, display(INLINE, raw)), Some(raw));
        }
        for (old, requested, ignored, ok) in [
            (8, 0, false, true),
            (0, 16, false, true),
            (8, 17, false, false),
            (7, 10, false, false),
            (8, 8, false, false),
            (8, 10, true, false),
        ] {
            let mut device = setup(INLINE);
            device.monitor = if old == 0 { 0 } else { 8 };
            device.ignore_writes = ignored;
            let log = device.writes.clone();
            let (session, rows) = snapshot(INLINE, layout(INLINE)?, Box::new(device))?;
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1].0, MONITOR);
            assert_eq!(
                rows[1].1,
                Ok(Value::MonitorLevel(if old == 0 { 0 } else { 8 }))
            );
            let change = Change {
                pid: INLINE,
                control: MONITOR,
                previous: Value::MonitorLevel(old),
                next: Value::MonitorLevel(requested),
            };
            assert_eq!(session.apply(change).is_ok(), ok);
            if ok || ignored {
                assert_eq!(*log.borrow(), [[4, 64, 1, 0x12, 0x77, requested]]);
            } else {
                assert!(log.borrow().is_empty());
            }
        }
        let mut dev = setup(INLINE);
        dev.monitor = 17;
        assert!(snapshot(INLINE, layout(INLINE)?, Box::new(dev)).is_err());
        Ok(())
    }

    #[test]
    fn headset_protocol_uses_only_the_listed_led_addresses() {
        assert!(layout(0x519).is_err());
        for pid in [0x501, 0x506] {
            let dev = setup(pid);
            let writes = dev.writes.clone();
            apply(pid, dev, Value::Toggle(true)).unwrap();
            assert_eq!(*writes.borrow(), [[4, 0x40, 1, 0x10, 8, 1]]);
            assert!(apply(pid, setup(pid), Value::Effect(1, [12; 3])).is_err());
        }
        for pid in [0x504, 0x510, 0x520, 0x527, 0x560] {
            for (id, bits) in [(1, 1), (2, 0x0b), (3, 5)] {
                let dev = setup(pid);
                let writes = dev.writes.clone();
                let rgb = if id == 3 { [0; 3] } else { [44, 55, 66] };
                apply(pid, dev, Value::Effect(id, rgb)).unwrap();
                let writes = writes.borrow();
                if id != 3 {
                    assert_eq!(writes[0][5..], rgb);
                }
                assert_eq!(writes.len(), if id == 3 { 1 } else { 2 });
                assert_eq!(writes.last().unwrap()[5], bits);
            }
        }
    }

    #[test]
    fn colour_edits_preserve_intensity_and_reselect_the_existing_effect() {
        let pid = 0x504;
        let mut dev = setup(pid);
        dev.current.mode = 1;
        let writes = dev.writes.clone();
        let initial = dev.current;
        let mut session = super::super::Session(
            None,
            Some(super::super::SpecialSession::Kraken(Session {
                pid,
                io: Box::new(dev),
                initial: Some(initial),
                monitor: None,
            })),
            None,
        );
        let change = Change {
            pid,
            control: Control::Kraken { rgb: true },
            previous: Value::Effect(1, [11, 12, 13]),
            next: Value::Effect(1, [55, 77, 99]),
        };
        session.apply(change).unwrap();
        assert!(session.apply(change).is_err());
        assert_eq!(
            *writes.borrow(),
            [
                vec![4, 0x40, 3, 0x15, 0xde, 55, 77, 99],
                vec![4, 0x40, 1, 0x10, 8, 1],
            ]
        );
    }

    #[test]
    fn reject_short_oversized_and_unrelated_input_reports() {
        struct Broken(u8, usize);
        impl Reports for Broken {
            fn output(&mut self, data: &[u8; 37]) -> Result<()> {
                assert_eq!(data[..5], [4, 0, 1, 0x17, 0x2d]);
                Ok(())
            }
            fn input(&mut self, data: &mut [u8; 34], timeout: i32) -> Result<usize> {
                data[0] = self.0;
                Ok(if timeout == 0 { 0 } else { self.1 })
            }
        }
        for mut io in [Broken(4, 33), Broken(5, 0), Broken(5, 32), Broken(5, 34)] {
            assert!(layout(0x527).unwrap().snapshot(&mut io).is_err());
        }
    }

    #[test]
    fn headset_rejects_stale_or_unsupported_states_and_stops_after_failed_write() {
        let pid = 0x527;
        let next = Value::Effect(2, [52; 3]);
        for i in 0..5 {
            let mut dev = setup(pid);
            let writes = dev.writes.clone();
            let mut value = next;
            match i {
                0 => dev.pending = Some([0; 33]),
                1 => dev.current.colour[3] += 1,
                2 => dev.current.mode = 0x19,
                3 => value = Value::Effect(8, [0; 3]),
                _ => dev.ignore_writes = true,
            }
            assert!(apply(pid, dev, value).is_err());
            assert_eq!(writes.borrow().len(), usize::from(i == 4));
        }
    }
}
