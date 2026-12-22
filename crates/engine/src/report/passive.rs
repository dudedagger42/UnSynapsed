//! Everything the system already knows about a Razer device this version does
//! not support. Collections are opened to see whether that works, and no
//! report is ever sent, requested or read.
use super::{Clean, line};
use crate::catalog::{PRODUCTS, Product};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    time::{Duration, Instant},
};

/// Whole capture, for every unknown device together.
const LIMIT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Bus {
    Usb,
    Bluetooth,
    #[default]
    Unknown,
}
impl Bus {
    fn name(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Bluetooth => "Bluetooth",
            Self::Unknown => "unknown",
        }
    }
}
/// One HID collection. It has no path, serial or instance ID.
#[derive(Clone, Debug)]
pub(crate) struct Hid {
    /// Razer's USB vendor, or the one of its older Bluetooth devices.
    pub vid: u16,
    pub pid: u16,
    pub interface: i32,
    pub usage: (u16, u16),
    pub bus: Bus,
    pub release: Option<u16>,
    /// Raw system text. Only `Unknown::name` may use it.
    pub product: Option<String>,
    /// What opening gave: the access, or an error. None when not tried.
    pub open: Option<Result<String, String>>,
    pub descriptor: Result<Vec<u8>, String>,
}
/// One USB interface, also when no HID driver uses it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Interface {
    pub number: u8,
    pub class: [u8; 3],
}
#[derive(Clone, Debug, Default)]
pub(super) struct Usb {
    pub pid: u16,
    pub release: u16,
    pub speed: Option<String>,
    pub class: [u8; 3],
    pub product: Option<String>,
    pub interfaces: Vec<Interface>,
}
#[derive(Default)]
pub(super) struct Capture {
    pub hid: Vec<Hid>,
    pub usb: Vec<Usb>,
    pub errors: Vec<String>,
}
pub(super) enum Found {
    Hid(Hid),
    Usb(Usb),
    Error(String),
}

impl Capture {
    /// The IDs of unknown USB devices, including those without HID.
    pub fn unknown(&self) -> BTreeSet<u16> {
        self.hid
            .iter()
            .map(|h| h.pid)
            .chain(self.usb.iter().map(|u| u.pid))
            .filter(|id| !PRODUCTS.contains_key(id))
            .collect()
    }
    /// Look on another thread. What arrives in time is kept.
    pub fn read(only: Option<u16>, tick: &mut dyn FnMut(Option<u16>)) -> Self {
        let mut out = Self::default();
        if crate::TEST_SUPPORT || only.is_some_and(|id| PRODUCTS.contains_key(&id)) {
            return out;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let wanted =
            move |pid: u16| !PRODUCTS.contains_key(&pid) && only.is_none_or(|id| id == pid);
        let started = std::thread::Builder::new()
            .name("device-report-list".into())
            .spawn(move || {
                let send = |found| tx.send(found).is_ok();
                if let Err(e) = usb(&wanted, &send) {
                    send(Found::Error(format!("USB list: {e:#}")));
                }
                if let Err(e) = system::hid(&wanted, &send) {
                    send(Found::Error(format!("HID list: {e:#}")));
                }
            });
        if let Err(e) = started {
            out.errors.push(e.to_string());
            return out;
        }
        out.collect(&rx, Instant::now() + LIMIT, tick);
        out
    }
    pub fn collect(
        &mut self,
        rx: &std::sync::mpsc::Receiver<Found>,
        end: Instant,
        tick: &mut dyn FnMut(Option<u16>),
    ) {
        use std::sync::mpsc::RecvTimeoutError;
        loop {
            match super::wait(rx, end, None, tick) {
                Ok(Found::Hid(h)) => self.hid.push(h),
                Ok(Found::Usb(u)) => self.usb.push(u),
                Ok(Found::Error(e)) => self.errors.push(e),
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    self.errors
                        .push("The system took too long. This list is not complete.".into());
                    return;
                }
            }
        }
    }
}

