use super::*;
use std::collections::HashMap;
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::OwnedObjectPath as Path,
};

const COLOR: &str = "org.freedesktop.ColorManager";
const DEVICE: &str = "org.freedesktop.ColorManager.Device";

fn open() -> Result<Connection> {
    Ok(
        zbus::blocking::connection::Builder::address("unix:path=/run/dbus/system_bus_socket")?
            .method_timeout(Duration::from_millis(800))
            .build()?,
    )
}
fn find<'a>(bus: &'a Connection, output: &str, embedded: bool) -> Result<Proxy<'a>> {
    let manager = Proxy::new(bus, COLOR, "/org/freedesktop/ColorManager", COLOR)?;
    let devices: Vec<Path> = manager.call("GetDevicesByKind", &("display",))?;
    let mut found = None;
    for path in devices {
        let device = Proxy::new(bus, COLOR, path, DEVICE)?;
        if device.get_property::<bool>("Embedded")? != embedded
            || !device.get_property::<bool>("Enabled")?
        {
            continue;
        }
        let data: HashMap<String, String> = device.get_property("Metadata")?;
        if data.get("XRANDR_name").is_none_or(|n| n != output) {
            continue;
        }
        ensure!(found.is_none(), "Multiple color devices match this display");
        found = Some(device);
    }
    found.context("No color device for this screen")
}

fn list(bus: &Connection, d: &Proxy<'_>) -> Result<Vec<(String, Path)>> {
    let items: Vec<Path> = d.get_property("Profiles")?;
    ensure!(
        !items.is_empty() && items.len() <= 64,
        "No active display profiles"
    );
    let mut result = vec![];
    for path in items {
        let p = Proxy::new(
            bus,
            COLOR,
            path.clone(),
            "org.freedesktop.ColorManager.Profile",
        )?;
        let name: String = p.get_property("Filename")?;
        ensure!(
            !name.is_empty() && !result.iter().any(|(n, _)| n == &name),
            "Unidentified or ambiguous color profile"
        );
        result.push((name, path));
    }
    Ok(result)
}
pub(super) fn read(output: &str, embedded: bool) -> Result<Profiles> {
    let bus = open()?;
    let d = find(&bus, output, embedded)?;
    let items = list(&bus, &d)?;
    Ok(Profiles {
        current: items[0].0.clone(),
        names: items.into_iter().map(|(n, _)| n).collect(),
    })
}

pub(super) fn select(output: &str, name: &str, embedded: bool) -> Result<()> {
    let bus = open()?;
    let d = find(&bus, output, embedded)?;
    let (_, p) = list(&bus, &d)?
        .into_iter()
        .find(|(n, _)| n == name)
        .context("Display profile is no longer available")?;
    Ok(d.call("MakeProfileDefault", &(p,))?)
}
