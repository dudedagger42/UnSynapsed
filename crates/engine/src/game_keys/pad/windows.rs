//! Use only drivers already present on this computer. No installer, service
//! registration or downloads. The controller is removed when this object drops.
use super::{output::Frame, *};
use std::time::{Duration, Instant};
use vigem_client::{Client, TargetId, XButtons, XGamepad, Xbox360Wired};
mod joystick;

pub(super) enum Device {
    Controller(Xbox360Wired<Client>),
    Joystick(joystick::Device),
}
impl Device {
    pub fn open(port: Port, rows: &[Destination]) -> Result<Self> {
        if port == Port::Joystick {
            return joystick::Device::open(rows).map(Self::Joystick);
        }
        let client = Client::connect().context(port.backend())?;
        let mut controller = Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
        controller
            .plugin()
            .context("Couldn’t attach the virtual controller")?;
        // Avoid waiting indefinitely for a device that never finishes startup.
        let start = Instant::now();
        loop {
            match controller.update(&XGamepad::default()) {
                Ok(()) => break,
                Err(vigem_client::Error::TargetNotReady)
                    if start.elapsed() < Duration::from_secs(2) =>
                {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) => return Err(e).context("The virtual controller didn’t become ready"),
            }
        }
        Ok(Self::Controller(controller))
    }
    pub fn send(&mut self, f: Frame) -> Result<()> {
        match self {
            Self::Controller(pad) => pad
                .update(&controller(f))
                .context("Windows lost the virtual controller"),
            Self::Joystick(joy) => joy.send(f),
        }
    }
}
fn controller(f: Frame) -> XGamepad {
    let [thumb_lx, thumb_ly, thumb_rx, thumb_ry, _, _] = f.axes;
    let [left_trigger, right_trigger] = f.triggers;
    XGamepad {
        buttons: XButtons {
            raw: f.buttons as u16,
        },
        left_trigger,
        right_trigger,
        thumb_lx,
        thumb_ly,
        thumb_rx,
        thumb_ry,
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn maps_all_xinput_fields() {
        let f = super::controller(super::Frame {
            buttons: 0xf3c0,
            axes: [-32768, 32767, -5, 909, 0, 0],
            triggers: [2, 255],
        });
        assert_eq!(f.buttons.raw, 0xf3c0);
        assert_eq!(
            [f.thumb_lx, f.thumb_ly, f.thumb_rx, f.thumb_ry],
            [-32768, 32767, -5, 909]
        );
        assert_eq!([f.left_trigger, f.right_trigger], [2, 255]);
    }
}