/// Cached facts only. nusb opens nothing here.
fn usb(wanted: &dyn Fn(u16) -> bool, send: &dyn Fn(Found) -> bool) -> Result<()> {
    use nusb::MaybeFuture as _;
    for d in nusb::list_devices().wait()? {
        if d.vendor_id() != 0x1532 || !wanted(d.product_id()) {
            continue;
        }
        let mut interfaces: Vec<_> = d
            .interfaces()
            .map(|i| Interface {
                number: i.interface_number(),
                class: [i.class(), i.subclass(), i.protocol()],
            })
            .collect();
        interfaces.sort();
        send(Found::Usb(Usb {
            pid: d.product_id(),
            release: d.device_version(),
            speed: d.speed().map(|s| format!("{s:?}")),
            class: [d.class(), d.subclass(), d.protocol()],
            product: d.product_string().map(str::to_owned),
            interfaces,
        }));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
mod system {
    use super::*;
    pub fn hid(wanted: &dyn Fn(u16) -> bool, send: &dyn Fn(Found) -> bool) -> Result<()> {
        let api = hidapi::HidApi::new()?;
        for d in api.device_list() {
            let bus = match d.bus_type() {
                hidapi::BusType::Usb => Bus::Usb,
                hidapi::BusType::Bluetooth => Bus::Bluetooth,
                _ => Bus::Unknown,
            };
            let razer = d.vendor_id() == 0x1532
                || (d.vendor_id() == 0x068e && matches!(bus, Bus::Bluetooth));
            if !razer || !wanted(d.product_id()) {
                continue;
            }
            let (open, descriptor) = look(&api, d);
            let more = send(Found::Hid(Hid {
                vid: d.vendor_id(),
                pid: d.product_id(),
                interface: d.interface_number(),
                usage: (d.usage_page(), d.usage()),
                bus,
                release: Some(d.release_number()),
                product: d.product_string().map(str::to_owned),
                open: Some(open),
                descriptor,
            }));
            // The report stopped waiting. Open nothing more.
            if !more {
                break;
            }
        }
        Ok(())
    }
    type Look = (Result<String, String>, Result<Vec<u8>, String>);
    /// Windows rebuilds the descriptor from its parsed copy.
    #[cfg(windows)]
    fn look(api: &hidapi::HidApi, d: &hidapi::DeviceInfo) -> Look {
        let descriptor = api.open_path(d.path()).and_then(|device| {
            let mut bytes = vec![0; hidapi::MAX_REPORT_DESCRIPTOR_SIZE];
            let n = device.get_report_descriptor(&mut bytes)?;
            bytes.truncate(n);
            Ok(bytes)
        });
        (access(d.path()), descriptor.map_err(|e| e.to_string()))
    }
    #[cfg(windows)]
    fn access(path: &std::ffi::CStr) -> Result<String, String> {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
            Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
        };
        let path = path.to_str().map_err(|e| e.to_string())?;
        let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let open = |access| {
            // SAFETY: a terminated system path. The handle is closed at once
            // and never used for a transfer.
            unsafe {
                let handle = CreateFileW(
                    path.as_ptr(),
                    access,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                );
                if handle == INVALID_HANDLE_VALUE {
                    return Err(std::io::Error::last_os_error().to_string());
                }
                CloseHandle(handle);
                Ok(())
            }
        };
        match open(GENERIC_READ | GENERIC_WRITE) {
            Ok(()) => Ok("read and write".into()),
            Err(full) => open(0).map(|()| format!("feature reports only ({full})")),
        }
    }
    /// The kernel shows the original descriptor without opening the device.
    #[cfg(target_os = "linux")]
    fn look(api: &hidapi::HidApi, d: &hidapi::DeviceInfo) -> Look {
        let node =
            std::path::Path::new(std::ffi::OsStr::new(d.path().to_str().unwrap_or_default()));
        let descriptor = node
            .file_name()
            .ok_or_else(|| "no hidraw node".to_owned())
            .and_then(|name| {
                std::fs::read(
                    std::path::Path::new("/sys/class/hidraw")
                        .join(name)
                        .join("device/report_descriptor"),
                )
                .map_err(|e| e.to_string())
            });
        let open = api
            .open_path(d.path())
            .map(|_| "read and write".into())
            .map_err(|e| e.to_string());
        (open, descriptor)
    }
}
#[cfg(target_os = "macos")]
mod system {
    use super::*;
    /// Opening a keyboard can ask for Input Monitoring, so nothing is opened.
    pub fn hid(wanted: &dyn Fn(u16) -> bool, send: &dyn Fn(Found) -> bool) -> Result<()> {
        for d in crate::mac::passive()? {
            if wanted(d.pid) {
                send(Found::Hid(d));
            }
        }
        Ok(())
    }
}

/// Report bytes in one direction, without the ID byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Shape {
    pub kind: &'static str,
    pub id: u8,
    pub bytes: usize,
    pub usages: BTreeSet<(u16, u16)>,
}
/// The top-level collections and every report in a HID report descriptor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Parsed {
    pub tops: Vec<(u16, u16)>,
    pub reports: Vec<Shape>,
}
pub(super) fn parse(bytes: &[u8]) -> Result<Parsed> {
    #[derive(Clone, Default)]
    struct Global {
        page: u16,
        size: usize,
        count: usize,
        id: u8,
    }
    let mut out = Parsed::default();
    // Bits and usages for each kind and report ID.
    let mut bits = BTreeMap::<(&'static str, u8), (usize, BTreeSet<_>)>::new();
    let (mut global, mut stack) = (Global::default(), vec![]);
    let mut usages: Vec<(Option<u16>, u16)> = vec![];
    let mut depth = 0usize;
    let mut rest = bytes;
    while let Some((&head, tail)) = rest.split_first() {
        if head == 0xfe {
            // A long item: its size, its tag, then the data.
            let size = usize::from(*tail.first().unwrap_or(&0)) + 2;
            anyhow::ensure!(tail.len() >= size, "The descriptor ends early");
            rest = &tail[size..];
            continue;
        }
        let size = [0, 1, 2, 4][usize::from(head & 3)];
        anyhow::ensure!(tail.len() >= size, "The descriptor ends early");
        let value = tail[..size]
            .iter()
            .rev()
            .fold(0u32, |n, b| (n << 8) | u32::from(*b));
        rest = &tail[size..];
        let kind = match head & 0xfc {
            0x04 => {
                global.page = value as u16;
                continue;
            }
            0x74 => {
                global.size = value as usize;
                continue;
            }
            0x94 => {
                global.count = value as usize;
                continue;
            }
            0x84 => {
                global.id = value as u8;
                continue;
            }
            0xa4 => {
                stack.push(global.clone());
                continue;
            }
            0xb4 => {
                global = stack.pop().unwrap_or_default();
                continue;
            }
            // A 4-byte usage carries its own page. Ranges name their ends.
            0x08 | 0x18 | 0x28 => {
                usages.push(((size == 4).then_some((value >> 16) as u16), value as u16));
                continue;
            }
            0xa0 => {
                if depth == 0 {
                    let (page, usage) = usages.first().copied().unwrap_or_default();
                    out.tops.push((page.unwrap_or(global.page), usage));
                }
                depth += 1;
                usages.clear();
                continue;
            }
            0xc0 => {
                depth = depth.saturating_sub(1);
                usages.clear();
                continue;
            }
            0x80 => "input",
            0x90 => "output",
            0xb0 => "feature",
            _ => continue,
        };
        let entry = bits.entry((kind, global.id)).or_default();
        entry.0 = entry
            .0
            .saturating_add(global.size.saturating_mul(global.count));
        entry.1.extend(
            usages
                .drain(..)
                .map(|(page, usage)| (page.unwrap_or(global.page), usage)),
        );
    }
    out.reports = bits
        .into_iter()
        .map(|((kind, id), (bits, usages))| Shape {
            kind,
            id,
            bytes: bits.div_ceil(8),
            usages,
        })
        .collect();
    Ok(out)
}

/// Lowercase words of a product name, without the brand.
fn words(name: &str) -> BTreeSet<String> {
    name.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| !w.is_empty() && w != "razer")
        .collect()
}
struct Match {
    product: &'static Product,
    score: usize,
    reasons: Vec<String>,
}
/// Interfaces that carry the common 90-byte control report.
fn control_interfaces(hid: &[&Hid]) -> BTreeSet<i32> {
    hid.iter()
        .filter(|h| {
            h.descriptor.as_ref().is_ok_and(|bytes| {
                parse(bytes).is_ok_and(|p| {
                    p.reports
                        .iter()
                        .any(|r| r.kind == "feature" && r.id == 0 && r.bytes == 90)
                })
            })
        })
        .map(|h| h.interface)
        .collect()
}
/// Known models that look alike, best first, and how many share the shape.
fn closest(name: Option<&str>, controls: &BTreeSet<i32>) -> (Vec<Match>, usize) {
    // Words such as "wireless" match half the catalog and prove nothing.
    const COMMON: [&str; 10] = [
        "wireless", "wired", "mouse", "keyboard", "headset", "edition", "receiver", "dongle",
        "gaming", "chroma",
    ];
    let own = name.map(words).unwrap_or_default();
    let mut alike = 0;
    let mut best: BTreeMap<u16, Match> = BTreeMap::new();
    for p in PRODUCTS.values() {
        let theirs = words(p.name);
        let shared: Vec<_> = own.intersection(&theirs).cloned().collect();
        let telling = shared
            .iter()
            .filter(|w| w.len() > 3 && !COMMON.contains(&w.as_str()))
            .count();
        let mut reasons = vec![];
        let mut score = 0;
        if telling > 0 {
            score += 10 * telling + 2 * shared.len();
            score = score.saturating_sub(theirs.difference(&own).count());
            reasons.push(format!("the names share {}", shared.join(", ")));
        }
        let interface = p.common_protocol().then(|| p.control_interface()).flatten();
        if !controls.is_empty() && interface.is_some() {
            if interface.is_some_and(|i| controls.contains(&i)) {
                alike += 1;
                score += 5;
                reasons.push(format!(
                    "the same 90-byte control report on interface {}",
                    interface.unwrap_or_default()
                ));
            } else if telling > 0 {
                score += 2;
                reasons.push(format!(
                    "the same 90-byte control report, but on interface {}",
                    interface.unwrap_or_default()
                ));
            }
        }
        // A shape alone fits too many models to name one.
        if telling > 0 && best.get(&p.model).is_none_or(|m| m.score < score) {
            best.insert(
                p.model,
                Match {
                    product: p,
                    score,
                    reasons,
                },
            );
        }
    }
    let mut best: Vec<_> = best.into_values().collect();
    best.sort_by_key(|m| (std::cmp::Reverse(m.score), m.product.pid));
    best.truncate(5);
    (best, alike)
}

