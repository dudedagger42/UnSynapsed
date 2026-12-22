//! Razer Switchblade UI bulk transport, independent from pointer and HID.
//! See docs/switchblade.md for the LCD capture, SDK and USB descriptors.
//! There is no comparable GET or acknowledgement for display data.
use super::{Screens, Target};
use crate::catalog::units;
use anyhow::{Context, Result, ensure};
use nusb::{
    DeviceInfo, MaybeFuture,
    descriptors::{ConfigurationDescriptor, InterfaceDescriptor, TransferType},
    transfer::{Bulk, Out},
};
use std::time::Duration;

const DISPLAY: u8 = 3;
const PANEL: u8 = 0x01;
const ICONS: u8 = 0x02;

fn display(i: &InterfaceDescriptor<'_>) -> bool {
    if (
        i.interface_number(),
        i.alternate_setting(),
        i.class(),
        i.subclass(),
        i.protocol(),
        i.num_endpoints(),
    ) != (DISPLAY, 0, 0xff, 0xf0, 0, 2)
    {
        return false;
    }
    let mut seen = 0;
    for ep in i.endpoints() {
        let addr = ep.address();
        if !matches!(addr, PANEL | ICONS)
            || ep.transfer_type() != TransferType::Bulk
            || ep.max_packet_size_raw() != 512
            || seen & addr != 0
        {
            return false;
        }
        seen |= addr;
    }
    seen == PANEL | ICONS
}

pub(super) fn compatible(config: ConfigurationDescriptor<'_>) -> bool {
    if config.configuration_value() != 1 || config.num_interfaces() != 4 {
        return false;
    }
    let mut seen = 0u8;
    for i in config.interface_alt_settings() {
        if i.interface_number() == 0 && i.alternate_setting() == 1 {
            continue; // Unused alternate pointer interface, never selected.
        }
        let valid = match (i.interface_number(), i.alternate_setting()) {
            (0, 0) => (i.class(), i.subclass(), i.protocol()) == (3, 1, 2),
            (1, 0) => (i.class(), i.subclass(), i.protocol()) == (3, 0, 1),
            (2, 0) => (i.class(), i.subclass(), i.protocol()) == (3, 1, 1),
            (DISPLAY, 0) => display(&i),
            _ => false,
        };
        if !valid || seen & (1 << i.interface_number()) != 0 {
            return false;
        }
        seen |= 1 << i.interface_number();
    }
    seen == 0x0f
}

fn matches_unit(pid: u16, info: &DeviceInfo) -> bool {
    #[cfg(windows)]
    return info
        .instance_id()
        .to_str()
        .is_some_and(|id| units::node(pid, id));
    #[cfg(target_os = "linux")]
    return units::usb_parent(pid, info.sysfs_path());
    #[cfg(target_os = "macos")]
    return units::apple(pid, || {
        Some(units::Unit::new(
            pid,
            &info.location_id().to_be_bytes(),
            info.registry_entry_id(),
        ))
    });
}

fn find(unit: units::Unit) -> Result<DeviceInfo> {
    units::Scope::Device(unit).run(|| {
        let mut matches = nusb::list_devices().wait()?.filter(|d| {
            d.vendor_id() == 0x1532 && d.product_id() == unit.pid && matches_unit(unit.pid, d)
        });
        let device = matches.next().context(
            "Switchblade USB interface unavailable. Check the connection and permissions.",
        )?;
        ensure!(matches.next().is_none(), "Ambiguous Switchblade display");
        Ok(device)
    })
}

impl Target {
    fn packet(self) -> (u8, [u8; 12]) {
        let (address, rect) = if self == Self::PANEL {
            (PANEL, [0, 0, 799, 479])
        } else {
            // Captured key rectangles span 116 coordinates but the accepted
            // raster is exactly 115 × 115. Do not pad or combine key images.
            let index = self.index() - 1;
            let x = [9, 178, 346, 515, 683][index % 5];
            let y = [318, 151][index / 5];
            (ICONS, [x, y, x + 115, y + 115])
        };
        let [x1, y1, x2, y2] = rect;
        let words: [u16; 6] = [1, x1, y1, x2, y2, 1 ^ x1 ^ y1 ^ x2 ^ y2];
        (
            address,
            words
                .map(u16::to_be_bytes)
                .as_flattened()
                .try_into()
                .unwrap(),
        )
    }
}

pub(super) fn transfer(
    screens: &Screens,
    mut write: impl FnMut(u8, &[u8]) -> Result<usize>,
) -> Result<usize> {
    let mut sent = 0;
    for (target, frame) in screens.iter() {
        ensure!(
            frame.0.len() == target.bytes(),
            "Invalid image for {}",
            target.label()
        );
        let (ep, header) = target.packet();
        for data in [header.as_slice(), &frame.0] {
            let result = write(ep, data).and_then(|length| {
                ensure!(
                    length == data.len(),
                    "Incomplete USB transfer ({length} of {} bytes)",
                    data.len()
                );
                Ok(())
            });
            result.with_context(|| format!(
                "Stopped at {} after {sent} complete image(s). The last image may be incomplete. No retries were sent",
                target.label()
            ))?;
        }
        sent += 1;
    }
    Ok(sent)
}

type Pipe = nusb::Endpoint<Bulk, Out>;

pub(super) fn open(unit: units::Unit) -> Result<(Pipe, Pipe)> {
    let pid = unit.pid;
    ensure!(super::supported(pid), "Unsupported Switchblade product");
    #[cfg(windows)]
    const ACCESS: &str = "Close other Switchblade apps. The display needs WinUSB on interface 03 only. Leave the keyboard and pointer drivers unchanged.";
    #[cfg(target_os = "linux")]
    const ACCESS: &str =
        "Close other Switchblade apps and check USB device permissions for interface 03.";
    #[cfg(target_os = "macos")]
    const ACCESS: &str = "Close other Switchblade apps and check USB access to the display.";
    ensure!(
        units::unique_usb(pid)? == unit && !unit.bluetooth,
        "The Switchblade connection changed. No images sent."
    );
    let info = find(unit)?;
    let device = info.open().wait().context(ACCESS)?;
    let desc = device.device_descriptor();
    ensure!(
        (desc.vendor_id(), desc.product_id()) == (0x1532, pid)
            && compatible(device.active_configuration()?),
        "Unexpected Switchblade USB layout. No images sent."
    );
    // No driver detachment, configuration change, alternate settings or
    // device mode writes. Both pipes must be valid before sending a header.
    let interface = device.claim_interface(DISPLAY).wait().context(ACCESS)?;
    ensure!(
        interface.descriptor().as_ref().is_some_and(display)
            && units::unique_usb(pid)? == unit
            && find(unit)?.id() == info.id(),
        "The Switchblade connection changed. No images sent."
    );
    Ok((interface.endpoint(PANEL)?, interface.endpoint(ICONS)?))
}

pub(super) fn send(unit: units::Unit, screens: &Screens) -> Result<usize> {
    let (mut panel, mut keys) = open(unit)?;
    transfer(screens, |ep, bytes| {
        let pipe = if ep == PANEL { &mut panel } else { &mut keys };
        let result = pipe.transfer_blocking(bytes.to_vec().into(), Duration::from_secs(2));
        result.status?;
        Ok(result.actual_len)
    })
}
