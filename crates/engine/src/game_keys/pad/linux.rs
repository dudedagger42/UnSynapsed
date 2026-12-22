//! Linux input/uinput.h, using libc's target-specific ioctl encoding.
//! Explicitly bound to virtual gamepad inputs. Never enable keyboard keys.
use super::*;
use libc::{_IO, _IOW, input_event, uinput_abs_setup, uinput_setup};
use std::{
    fs::{File, OpenOptions},
    io,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
};
const U: u32 = b'U' as u32;
const KEY: u16 = 1;
const ABS: u16 = 3;
// ABXY, shoulders, view, menu, left/right stick press in Linux button order.
const BUTTONS: [(u16, u32); 10] = [
    (304, 4096),
    (305, 8192),
    (307, 16384),
    (308, 32768),
    (310, 256),
    (311, 512),
    (314, 32),
    (315, 16),
    (317, 64),
    (318, 128),
];
fn button_id(i: u16) -> u16 {
    // BTN_JOYSTICK followed by BTN_TRIGGER_HAPPY. Skip BTN_GAMEPAD.
    if i < 16 { 0x120 + i } else { 0x2c0 + i - 16 }
}
fn check(n: i32) -> Result<()> {
    if n < 0 {
        return Err(io::Error::last_os_error()).context("Linux virtual controller unavailable");
    }
    Ok(())
}
fn for_events(port: Port, f: Frame, mut report: impl FnMut(u16, u16, i32)) {
    if port == Port::Joystick {
        for i in 0..24 {
            report(KEY, button_id(i), ((f.buttons >> i) & 1) as i32);
        }
        for (id, value) in f.axes.into_iter().enumerate() {
            report(ABS, id as u16, i32::from(value));
        }
    } else {
        for (id, mask) in BUTTONS {
            report(KEY, id, i32::from(f.buttons & mask != 0));
        }
        let [x, y, rx, ry, _, _] = f.axes;
        for (id, v) in [
            x,
            y.saturating_neg(),
            f.triggers[0].into(),
            rx,
            ry.saturating_neg(),
            f.triggers[1].into(),
        ]
        .into_iter()
        .enumerate()
        {
            report(ABS, id as u16, i32::from(v));
        }
        let direction = |mask: u32| i32::from(f.buttons & mask != 0);
        report(ABS, 16, direction(8) - direction(4));
        report(ABS, 17, direction(2) - direction(1));
    }
}
pub(super) struct Device {
    file: File,
    port: Port,
}
impl Device {
    pub fn open(port: Port, _rows: &[Destination]) -> Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open("/dev/uinput")
            .with_context(|| port.backend())?;
        let fd = file.as_raw_fd();
        let mut spec: uinput_setup = unsafe { std::mem::zeroed() };
        spec.id.bustype = 0x06; // BUS_VIRTUAL
        spec.id.version = 1;
        spec.id.product = if port == Port::Joystick { 2 } else { 1 };
        for (b, x) in spec
            .name
            .iter_mut()
            .zip(format!("UnSynapsed {}", port.title()).bytes())
        {
            *b = x as libc::c_char;
        }
        unsafe {
            for kind in [KEY, ABS] {
                check(libc::ioctl(fd, _IOW::<i32>(U, 100), i32::from(kind)))?;
            }
            let mut events = vec![];
            for_events(port, Frame::default(), |ty, id, _| events.push((ty, id)));
            for (ty, id) in events {
                if ty == KEY {
                    check(libc::ioctl(fd, _IOW::<i32>(U, 101), i32::from(id)))?;
                    continue;
                }
                let (min, max) = match (port, id) {
                    (Port::Joystick, _) => (-128, 127),
                    (_, 16 | 17) => (-1, 1),
                    (_, 2 | 5) => (0, 255),
                    _ => (-32768, 32767),
                };
                let mut axis: uinput_abs_setup = std::mem::zeroed();
                axis.code = id;
                axis.absinfo.minimum = min;
                axis.absinfo.maximum = max;
                check(libc::ioctl(fd, _IOW::<i32>(U, 103), i32::from(id)))?;
                check(libc::ioctl(fd, _IOW::<uinput_abs_setup>(U, 4), &axis))?;
            }
            check(libc::ioctl(fd, _IOW::<uinput_setup>(U, 3), &spec))?;
            check(libc::ioctl(fd, _IO(U, 1)))?;
        }
        Ok(Self { file, port })
    }
    pub fn send(&mut self, f: Frame) -> Result<()> {
        let mut events: [input_event; 31] = unsafe { std::mem::zeroed() };
        let mut n = 0;
        for_events(self.port, f, |kind, code, value| {
            let e = &mut events[n];
            e.type_ = kind;
            e.code = code;
            e.value = value;
            n += 1;
        });
        // The final zeroed event is EV_SYN / SYN_REPORT.
        let length = std::mem::size_of_val(&events[..=n]);
        let written = unsafe { libc::write(self.file.as_raw_fd(), events.as_ptr().cast(), length) };
        ensure!(
            written == length as isize,
            "Lost the Linux virtual controller"
        );
        Ok(())
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            libc::ioctl(self.file.as_raw_fd(), _IO(U, 2));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linux_buttons_do_not_overlap_and_hat_follows_dpad() {
        let mut emitted = BTreeMap::new();
        for_events(
            Port::Controller,
            Frame {
                buttons: 0x1009,
                ..Default::default()
            },
            |a, b, c| {
                assert!(emitted.insert((a, b), c).is_none());
            },
        );
        assert_eq!(emitted[&(KEY, 304)], 1);
        assert_eq!(emitted[&(ABS, 16)], 1);
        assert_eq!(emitted[&(ABS, 17)], -1);
        emitted.clear();
        for_events(Port::Joystick, Frame::default(), |a, b, c| {
            assert!(emitted.insert((a, b), c).is_none());
        });
        assert_eq!(emitted.len(), 30);
        assert!(!emitted.contains_key(&(KEY, 304)));
    }
}