/// A product label that is safe to print.
enum Label {
    Factory(String),
    /// Bluetooth names can be changed, so only the catalog's own words count.
    Renamable(Option<&'static str>),
    None,
}
fn label(hid: &[&Hid], usb: Option<&Usb>, me: &Clean) -> Label {
    let factory = usb.and_then(|u| u.product.as_deref()).or_else(|| {
        hid.iter()
            .filter(|h| h.bus == Bus::Usb)
            .find_map(|h| h.product.as_deref())
    });
    if let Some(name) = factory.map(str::trim).filter(|s| !s.is_empty()) {
        let plain = name.len() <= 80
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || " +-_/.,()&%™®".contains(c))
            && name.bytes().filter(u8::is_ascii_digit).count() <= 5
            && !words(name).iter().any(|w| serial(w));
        return if plain {
            Label::Factory(me.message(name))
        } else {
            Label::None
        };
    }
    let Some(name) = hid.iter().find_map(|h| h.product.as_deref()) else {
        return Label::None;
    };
    let own = words(name);
    Label::Renamable(
        PRODUCTS
            .values()
            .filter(|p| p.name.len() > 6 && words(p.name).is_subset(&own))
            .max_by_key(|p| (words(p.name).len(), p.name.len()))
            .map(|p| p.name),
    )
}
/// "V3" and "2024" are model names. "SN" and "AB12345" are not.
fn serial(word: &str) -> bool {
    let digits = word.bytes().filter(u8::is_ascii_digit).count();
    matches!(word, "sn" | "serial" | "s") || digits > 4 || (digits > 3 && digits < word.len())
}
/// Long items can hold anything, text included. HID never needs them.
fn plain(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while let Some((&head, tail)) = rest.split_first() {
        let size = [0, 1, 2, 4][usize::from(head & 3)];
        if head == 0xfe || tail.len() < size {
            return false;
        }
        rest = &tail[size..];
    }
    true
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02X}");
        out
    })
}
fn class(c: [u8; 3]) -> String {
    let name = match c[0] {
        0 => "per interface",
        1 => "audio",
        3 => "HID",
        8 => "storage",
        9 => "hub",
        14 => "video",
        0xe0 => "wireless",
        0xef => "composite",
        0xfe => "application",
        0xff => "vendor",
        _ => "other",
    };
    format!("{:02X}/{:02X}/{:02X} {name}", c[0], c[1], c[2])
}

