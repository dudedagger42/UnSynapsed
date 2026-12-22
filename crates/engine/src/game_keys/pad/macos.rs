//! Native virtual HID devices. The descriptor exposes the application's
//! own product and button layout. No vendor/device ID impersonation.
use super::{Port, output::Frame};
#[cfg(target_os = "macos")]
pub(super) struct Device {
    port: Port,
    hid: crate::mac::VirtualPad,
}

const JOYSTICK: &[u8] = &[
    0x05, 1, 0x09, 4, 0xa1, 1, // generic desktop, joystick
    0x05, 9, 0x19, 1, 0x29, 24, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 24, 0x81, 2, 0x05, 1, 0x19, 0x30,
    0x29, 0x35, 0x15, 0x80, 0x25, 127, 0x75, 8, 0x95, 6, 0x81, 2, 0xc0,
];
const CONTROLLER: &[u8] = &[
    0x05, 1, 0x09, 5, 0xa1, 1, // generic desktop, gamepad
    0x05, 9, 0x19, 1, 0x29, 10, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 10, 0x81, 2, 0x75, 6, 0x95, 1,
    0x81, 3, // pad to two bytes
    0x05, 1, 0x09, 0x39, 0x15, 0, 0x25, 7, 0x35, 0, 0x46, 0x3b, 1, 0x65, 0x14, 0x75, 8, 0x95, 1,
    0x81, 0x42, 0x65, 0, 0x45, 0, // restore default units
    0x09, 0x30, 0x09, 0x31, 0x09, 0x33, 0x09, 0x34, 0x16, 0, 0x80, 0x26, 255, 127, 0x75, 16, 0x95,
    4, 0x81, 2, 0x09, 0x32, 0x09, 0x35, 0x15, 0, 0x26, 255, 0, 0x75, 8, 0x95, 2, 0x81, 2, 0xc0,
];
fn descriptor(p: Port) -> &'static [u8] {
    if p == Port::Controller {
        CONTROLLER
    } else {
        JOYSTICK
    }
}
fn encode(port: Port, f: Frame, bytes: &mut [u8; 13]) -> &[u8] {
    if port == Port::Joystick {
        bytes[..3].copy_from_slice(&f.buttons.to_le_bytes()[..3]);
        for (a, b) in bytes[3..].iter_mut().zip(f.axes) {
            *a = b as u8;
        }
        return &bytes[..9];
    }
    let mut bits = 0u16;
    for (i, mask) in [4096, 8192, 16384, 32768, 256, 512, 32, 16, 64, 128]
        .into_iter()
        .enumerate()
    {
        if f.buttons & mask != 0 {
            bits |= 1 << i;
        }
    }
    bytes[..2].copy_from_slice(&bits.to_le_bytes());
    bytes[2] = match f.buttons & 15 {
        1 => 0,
        9 => 1,
        8 => 2,
        10 => 3,
        2 => 4,
        6 => 5,
        4 => 6,
        5 => 7,
        _ => 8,
    };
    let [x, y, rx, ry, _, _] = f.axes;
    for (out, v) in
        bytes[3..11]
            .chunks_exact_mut(2)
            .zip([x, y.saturating_neg(), rx, ry.saturating_neg()])
    {
        out.copy_from_slice(&v.to_le_bytes());
    }
    bytes[11..].copy_from_slice(&f.triggers);
    bytes
}
#[cfg(target_os = "macos")]
impl Device {
    pub fn open(port: Port, _rows: &[super::Destination]) -> anyhow::Result<Self> {
        let name = if port == Port::Controller {
            c"UnSynapsed Controller"
        } else {
            c"UnSynapsed Joystick"
        };
        Ok(Self {
            port,
            hid: crate::mac::VirtualPad::new(name, descriptor(port))?,
        })
    }
    pub fn send(&mut self, f: Frame) -> anyhow::Result<()> {
        self.hid.report(encode(self.port, f, &mut [0; 13]))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_have_correct_lengths_usage_and_center() {
        let mut bytes = [0; 13];
        let mut f = Frame::default();
        assert_eq!(descriptor(Port::Controller)[3], 5);
        assert_eq!(descriptor(Port::Joystick)[3], 4);
        let c = encode(Port::Controller, f, &mut bytes);
        assert_eq!(c.len(), 13);
        assert_eq!(c[2], 8);
        f.buttons = 0x1009;
        f.triggers = [99, 105];
        let c = encode(Port::Controller, f, &mut bytes);
        assert_eq!(&c[..3], &[1, 0, 1]);
        assert_eq!(&c[11..], &f.triggers);
        f.buttons = 1 << 23;
        f.axes[3] = -128;
        let j = encode(Port::Joystick, f, &mut bytes);
        assert_eq!(j, &[0, 0, 128, 0, 0, 0, 128, 0, 0]);
    }
}