/// Readable facts for the details and the same facts for the data block.
pub(super) fn describe(
    pid: u16,
    capture: &Capture,
    siblings: &BTreeSet<u16>,
    me: &Clean,
) -> (String, Value) {
    let hid: Vec<_> = capture.hid.iter().filter(|h| h.pid == pid).collect();
    let usbs: Vec<_> = capture.usb.iter().filter(|u| u.pid == pid).collect();
    let usb = usbs.first().copied();
    let mut out = String::new();
    let bus = if usb.is_some() {
        Bus::Usb
    } else {
        hid.iter().map(|h| h.bus).min().unwrap_or_default()
    };
    let release = usb
        .map(|u| u.release)
        .or_else(|| hid.iter().find_map(|h| h.release));
    let label = label(&hid, usb, me);
    let vid = hid.iter().map(|h| h.vid).min().unwrap_or(0x1532);
    let vid = if usb.is_some() { 0x1532 } else { vid };
    line(&mut out, "Bus", bus.name());
    line(&mut out, "Device ID", format!("{vid:04X}:{pid:04X}"));
    if let Some(speed) = usb.and_then(|u| u.speed.as_ref()) {
        line(&mut out, "Speed", speed);
    }
    if usbs.len() > 1 {
        line(&mut out, "Units", format!("{} of this device", usbs.len()));
    }
    line(
        &mut out,
        "Release",
        release.map_or("not known".into(), |r| format!("{r:04X}")),
    );
    line(
        &mut out,
        "Product",
        match &label {
            Label::Factory(name) => name.clone(),
            Label::Renamable(Some(name)) => {
                format!("looks like {name}. The Bluetooth name is left out.")
            }
            Label::Renamable(None) => "left out, because a Bluetooth name can be personal".into(),
            Label::None => "not known".into(),
        },
    );
    if let Some(u) = usb {
        line(&mut out, "USB class", class(u.class));
        for i in &u.interfaces {
            line(
                &mut out,
                "Interface",
                format!("{} · {}", i.number, class(i.class)),
            );
        }
    }

    let mut collections = vec![];
    let mut seen = BTreeSet::new();
    for h in &hid {
        // Linux lists one node once per top-level usage.
        let raw = h.descriptor.as_ref().map(Vec::as_slice).unwrap_or_default();
        if !seen.insert((h.interface, h.usage, raw)) {
            continue;
        }
        let _ = writeln!(
            out,
            "\n  HID collection · interface {} · usage {:04X}:{:04X}",
            h.interface, h.usage.0, h.usage.1
        );
        if h.usage == (0x59, 1) {
            line(
                &mut out,
                "Lights",
                "Windows LampArray. Its lamp count needs a request, so it was not read.",
            );
        }
        let open = match &h.open {
            None => "not tried".to_owned(),
            Some(Ok(how)) => format!("yes, {}", me.message(how)),
            Some(Err(e)) => format!("FAILED · {}", me.message(e)),
        };
        line(&mut out, "Opens", &open);
        let mut data = json!({
            "interface": h.interface,
            "usage_page": h.usage.0,
            "usage": h.usage.1,
            "opens": h.open.as_ref().map(Result::is_ok),
            "open_note": open,
        });
        match &h.descriptor {
            Err(e) => {
                let e = me.message(e);
                line(&mut out, "Descriptor", format!("FAILED · {e}"));
                data["descriptor_error"] = e.into();
            }
            Ok(bytes) => {
                match parse(bytes) {
                    Ok(p) => {
                        let mut reports = vec![];
                        for r in &p.reports {
                            let mut usages: Vec<_> = r
                                .usages
                                .iter()
                                .map(|u| format!("{:04X}:{:04X}", u.0, u.1))
                                .collect();
                            reports.push(json!({
                                "kind": r.kind, "id": r.id, "bytes": r.bytes, "usages": usages,
                            }));
                            let hidden = usages.len().saturating_sub(6);
                            usages.truncate(6);
                            if hidden > 0 {
                                usages.push(format!("and {hidden} more"));
                            }
                            line(
                                &mut out,
                                "Report",
                                format!(
                                    "{} · ID {:02X} · {} bytes · {}",
                                    r.kind,
                                    r.id,
                                    r.bytes,
                                    usages.join(" ")
                                ),
                            );
                        }
                        data["reports"] = reports.into();
                    }
                    Err(e) => line(&mut out, "Reports", format!("FAILED · {e}")),
                }
                line(
                    &mut out,
                    if cfg!(windows) { "Rebuilt" } else { "Raw" },
                    format!("report descriptor, {} bytes", bytes.len()),
                );
                if plain(bytes) {
                    for row in bytes.chunks(32) {
                        line(&mut out, "", hex(row));
                    }
                    data["descriptor"] = hex(bytes).into();
                    data["descriptor_exact"] = (!cfg!(windows)).into();
                } else {
                    line(
                        &mut out,
                        "",
                        "left out, because it is not in the usual form",
                    );
                }
            }
        }
        collections.push(data);
    }
    if hid.is_empty() {
        line(&mut out, "HID", "no collection found");
    }

    out.push('\n');
    let name = match &label {
        Label::Factory(name) => Some(name.as_str()),
        Label::Renamable(name) => *name,
        Label::None => None,
    };
    let controls = control_interfaces(&hid);
    let (matches, alike) = closest(name, &controls);
    for m in &matches {
        line(
            &mut out,
            "Looks like",
            format!(
                "{} · {} · {}",
                m.product.name,
                m.product.connection_id(),
                m.reasons.join(", ")
            ),
        );
    }
    if matches.is_empty() {
        line(&mut out, "Looks like", "no known model by name");
    }
    line(
        &mut out,
        "Protocol",
        if let Some(i) = controls.first() {
            format!(
                "has Razer's usual 90-byte control report on interface {i}, like {alike} known connections"
            )
        } else {
            "no usual 90-byte control report found".into()
        },
    );
    let others: Vec<_> = siblings.iter().filter(|&&id| id != pid).collect();
    for &&id in &others {
        let receiver = crate::pairing::RECEIVERS.iter().any(|r| r.0 == id);
        line(
            &mut out,
            "Next to it",
            format!(
                "{}{}",
                super::title(id),
                if receiver { " · receiver" } else { "" }
            ),
        );
    }
    let data = json!({
        "kind": "unknown",
        "vid": format!("{vid:04X}"),
        "pid": format!("{pid:04X}"),
        "bus": bus.name(),
        "release": release.map(|r| format!("{r:04X}")),
        "product": match &label { Label::Factory(name) => Some(name.as_str()), _ => None },
        "product_renamable": matches!(label, Label::Renamable(_)),
        "usb_class": usb.map(|u| hex(&u.class)),
        "speed": usb.and_then(|u| u.speed.clone()),
        "interfaces": usb.map(|u| u.interfaces.iter().map(|i| json!({
            "number": i.number, "class": hex(&i.class),
        })).collect::<Vec<_>>()),
        "collections": collections,
        "control_interfaces": controls,
        "closest": matches.iter().map(|m| json!({
            "pid": format!("{:04X}", m.product.pid),
            "name": m.product.name,
            "family": m.product.family,
            "reasons": m.reasons,
        })).collect::<Vec<_>>(),
        "siblings": others.iter().map(|id| format!("{id:04X}")).collect::<Vec<_>>(),
    });
    (out, data)
}

#[cfg(test)]
mod tests {
    use super::super::{Identity, tests::nobody};
    use super::*;

    /// A keyboard-like boot report and Razer's 90-byte feature report.
    const CONTROL: [u8; 34] = [
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x06, 0x00, 0xff, 0x09, 0x02, 0x15, 0x00, 0x25, 0x01,
        0x75, 0x08, 0x95, 0x5a, 0xb1, 0x01, 0x85, 0x05, 0x09, 0x30, 0x75, 0x01, 0x95, 0x0c, 0x81,
        0x02, 0xc0, 0x64, 0x00,
    ];
    fn hid(product: &str, bus: Bus) -> Hid {
        Hid {
            vid: 0x1532,
            pid: 0xfffe,
            interface: 3,
            usage: (1, 2),
            bus,
            release: Some(0x0200),
            product: Some(product.into()),
            open: Some(Ok("read and write".into())),
            descriptor: Ok(CONTROL.into()),
        }
    }
    fn text(capture: &Capture) -> (String, Value) {
        describe(
            0xfffe,
            capture,
            &[0xfffe, 0x2d7, crate::pairing::DOCK_PRO].into(),
            &Clean(nobody(), &[]),
        )
    }
    #[test]
    fn descriptors_give_report_ids_and_lengths() {
        let p = parse(&CONTROL).unwrap();
        assert_eq!(p.tops, [(1, 2)]);
        let found: Vec<_> = p
            .reports
            .iter()
            .map(|r| (r.kind, r.id, r.bytes, r.usages.clone()))
            .collect();
        assert_eq!(
            found,
            [
                ("feature", 0, 90, [(0xff00, 2)].into()),
                ("input", 5, 2, [(0xff00, 0x30)].into())
            ]
        );
        // Broken input never panics.
        for n in 0..CONTROL.len() {
            let _ = parse(&CONTROL[..n]);
        }
        assert!(parse(&[0x06, 0]).is_err());
        assert!(parse(&[0xfe]).is_err());
        assert!(
            parse(&[
                0xb4, 0xc0, 0x77, 255, 255, 255, 255, 0x97, 255, 255, 255, 255, 0x81, 0
            ])
            .is_ok()
        );
    }
    #[test]
    fn an_unknown_keyboard_is_described_and_matched_with_reasons() {
        let mut locked = hid("Razer BlackWidow V9 Tenkeyless", Bus::Usb);
        locked.interface = 0;
        locked.usage = (0x59, 1);
        locked.open = Some(Err("Access is denied. (os error 5)".into()));
        locked.descriptor = Err("Access is denied.".into());
        let capture = Capture {
            hid: vec![hid("Razer BlackWidow V9 Tenkeyless", Bus::Usb), locked],
            usb: vec![Usb {
                pid: 0xfffe,
                release: 0x0200,
                speed: Some("Full".into()),
                product: Some("Razer BlackWidow V9 Tenkeyless".into()),
                interfaces: vec![Interface {
                    number: 4,
                    class: [0xff, 0, 0],
                }],
                ..Default::default()
            }],
            errors: vec![],
        };
        let (out, data) = text(&capture);
        println!("{out}\n{data}");
        for expected in [
            "Release       0200",
            "Product       Razer BlackWidow V9 Tenkeyless",
            "4 · FF/00/00 vendor",
            "interface 3 · usage 0001:0002",
            "feature · ID 00 · 90 bytes · FF00:0002",
            "input · ID 05 · 2 bytes",
            "FAILED · Access is denied. (os error 5)",
            "Windows LampArray",
            "the names share blackwidow",
            "the same 90-byte control report on interface 3",
            "control report on interface 3, like",
            " · receiver",
        ] {
            assert!(out.contains(expected), "{expected}\n{out}");
        }
        assert_eq!(data["pid"], "FFFE");
        assert_eq!(data["collections"][0]["descriptor"], hex(&CONTROL));
        assert_eq!(data["collections"][0]["reports"][0]["bytes"], 90);
        assert_eq!(data["collections"][1]["opens"], false);
        assert_eq!(data["control_interfaces"], json!([3]));
        assert!(
            data["closest"][0]["name"]
                .as_str()
                .unwrap()
                .contains("BlackWidow")
        );
    }
    #[test]
    fn renamed_bluetooth_devices_and_odd_labels_stay_private() {
        for (name, bus) in [
            ("Zelda's secret board", Bus::Bluetooth),
            ("Zelda's BlackWidow V3 Mini HyperSpeed", Bus::Bluetooth),
            ("Zelda secret", Bus::Unknown),
            ("Razer Zelda 1234567890", Bus::Usb),
            ("Razer Zelda AB12345", Bus::Usb),
            ("Razer Zelda SN 12", Bus::Usb),
        ] {
            let (out, data) = text(&Capture {
                hid: vec![hid(name, bus)],
                ..Default::default()
            });
            let all = format!("{out}{data}");
            assert!(!all.contains("Zelda") && !all.contains("secret"), "{all}");
            assert!(data["product"].is_null());
        }
        let me = Clean(Identity::new(None, vec!["Zelda".into()]), &[]);
        let capture = Capture {
            hid: vec![hid("Zelda Board", Bus::Usb)],
            ..Default::default()
        };
        let (out, data) = describe(0xfffe, &capture, &BTreeSet::new(), &me);
        assert!(!format!("{out}{data}").contains("Zelda"));
    }
    #[test]
    fn descriptors_with_free_text_are_left_out() {
        let mut odd = hid("Razer BlackWidow V9", Bus::Usb);
        let mut bytes = CONTROL.to_vec();
        bytes.extend([0xfe, 7, 0xf0]);
        bytes.extend(b"AB12345");
        odd.descriptor = Ok(bytes);
        let (out, data) = text(&Capture {
            hid: vec![odd],
            ..Default::default()
        });
        assert!(
            out.contains("left out") && out.contains("90 bytes"),
            "{out}"
        );
        assert!(!format!("{out}{data}").contains("4142"));
        assert!(data["collections"][0]["descriptor"].is_null());
    }
    #[test]
    fn older_bluetooth_devices_keep_their_own_vendor() {
        let mut old = hid("Someone's", Bus::Bluetooth);
        old.vid = 0x068e;
        let (out, data) = text(&Capture {
            hid: vec![old],
            ..Default::default()
        });
        assert!(out.contains("068E:FFFE"), "{out}");
        assert_eq!(data["vid"], "068E");
    }
    #[test]
    fn a_shape_without_a_name_does_not_pick_a_model() {
        let (out, data) = text(&Capture {
            hid: vec![Hid {
                product: None,
                ..hid("", Bus::Usb)
            }],
            ..Default::default()
        });
        assert!(out.contains("no known model by name"), "{out}");
        assert_eq!(data["closest"], json!([]));
        assert!(
            closest(Some("Wireless Gaming Mouse"), &BTreeSet::new())
                .0
                .is_empty()
        );
    }
    #[test]
    fn a_stuck_list_keeps_what_it_found() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Found::Hid(hid("", Bus::Usb))).unwrap();
        let mut c = Capture::default();
        c.collect(&rx, Instant::now() + Duration::from_millis(50), &mut |_| {});
        drop(tx);
        assert_eq!(c.unknown(), [0xfffe].into());
        assert!(c.errors[0].contains("not complete"));
        assert!(Capture::read(None, &mut |_| {}).hid.is_empty());
    }
}
