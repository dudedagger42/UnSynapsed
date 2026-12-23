//! Product-specific 1 kHz polling, profile polling and high-speed switching.
//! All updates use the same verified handle and, where applicable, onboard slot.
use super::{Control, Link, PRODUCTS, Product, Session, Value, onboard, settled_value};
use crate::model::{DOCK, MOUSE};
use crate::pairing::HYPERPOLLING;
use anyhow::{Context, Result, bail, ensure};

#[cfg(windows)]
pub mod delivery;
pub mod diagnostic;

/// Keep the verified GET form with the reading. Changing a setting must
/// never switch to a different selector if a reply is missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Query {
    Standard,
    ShortLive,
    LongLive,
    Both {
        slot: u8,
        saved: u16,
        receiver: Option<(u16, bool)>,
        live_size: u8,
    },
    Profile {
        slot: u8,
        receiver: Option<(u16, bool)>,
    },
}

impl Query {
    fn wire(self, link: &Link) -> Result<Self> {
        let Self::Both {
            receiver,
            live_size,
            ..
        } = self
        else {
            return Ok(self);
        };
        ensure!(
            receiver == link.io.paired_receiver(),
            "Polling receiver changed. Read controls again"
        );
        [Self::Standard, Self::LongLive, Self::ShortLive]
            .into_iter()
            .find(|q| q.size(link, 0).ok() == Some(live_size))
            .context("Polling query changed. Read controls again")
    }

    pub(super) fn size(self, link: &Link, slot: u8) -> Result<u8> {
        let receiver = link.io.paired_receiver();
        match self {
            Self::Both { .. } => self.wire(link)?.size(link, slot),
            Self::Standard if slot == 0 && receiver.is_none() => Ok(request_size(link.pid)),
            Self::Standard => Ok(2),
            Self::ShortLive if receiver == Some((HYPERPOLLING, false)) => {
                Ok(if slot == 0 { 1 } else { 2 })
            }
            Self::LongLive
                if receiver.is_none()
                    && direct_profile(link.pid)
                    && request_size(link.pid) == 1 =>
            {
                Ok(2)
            }
            Self::Profile {
                receiver: bound, ..
            } if receiver == bound => {
                ensure!(slot != 0, "No live polling reading for this mouse");
                Ok(2)
            }
            _ => bail!("Polling receiver changed. Read controls again"),
        }
    }
}

impl Control {
    // Keep the independent profile read with this discovery. A temporary
    // fullscreen rate must never masquerade as the desktop preference.
    pub fn saved_polling(self) -> Option<(u8, u16)> {
        match self {
            Self::FastPolling {
                query: Query::Both { slot, saved, .. },
                ..
            } => Some((slot, saved)),
            _ => None,
        }
    }

    pub(super) fn observe_polling(self, link: &mut Link) -> Result<Self> {
        let Self::FastPolling {
            tx,
            max,
            store_tx: Some(store),
            query,
        } = self
        else {
            return Ok(self);
        };
        if self.profile_polling_slot().is_some() || self.saved_polling().is_some() {
            return Ok(self);
        }
        let receiver = link.io.paired_receiver();
        let live_size = query.size(link, 0)?;
        let slot = self.edit_slot(link)?;
        let Value::Polling(saved) = self.read_at(link, slot)? else {
            bail!("Invalid stored rate");
        };
        ensure!(
            slot != 0 && self.edit_slot(link)? == slot && link.io.paired_receiver() == receiver,
            "Polling profile changed. Read controls again"
        );
        Ok(Self::FastPolling {
            tx,
            max,
            store_tx: Some(store),
            query: Query::Both {
                slot,
                saved,
                receiver,
                live_size,
            },
        })
    }

    pub fn profile_polling_slot(self) -> Option<u8> {
        match self {
            Self::FastPolling {
                query: Query::Profile { slot, .. },
                ..
            } => Some(slot),
            _ => None,
        }
    }

    pub(super) fn set_fast(self, link: &mut Link, slot: u8, hz: u16) -> Result<()> {
        let Self::FastPolling {
            tx,
            store_tx,
            query,
            ..
        } = self
        else {
            bail!("Expected a high-speed polling control")
        };
        query.size(link, slot)?;
        ensure!(
            self.rates_for(link.pid).contains(&hz) && fits_link(link, hz),
            "This receiver cannot use {hz} Hz"
        );
        let tx = if slot == 0 {
            tx
        } else {
            store_tx.unwrap_or(tx)
        };
        let ack = link.request(tx, 0, 0x40, 2, &[slot, (8000 / hz) as u8]);
        check_ack(ack, slot, || self.read_at(link, slot))
    }
}

/// A lost acknowledgement may follow a successful SET. Observe that
/// same selector once and stop. Never continue to storage or rollback.
pub(super) fn check_ack(
    ack: Result<Vec<u8>>,
    slot: u8,
    read: impl FnOnce() -> Result<Value>,
) -> Result<()> {
    if let Err(error) = ack {
        let source = if slot == 0 {
            "live rate".to_owned()
        } else {
            format!("rate in profile {slot}")
        };
        return Err(error.context(match read() {
            Ok(Value::Polling(actual)) => {
                format!("Polling change unconfirmed. The {source} now reads {actual} Hz")
            }
            _ => format!("Polling change unconfirmed. Could not read the {source}"),
        }));
    }
    Ok(())
}

// Synapse's highSpeedPollingRate feature is conditional on the *master*
// receiver. Its UMA, ZIA and ZIA_REFRESH routes use 00:C0/40. HyperFlux
// is a dual-link master but uses the ordinary mouse polling commands.
// Keys here are the dongle IDs in the pairing inventory. Values come from
// each mouse's POLLING_RATE_8K_FW_VERSION and HYPER_POLLING_RATE tables.
fn mouse_rates(pid: u16) -> Option<(u16, [u8; 4])> {
    Some(match pid {
        0xa6 | 0xab | 0xb0 | 0xb7 => (4000, [2, 0, 2, 0]),
        0xb8 => (4000, [2, 0, 1, 0]),
        0xc1 => (4000, [1, 10, 5, 0]),
        0xcd | 0xd7 => (4000, [1, 0, 4, 0]),
        0xc5 | 0xdb | 0xb00b => (4000, [1, 0, 0, 0]),
        0xdf => (1000, [0, 0, 0, 0]),
        0xbf | 0xe3 | 0xea | 0xb005 | 0xb007 => (8000, [0; 4]),
        _ => return None,
    })
}

// These mouse receivers have isDongleHyperpollingDevice enabled in
// products 158, 192 and 194. Their high-speed list starts at a 4 kHz cap.
// 00C3 is the factory HyperPolling edition, distinct from 00B7 via 00B3.
fn bundled_threshold(pid: u16) -> Option<[u8; 4]> {
    match pid {
        0x9f => Some([1, 3, 1, 0]),
        0xc1 => Some([1, 10, 5, 0]),
        0xc3 => Some([2, 0, 0, 0]),
        _ => None,
    }
}

pub(crate) fn mouse_firmware(link: &mut Link) -> Option<[u8; 4]> {
    let version: [u8; 4] = link.request(MOUSE, 0, 0x87, 4, &[]).ok()?.try_into().ok()?;
    (version != [0; 4] && version != [255; 4]).then_some(version)
}

pub fn paired_mouse(
    pid: u16,
    receiver: u16,
    shared: bool,
    firmware: Option<[u8; 4]>,
) -> Option<Control> {
    if !matches!(
        receiver,
        crate::pairing::DOCK_PRO | crate::pairing::HYPERPOLLING | DOCK
    ) || !crate::pairing::supports(receiver, pid)
    {
        return None;
    }
    let (base, required) = mouse_rates(pid)?;
    let max = if shared {
        1000
    } else if firmware.is_some_and(|v| v != [255; 4] && v != [0; 4] && v >= required) {
        8000
    } else {
        base
    };
    Some(Control::FastPolling {
        tx: MOUSE,
        max,
        store_tx: Some(MOUSE),
        query: Query::Standard,
    })
}

// Synapse 182/mw/6259.ec5b9efcd6f165af8d73.js uses 00:C0 with two
// bytes. Its profile query defaults to slot 1 and also addresses OBM
// slots individually. OpenRazer uses a one-byte live GET on 00B3
// (razermouse_driver.c, razer_chroma_misc_get_polling_rate2).
// Both GET forms must still return the selector and a valid divisor.
fn probe_mouse(link: &mut Link, fast: Control) -> Option<Control> {
    let Control::FastPolling {
        tx, max, store_tx, ..
    } = fast
    else {
        return None;
    };
    let with = |query| Control::FastPolling {
        tx,
        max,
        store_tx,
        query,
    };
    if fast.read_at(link, 0).is_ok() {
        return Some(fast);
    }
    if link.io.paired_receiver() == Some((HYPERPOLLING, false)) {
        let short = with(Query::ShortLive);
        if short.read_at(link, 0).is_ok() {
            return Some(short);
        }
    }
    profile_reading(link, fast).map(|(control, _)| control)
}

fn profile_reading(link: &mut Link, mut fast: Control) -> Option<(Control, Value)> {
    let receiver = link.io.paired_receiver();
    let slot = onboard::active(link).ok()?;
    let value = fast.read_at(link, slot).ok()?;
    if onboard::active(link).ok()? != slot || link.io.paired_receiver() != receiver {
        return None;
    }
    let Control::FastPolling { query, .. } = &mut fast else {
        return None;
    };
    *query = Query::Profile { slot, receiver };
    Some((fast, value))
}

/// Only during discovery, after a failed direct live reading. A separate
/// successful stored GET authorizes editing that profile alone. Never
/// reinterpret a truncated response or switch selectors during a change.
pub(super) fn direct_fallback(link: &mut Link, mut control: Control) -> Option<(Control, Value)> {
    let Control::FastPolling {
        store_tx: Some(_),
        query,
        ..
    } = &mut control
    else {
        return None;
    };
    if *query != Query::Standard || link.io.paired_receiver().is_some() || !direct_profile(link.pid)
    {
        return None;
    }
    if request_size(link.pid) == 1 {
        *query = Query::LongLive;
        if let Ok(value) = control.read_at(link, 0) {
            return Some((control, value));
        }
    }
    profile_reading(link, control)
}

// Resolve on the already verified link, never by the child PID alone. The
// catalog entry still describes what the bundled receiver can do.
pub(super) fn for_link(link: &mut Link, mut control: Control) -> Control {
    if !matches!(
        control,
        Control::Polling(_) | Control::ProfilePolling(_) | Control::FastPolling { .. }
    ) {
        return control;
    }
    let Some((receiver, shared)) = link.io.paired_receiver() else {
        if let Control::FastPolling { max, .. } = &mut control
            && let Some(required) = bundled_threshold(link.pid)
            && mouse_firmware(link).is_none_or(|v| v < required)
        {
            *max = 4000;
        }
        return control;
    };
    let pid = link.pid;
    if let Some(fast) = paired_mouse(pid, receiver, shared, None) {
        let candidate = if shared || fast.rates_for(pid).contains(&8000) {
            fast
        } else {
            paired_mouse(pid, receiver, shared, mouse_firmware(link)).unwrap_or(fast)
        };
        // Some firmware only answers the ordinary query (see product
        // 45066). Keep that path only if neither high-speed selector works.
        let fallback = if matches!(control, Control::FastPolling { .. }) {
            candidate
        } else {
            control
        };
        return probe_mouse(link, candidate).unwrap_or(fallback);
    }
    // Models whose own receiver already supports high-speed polling use
    // isObm.yes.pollingRate when paired to a non-HyperPolling master.
    if receiver == 0xcf && matches!(pid, 0xbf | 0xc1 | 0xe3 | 0xb005 | 0xb007) {
        return Control::ProfilePolling(Profile {
            tx: MOUSE,
            fixed: pid != 0xe3,
            slot: None,
        });
    }
    control
}

/// A saved profile may have been created with a different receiver. This
/// check permits keeping its rate offline, never applying it to a live link.
pub fn saved_rate(pid: u16, hz: u16) -> bool {
    (mouse_rates(pid).is_some() || bundled_threshold(pid).is_some())
        && matches!(hz, 2000 | 4000 | 8000)
}

pub fn paired_diagnostic(pid: u16, control: Control) -> Option<String> {
    let source = match control {
        Control::FastPolling {
            query: Query::Both { slot, saved, .. },
            ..
        } => format!("high-speed live, profile {slot} saved rate {saved} Hz"),
        Control::FastPolling {
            query: Query::Profile { slot, .. },
            ..
        } => format!("high-speed profile {slot}, live rate unavailable"),
        Control::FastPolling {
            query: Query::ShortLive,
            ..
        } => "high-speed live, one-byte query".into(),
        Control::FastPolling { .. } => "high-speed live".into(),
        Control::ProfilePolling(p) => format!("standard profile {}", p.slot?),
        Control::Polling(_) => "standard live".into(),
        _ => return None,
    };
    let rates = control
        .rates_for(pid)
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "Polling source  {source}\nPolling choices  {rates} Hz"
    ))
}

/// Describe the verified mouse connection. Keep a profile-only reading
/// visibly distinct from a live polling measurement.
pub fn mouse_hint(
    pid: u16,
    via: Option<u16>,
    shared_dock: bool,
    control: Control,
) -> Option<String> {
    let reason = mouse_limit_hint(pid, via, shared_dock, control);
    if let Some((slot, saved)) = control.saved_polling() {
        let mut hint = format!("Slot {slot} saved rate {saved} Hz.");
        if let Some(reason) = reason {
            hint.push(' ');
            hint.push_str(&reason);
        }
        return Some(hint);
    }
    let Some(slot) = control.profile_polling_slot() else {
        return reason;
    };
    let mut hint = format!("Editing onboard profile {slot} only. Live polling rate unavailable.");
    if let Some(reason) = reason {
        hint.push(' ');
        hint.push_str(&reason);
    }
    Some(hint)
}

fn mouse_limit_hint(
    pid: u16,
    via: Option<u16>,
    shared_dock: bool,
    control: Control,
) -> Option<String> {
    if via == Some(DOCK) && shared_dock && mouse_rates(pid).is_some() {
        return Some("Up to 1,000 Hz while two devices are paired to the dock.".into());
    }
    if !matches!(control, Control::FastPolling { .. }) {
        mouse_rates(pid)?;
        let note = match via {
            Some(receiver) if paired_mouse(pid, receiver, false, None).is_some() => {
                "The receiver only confirmed standard polling. Wake the mouse and read the controls again."
            }
            Some(0xcf) => "HyperFlux supports up to 1,000 Hz on this connection.",
            None => {
                "The bundled receiver supports up to 1,000 Hz. Use HyperPolling for higher rates."
            }
            _ => return None,
        };
        return Some(note.into());
    }
    if control.rates_for(pid).contains(&8000) {
        return None;
    }
    let [a, b, c, d] = if via.is_some() {
        let (base, required) = mouse_rates(pid)?;
        if base == 1000 {
            return Some("Read the mouse firmware to check for higher polling rates.".into());
        }
        required
    } else {
        bundled_threshold(pid)?
    };
    Some(format!(
        "8,000 Hz requires mouse firmware {a}.{b}.{c}.{d} or later. Refresh after updating."
    ))
}

/// On these wireless keyboards the bundled radio has a different cap
/// from a keyboard paired by itself to an 8 kHz multi-device dock.
pub fn limit(pid: u16, via: Option<u16>, shared_dock: bool) -> u16 {
    if shared_dock && (pid == DOCK || via == Some(DOCK))
        || matches!(pid, 0x2c9 | 0x2d2 | 0x2d5) && via != Some(DOCK)
        || via == Some(0xcf) && mouse_rates(pid).is_some()
    {
        1000
    } else {
        u16::MAX
    }
}
pub(super) fn fits_link(l: &mut Link, rate: u16) -> bool {
    let radio = l.io.paired_receiver();
    if rate == 8000
        && radio.is_none()
        && let Some(required) = bundled_threshold(l.pid)
    {
        return mouse_firmware(l).is_some_and(|v| v >= required);
    }
    rate <= limit(l.pid, radio.map(|s| s.0), radio.is_some_and(|s| s.1))
}

pub(crate) fn request_size(pid: u16) -> u8 {
    // OpenRazer razermouse_driver.c uses get_polling_rate2 (one byte)
    // for live GETs on these exact mouse IDs. Synapse's two-byte query
    // applies to all stored selectors and newer direct connections.
    match pid {
        0x91 | 0x9e | 0x9f | 0xb2 | 0xbe | 0xbf | 0xc1 | 0xc3 | 0xe5 | 0xe6 => 1,
        _ => 2,
    }
}

// Synapse mouse modules 158/mw/6259, 192 and 194/mw/6120,
// 226/mw/7846.ae8d7fabde5fd1d432b8.js (Basilisk V4 Pro) and peers use
// getUSBHighSpeedPollingRate(profileId) with [2, 00, C0]. Synapse Web
// products/226/static/js/main.037e737e.js also reads and sets the current
// profile ID independently of live selector zero. Only allow
// profile discovery where highSpeedPollingRate is enabled on this link.
// 009E enables it on wireless 009F only. Keep its wired 1 kHz live path.
fn direct_profile(pid: u16) -> bool {
    matches!(
        pid,
        0x91 | 0x9f
            | 0xb2
            | 0xbe
            | 0xbf
            | 0xc1
            | 0xc3
            | 0xdd
            | 0xe2
            | 0xe3
            | 0xe5
            | 0xe6
            | 0xeb
            | 0xef
            | 0xf0
            | 0xb005
            | 0xb007
    )
}
pub(super) fn profile_keyboard(pid: u16) -> bool {
    // Products/739/mw/6737.fe9240b08e955150d996.js uses selector 1
    // even though the keyboard has no general profile memory.
    (onboard::actuation::fixed(pid)
        || onboard::spec(pid).is_some_and(|s| s.feature("highSpeedPollingRate")))
        && PRODUCTS
            .get(&pid)
            .is_some_and(|p| matches!(p.family, "Keyboard" | "Keypad"))
}

/// Synapse checks isObm.yes.pollingRate after checking HyperPolling. It
/// addresses profile polling via 00:8e / 00:0e with a one-byte slot and
/// 1 kHz divisor. The captured mouse protocols have either one fixed profile
/// or a hardware profile switch. Bind the latter to the slot read at discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    tx: u8,
    fixed: bool,
    slot: Option<u8>,
}

impl Profile {
    pub(super) fn new(model: u16, tx: u8) -> Result<Self> {
        let fixed = match (model, tx) {
            (0x75, 0) | (0x2b3, 0x1f) => false,
            (0x70 | 0x73 | 0x7c | 0x84, 0x3f) => false,
            (
                0x85 | 0x8d | 0x8f | 0x99 | 0xa7 | 0xaa | 0xaf | 0xcb | 0xcc | 0xd6 | 0xda | 0xb00a,
                0x1f,
            ) => false,
            (0x9a | 0xb4 | 0xb6 | 0xb8 | 0xc0 | 0xc2 | 0xc4 | 0xeb, 0x1f) => true,
            _ => bail!("Unknown profile polling address"),
        };
        Ok(Self {
            tx,
            fixed,
            slot: fixed.then_some(1),
        })
    }

    fn active(self, link: &mut Link) -> Result<u8> {
        if self.fixed {
            return Ok(1);
        }
        match link.request(self.tx, 5, 0x84, 1, &[])?.as_slice() {
            &[slot @ 1..=5] => Ok(slot),
            _ => bail!("Invalid active profile"),
        }
    }

    pub(super) fn bind(self, link: &mut Link) -> Result<Self> {
        Ok(Self {
            slot: Some(self.active(link)?),
            ..self
        })
    }

    fn verified_slot(self, link: &mut Link) -> Result<u8> {
        let slot = self.slot.context("Read the active polling profile first")?;
        ensure!(
            slot == self.active(link)?,
            "Active profile changed. Read controls again"
        );
        Ok(slot)
    }

    pub(super) fn read(self, link: &mut Link) -> Result<Value> {
        let slot = self.verified_slot(link)?;
        self.read_slot(link, slot)
    }

    pub(super) fn read_slot(self, link: &mut Link, slot: u8) -> Result<Value> {
        ensure!(
            (1..=5).contains(&slot) && (!self.fixed || slot == 1),
            "Invalid polling profile"
        );
        let [echo, divisor] = link.request(self.tx, 0, 0x8e, 2, &[slot])?[..] else {
            bail!("Invalid profile polling response");
        };
        ensure!(echo == slot, "Unexpected polling profile");
        decode(link.pid, Control::ProfilePolling(self), divisor)
    }

    pub(super) fn write(self, link: &mut Link, hz: u16) -> Result<()> {
        let slot = self.verified_slot(link)?;
        self.write_slot(link, slot, hz)
    }

    pub(super) fn write_slot(self, link: &mut Link, slot: u8, hz: u16) -> Result<()> {
        ensure!(
            (1..=5).contains(&slot) && (!self.fixed || slot == 1),
            "Invalid polling profile"
        );
        ensure!(
            Control::ProfilePolling(self)
                .rates_for(link.pid)
                .contains(&hz),
            "Unsupported polling rate"
        );
        let ack = link.request(self.tx, 0, 0x0e, 2, &[slot, (1000 / hz) as u8]);
        check_ack(ack, slot, || self.read_slot(link, slot))
    }
}

// High-speed mice expose a temporary rate
// (selector zero) and a stored rate per slot. Check both independently.
pub(super) fn change_live_and_stored(
    l: &mut Link,
    control: Control,
    slot: u8,
    old: Value,
    hz: u16,
) -> Result<()> {
    let new = Value::Polling(hz);
    let saved = control
        .read_at(l, slot)
        .context("Cannot verify the saved polling rate")?;
    ensure!(
        control.edit_slot(l)? == slot,
        "Profile changed. Read controls again"
    );
    if let Some((id, previous)) = control.saved_polling() {
        ensure!(
            slot == id && saved == Value::Polling(previous),
            "Saved polling rate changed. Read controls again"
        );
    }
    if old != new {
        control.set_fast(l, 0, hz)?;
        ensure!(
            settled_value(old, || control.read(l))? == new,
            "Live rate did not change. Storage was skipped"
        );
    } else {
        ensure!(
            control.read(l)? == old,
            "Receiver rate changed. Read controls again"
        );
    }
    let current = control.read_at(l, slot)?;
    ensure!(
        control.edit_slot(l)? == slot,
        "Profile changed. Polling rate was not stored"
    );
    if current == new {
        return Ok(());
    }
    ensure!(
        current == saved,
        "Live rate changed. The saved rate changed separately and was left alone"
    );
    control
        .set_fast(l, slot, hz)
        .context("Live rate changed. Could not confirm the saved rate")?;
    let confirmed = settled_value(saved, || control.read_at(l, slot))?;
    ensure!(
        control.edit_slot(l)? == slot,
        "Profile changed. Read controls again"
    );
    if confirmed == new {
        return Ok(());
    }
    // Restore only our own live change on a confirmed ignored save.
    // Never retry an ambiguous write.
    if old != new
        && confirmed == saved
        && let Value::Polling(original) = old
        && control.rates_for(l.pid).contains(&original)
        && fits_link(l, original)
        && control.read(l)? == new
        && control.edit_slot(l)? == slot
    {
        control.set_fast(l, 0, original)?;
        ensure!(
            settled_value(new, || control.read(l))? == old,
            "Could not verify the restored polling rate"
        );
        bail!("The mouse did not save the polling rate. The previous live rate was restored");
    }
    bail!("Live rate changed. The saved polling rate was not confirmed")
}

pub(super) fn decode(pid: u16, control: Control, divisor: u8) -> Result<Value> {
    ensure!(matches!(divisor, 1 | 2 | 4 | 8), "Invalid polling divisor");
    let rate = 1000 / u16::from(divisor);
    ensure!(
        control.rates_for(pid).contains(&rate),
        "Unsupported polling rate"
    );
    Ok(Value::Polling(rate))
}

impl Product {
    pub fn switching(&self) -> bool {
        self.controls
            .iter()
            .any(|c| matches!(c, Control::FastPolling { .. }))
            || (self
                .controls
                .iter()
                .any(|c| matches!(c, Control::Polling(_) | Control::ProfilePolling(_)))
                && crate::panels::for_tab(self.model, "Performance")
                    .iter()
                    .flat_map(|panel| &panel.fields)
                    .any(|f| f.label == "Smart Polling Rate Switcher"))
    }
}

pub fn preference(pid: u16) -> String {
    crate::product::preference_key(
        "Performance",
        "Polling Rate",
        &format!("Full-Screen Polling Rate ({pid:04X})"),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Rule {
    pub pid: u16,
    pub desktop: u16,
    pub fullscreen: u16,
}

pub struct Switcher {
    pub rule: Rule,
    control: Control,
    receiver: Option<(u16, bool)>,
    current: u16,
    slot: Option<u8>,
}

impl Switcher {
    fn check_link(&self, link: &Link) -> Result<()> {
        ensure!(
            link.pid == self.rule.pid && link.io.paired_receiver() == self.receiver,
            "Polling connection changed. Read controls again"
        );
        Ok(())
    }

    fn live(&self, link: &mut Link) -> Result<Value> {
        // On a keyboard the editor reads a stored selector. Smart Polling
        // only overrides selector zero, including when a slot resumes.
        let value = if matches!(self.control, Control::FastPolling { .. }) {
            self.control.read_at(link, 0)?
        } else {
            self.control.read(link)?
        };
        self.check_link(link)?;
        Ok(value)
    }

    pub fn start(session: &mut Session, rule: Rule) -> Result<Self> {
        let (link, readings) = session.0.as_mut().context("Read controls first")?;
        let model = PRODUCTS.get(&rule.pid).context("Unknown product")?;
        let initial = Value::Polling(rule.desktop);
        ensure!(
            !model.dedicated() && link.pid == rule.pid && model.switching(),
            "Automatic polling is unavailable"
        );
        let control = readings
            .iter()
            .find_map(|&(control, value)| {
                (value == initial && control.rates_for(rule.pid).contains(&rule.desktop))
                    .then_some(control)
            })
            .context("Read this device's polling rate first")?;
        ensure!(
            control.profile_polling_slot().is_none(),
            "Switching requires a verified live polling rate"
        );
        // Direct discovery can verify a two-byte GET in place of the
        // catalog's one-byte GET. Compare the catalog form only here.
        // All live checks and transitions must keep the verified length.
        let mut catalog_form = control;
        if let Control::FastPolling { query, .. } = &mut catalog_form {
            *query = query.wire(link)?;
        }
        if let Control::FastPolling { query, .. } = &mut catalog_form
            && *query == Query::LongLive
        {
            query.size(link, 0)?;
            *query = Query::Standard;
        }
        ensure!(
            model.controls.iter().any(|&c| {
                let expected = for_link(link, c);
                expected == catalog_form
                    || matches!((expected, control),
                        (Control::ProfilePolling(a), Control::ProfilePolling(b))
                        if a.tx == b.tx && a.fixed == b.fixed)
            }),
            "Read this device's polling rate first"
        );
        ensure!(
            control.rates_for(rule.pid).contains(&rule.fullscreen)
                && fits_link(link, rule.fullscreen)
                && fits_link(link, rule.desktop)
                && rule.fullscreen != rule.desktop,
            "Choose a different supported full-screen rate"
        );
        ensure!(
            control.read(link)? == initial,
            "Rate changed. Read controls again"
        );
        if matches!(control, Control::FastPolling { .. }) && profile_keyboard(link.pid) {
            ensure!(
                control.read_at(link, 0)? == initial,
                "The live polling rate differs from the selected profile"
            );
        }
        onboard::guard(link, session.2)?;
        Ok(Self {
            rule,
            control,
            receiver: link.io.paired_receiver(),
            current: rule.desktop,
            slot: session.2,
        })
    }

    /// Returns a rate only if we changed it. On any mismatch the caller
    /// disarms the rule instead of overwriting an outside change or retrying.
    pub fn update(
        &mut self,
        session: &mut Session,
        fullscreen: Option<bool>,
    ) -> Result<Option<u16>> {
        // Focus can briefly disappear during Alt+Tab or on the desktop.
        // Fall back to the desktop rate and keep the rule armed.
        let target = if fullscreen == Some(true) {
            self.rule.fullscreen
        } else {
            self.rule.desktop
        };
        let (link, _) = session.0.as_mut().context("Device no longer open")?;
        self.check_link(link)?;
        ensure!(self.slot == session.2, "Polling profile changed");
        if target == self.current {
            return Ok(None);
        }
        if let Control::FastPolling { .. } = self.control {
            // Use only the live selector for HyperPolling.
            let previous = Value::Polling(self.current);
            ensure!(
                self.live(link)? == previous,
                "Polling rate was changed by another controller"
            );
            onboard::guard(link, self.slot)?;
            self.check_link(link)?;
            self.control.set_fast(link, 0, target)?;
            ensure!(
                settled_value(previous, || self.live(link))? == Value::Polling(target),
                "Temporary polling change was not confirmed"
            );
        } else {
            onboard::guard(link, self.slot)?;
            self.check_link(link)?;
            self.control
                .change(link, Value::Polling(self.current), Value::Polling(target))?;
        }
        onboard::guard(link, self.slot)?;
        self.current = target;
        Ok(Some(target))
    }
}

/// A rule is approved for one connection and its current physical slot.
/// Pending rules on other slots may resume only after a fresh identity and
/// rate check. A changed profile with the same number is a different rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub rule: Rule,
    pub slot: u8,
    pub rate: Option<u16>,
}
pub struct Guarded {
    policy: Switcher,
    key: Option<(crate::model::Slot, bool)>,
    paused: bool,
}
impl Guarded {
    pub fn start(session: &mut Session, rule: Rule) -> Result<Self> {
        let policy = Switcher::start(session, rule)?;
        let key = Self::identity(session, policy.slot)?;
        Ok(Self {
            policy,
            key,
            paused: false,
        })
    }
    fn identity(
        session: &mut Session,
        slot: Option<u8>,
    ) -> Result<Option<(crate::model::Slot, bool)>> {
        let Some(slot) = slot else { return Ok(None) };
        let (link, _) = session.0.as_mut().context("Read controls again")?;
        Ok(Some(onboard::active_key(link, slot)?))
    }
    pub fn status(&self) -> Status {
        Status {
            rule: self.policy.rule,
            slot: self.policy.slot.unwrap_or(0),
            rate: (!self.paused).then_some(self.policy.current),
        }
    }
    pub fn step(&mut self, session: &mut Session, full: Option<bool>) -> Result<bool> {
        let before = self.status();
        let policy = &mut self.policy;
        let (link, _) = session.0.as_mut().context("Device no longer open")?;
        policy.check_link(link)?;
        if session.2 != policy.slot {
            self.paused = true;
            return Ok(before != self.status());
        }
        let target = if full == Some(true) {
            policy.rule.fullscreen
        } else {
            policy.rule.desktop
        };
        if self.paused || target != policy.current {
            ensure!(
                Self::identity(session, policy.slot)? == self.key,
                "The profile in this slot has changed"
            );
            if self.paused {
                let (link, _) = session.0.as_mut().context("Device no longer open")?;
                let Value::Polling(now) = policy.live(link)? else {
                    bail!("Polling rate not reported")
                };
                // A device may reload its saved desktop rate on return.
                ensure!(
                    now == policy.current || now == policy.rule.desktop,
                    "Another controller changed the polling rate"
                );
                policy.current = now;
                self.paused = false;
            }
            policy.update(session, full)?;
        }
        Ok(before != self.status())
    }
    pub fn finish(mut self, session: &mut Session) -> Result<()> {
        self.step(session, Some(false))?;
        ensure!(
            self.policy.current == self.policy.rule.desktop,
            "That slot is inactive. Check its rate when you return to it."
        );
        Ok(())
    }
}

impl Status {
    pub fn label(&self) -> String {
        let slot = if self.slot == 0 {
            String::new()
        } else {
            format!("Slot {} · ", self.slot)
        };
        let state = if let Some(rate) = self.rate {
            format!("{rate} Hz now")
        } else {
            "Paused".into()
        };
        format!(
            "{slot}{} / {} Hz · {state}",
            self.rule.desktop, self.rule.fullscreen
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Transport;
    use std::{cell::RefCell, rc::Rc};

    const BUNDLES: [(u16, [u8; 4], u8); 3] = [
        (0x9f, [1, 3, 1, 0], MOUSE),
        (0xc1, [1, 10, 5, 0], MOUSE),
        (0xc3, [2, 0, 0, 0], 0xff),
    ];

    #[derive(Default)]
    struct Device {
        slot: u8,
        identity: u8,
        divisor: u8,
        receiver: Option<(u16, bool)>,
        firmware: [u8; 4],
        firmware_on_live_write: Option<[u8; 4]>,
        bundled_store_tx: Option<u8>,
        fast: [u8; 6],
        short_live_only: bool,
        long_live_only: bool,
        wrong_selector: bool,
        truncated: bool,
        corrupt_profile_only: bool,
        missing_ack: Option<u8>,
        queries: Vec<(u8, u8)>,
        external_rate_on_live_write: Option<u8>,
        ignore_slot_write: bool,
        lag: bool,
        stale: Option<u8>,
        writes: Vec<(u8, u8)>,
    }
    struct Wire(Rc<RefCell<Device>>, [u8; 90]);
    impl Transport for Wire {
        fn paired_receiver(&self) -> Option<(u16, bool)> {
            self.0.borrow().receiver
        }
        fn send(&mut self, b: &[u8; 90]) -> Result<()> {
            let mut d = self.0.borrow_mut();
            self.1 = *b;
            let r = &mut self.1;
            r[0] = 2;
            match (r[6], r[7]) {
                (5, 0x84) => r[8] = d.slot,
                (0, 0x84) => r[8..10].fill(0),
                (15, 0x80) => r[0] = 5, // Some mice also query lighting zones during discovery.
                (5, 0x88) => {
                    assert_eq!(r[8], d.slot);
                    if r[10] == 0 {
                        r[13] = d.identity;
                        r[29] = b'A';
                    }
                }
                (0, 0x85) => r[8] = d.stale.take().unwrap_or(d.divisor),
                (0, 0x8e) => r[9] = d.stale.take().unwrap_or(d.divisor),
                (0, 0x87) => {
                    assert_eq!((r[1], r[5]), (MOUSE, 4));
                    r[8..12].copy_from_slice(&d.firmware);
                }
                (0, 0xc0 | 0x40) => {
                    let slot = usize::from(r[8]);
                    if r[7] == 0xc0 {
                        assert_eq!(r[1], MOUSE);
                        assert_eq!(r[9], 0);
                        assert!(matches!(r[5], 1 | 2));
                        d.queries.push((r[5], r[8]));
                        r[9] = d.stale.take().unwrap_or(d.fast[slot]);
                        if slot == 0 && d.short_live_only && r[5] != 1 {
                            r[0] = 5;
                        }
                        let corrupt = slot != 0 || !d.corrupt_profile_only;
                        if corrupt && d.wrong_selector {
                            r[8] ^= 1;
                        }
                        r[5] = if corrupt && d.truncated
                            || slot == 0 && d.long_live_only && r[5] == 1
                        {
                            1
                        } else {
                            2
                        };
                    } else {
                        let tx = if slot == 0 {
                            MOUSE
                        } else {
                            d.bundled_store_tx.unwrap_or(MOUSE)
                        };
                        assert_eq!(r[1], tx);
                        assert_eq!(r[5], 2);
                        d.writes.push((r[8], r[9]));
                        d.stale = d.lag.then_some(d.fast[slot]);
                        if slot == 0 || !d.ignore_slot_write {
                            d.fast[slot] = r[9];
                        }
                        if slot == 0
                            && let Some(other) = d.external_rate_on_live_write.take()
                        {
                            let selected = usize::from(d.slot);
                            d.fast[selected] = other;
                        }
                        if slot == 0
                            && let Some(firmware) = d.firmware_on_live_write.take()
                        {
                            d.firmware = firmware;
                        }
                    }
                }
                (0, 5) => {
                    assert_eq!(r[5], 1);
                    d.stale = d.lag.then_some(d.divisor);
                    d.divisor = r[8];
                    d.writes.push((0, r[8]));
                }
                (0, 14) => {
                    assert_eq!(r[8], d.slot);
                    d.stale = d.lag.then_some(d.divisor);
                    d.divisor = r[9];
                    d.writes.push((r[8], r[9]));
                }
                other => panic!("unexpected operation {other:?}"),
            }
            r[88] = r[2..88].iter().fold(0, |a, x| a ^ x);
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            let slot = if self.1[7] == 5 { 0 } else { self.1[8] };
            if matches!(self.1[7], 5 | 14 | 0x40) && self.0.borrow().missing_ack == Some(slot) {
                bail!("Lost polling acknowledgment");
            }
            Ok(self.1)
        }
    }
    fn control(pid: u16) -> Control {
        PRODUCTS[&pid]
            .controls
            .iter()
            .copied()
            .find(|c| !c.rates_for(pid).is_empty())
            .unwrap()
    }

    fn fixture(pid: u16, device: Device) -> (Link, Rc<RefCell<Device>>) {
        let d = Rc::new(RefCell::new(device));
        let link = Link {
            pid,
            io: Box::new(Wire(d.clone(), [0; 90])),
        };
        (link, d)
    }

    #[test]
    fn standard_live_and_wired_profile_polling_do_not_resend_on_lag_or_lost_ack() -> Result<()> {
        // 00AA is the wired Basilisk V3 Pro from #15. Its rate is on
        // the selected profile, not the wireless receiver's live selector.
        for (pid, slot) in [(0xa5, 0), (0xaa, 3)] {
            for lost in [false, true] {
                let (mut link, d) = fixture(
                    pid,
                    Device {
                        slot,
                        divisor: 1,
                        lag: !lost,
                        missing_ack: lost.then_some(slot),
                        ..Device::default()
                    },
                );
                let (control, old) = read_mouse(&mut link).unwrap();
                let source = paired_diagnostic(pid, control).unwrap();
                assert!(source.contains(if slot == 0 {
                    "standard live"
                } else {
                    "standard profile 3"
                }));
                let result = control.change(&mut link, old, Value::Polling(500));
                if lost {
                    assert!(result.unwrap_err().to_string().contains("now reads 500 Hz"));
                } else {
                    result?;
                }
                assert_eq!(d.borrow().writes, [(slot, 2)]);
                assert_eq!(control.read(&mut link)?, Value::Polling(500));
            }
        }
        Ok(())
    }

    #[test]
    fn polling_waits_only_for_valid_old_reports_without_stepping_the_rate() -> Result<()> {
        let pid = 0xb7;
        let (mut link, d) = fixture(
            pid,
            Device {
                slot: 1,
                receiver: Some((HYPERPOLLING, false)),
                firmware: [2, 0, 2, 0],
                fast: [64; 6],
                lag: true,
                ..Device::default()
            },
        );
        let fast = for_link(&mut link, control(pid));
        let old = fast.read(&mut link)?;
        assert_eq!(old, Value::Polling(125));
        fast.change(&mut link, old, Value::Polling(8000))?;
        assert_eq!(d.borrow().writes, [(0, 1), (1, 1)]);
        assert_eq!(d.borrow().fast[..2], [1, 1]);

        for second in [
            Ok(Value::Polling(500)),
            Err(anyhow::anyhow!("bad selector")),
        ] {
            let mut replies = [Ok(old), second, Ok(Value::Polling(8000))].into_iter();
            let result = settled_value(old, || replies.next().unwrap());
            assert!(!matches!(result, Ok(Value::Polling(8000))));
            assert_eq!(replies.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn deathadder_v3_pro_follows_the_verified_receiver_and_live_get_length() -> Result<()> {
        let pid = 0xb7;
        let ordinary = control(pid);
        for short in [false, true] {
            let (mut link, device) = fixture(
                pid,
                Device {
                    slot: 1,
                    receiver: Some((HYPERPOLLING, false)),
                    firmware: [2, 0, 2, 0],
                    short_live_only: short,
                    fast: [8; 6],
                    divisor: 1,
                    ..Default::default()
                },
            );
            let rows = super::super::read_controls_with(&PRODUCTS[&pid], &mut link, |c, l| {
                if c.rates_for(pid).is_empty() {
                    bail!("No simulated reading")
                }
                c.read(l)
            });
            let (fast, old) = rows
                .into_iter()
                .find(|(c, _)| c.label() == "Polling")
                .unwrap();
            let old = old.unwrap();
            assert_eq!(old, Value::Polling(1000));
            assert_eq!(fast.rates_for(pid), [125, 500, 1000, 2000, 4000, 8000]);
            assert_eq!(fast.profile_polling_slot(), None);
            assert_eq!(
                device.borrow().queries.last(),
                Some(&(if short { 1 } else { 2 }, 0))
            );
            assert!(device.borrow().writes.is_empty());
            fast.change(&mut link, old, Value::Polling(8000))?;
            assert_eq!(device.borrow().writes, [(0, 1), (1, 1)]);
            assert_eq!(device.borrow().fast[..2], [1, 1]);

            device.borrow_mut().firmware = [2, 0, 1, 255];
            let limited = for_link(&mut link, ordinary);
            assert_eq!(limited.rates_for(pid), [125, 500, 1000, 2000, 4000]);
            assert!(
                mouse_hint(pid, Some(HYPERPOLLING), false, limited)
                    .unwrap()
                    .contains("2.0.2.0")
            );
            device.borrow_mut().receiver = None;
            assert_eq!(for_link(&mut link, ordinary), ordinary);
            assert_eq!(ordinary.rates_for(pid), [125, 500, 1000]);
            assert_eq!(control(0xb6).rates_for(0xb6), [125, 500, 1000]);
            assert_eq!(ordinary.read(&mut link)?, old);
            assert!(
                ordinary
                    .change(&mut link, old, Value::Polling(2000))
                    .is_err()
            );
            assert_eq!(device.borrow().writes.len(), 2);
        }
        Ok(())
    }

    #[test]
    fn malformed_high_speed_replies_cannot_authorize_a_polling_write() -> Result<()> {
        let pid = 0xb7;
        let ordinary = control(pid);
        for (truncated, wrong_selector, code) in [
            (true, false, 8),
            (false, true, 8),
            (false, false, 3),
            (false, false, 32),
        ] {
            let (mut link, device) = fixture(
                pid,
                Device {
                    slot: 1,
                    receiver: Some((HYPERPOLLING, false)),
                    firmware: [2, 0, 2, 0],
                    fast: [8; 6],
                    ..Default::default()
                },
            );
            let fast = for_link(&mut link, ordinary);
            let old = fast.read(&mut link)?;
            {
                let mut d = device.borrow_mut();
                d.truncated = truncated;
                d.wrong_selector = wrong_selector;
                d.fast.fill(code);
            }
            assert!(fast.change(&mut link, old, Value::Polling(2000)).is_err());
            // No permission to use even the ordinary protocol without its own fresh GET.
            assert_eq!(for_link(&mut link, ordinary), ordinary);
            assert!(ordinary.read(&mut link).is_err());
            assert!(device.borrow().writes.is_empty());
        }
        Ok(())
    }

    #[test]
    fn paired_profile_only_replies_bind_the_slot_and_never_write_selector_zero() -> Result<()> {
        for (pid, slot, version) in [(0xb7, 1, [2, 0, 2, 0]), (0xcd, 4, [1, 0, 4, 0])] {
            let (mut link, device) = fixture(
                pid,
                Device {
                    slot,
                    receiver: Some((HYPERPOLLING, false)),
                    firmware: version,
                    fast: [0, 8, 8, 8, 8, 8],
                    ..Default::default()
                },
            );
            let fast = for_link(&mut link, control(pid));
            assert_eq!(fast.profile_polling_slot(), Some(slot));
            assert_eq!(fast.rates_for(pid).last(), Some(&8000));
            assert!(fast.read_at(&mut link, 0).is_err());
            assert!(
                mouse_hint(pid, Some(HYPERPOLLING), false, fast)
                    .unwrap()
                    .contains("onboard profile")
            );
            let old = fast.read(&mut link)?;
            assert!(device.borrow().writes.is_empty());
            let mut session = Session(
                Some((link, vec![(fast, old)])),
                None,
                (slot > 1).then_some(slot),
            );
            assert!(
                Switcher::start(
                    &mut session,
                    Rule {
                        pid,
                        desktop: 1000,
                        fullscreen: 8000
                    }
                )
                .is_err()
            );
            let link = &mut session.0.as_mut().unwrap().0;
            if slot > 1 {
                device.borrow_mut().slot = 2;
                assert!(fast.change(link, old, Value::Polling(4000)).is_err());
                assert!(device.borrow().writes.is_empty());
                device.borrow_mut().slot = slot;
            }
            fast.change(link, old, Value::Polling(4000))?;
            assert_eq!(device.borrow().writes, [(slot, 2)]);
            assert_eq!(fast.read(link)?, Value::Polling(4000));
            device.borrow_mut().missing_ack = Some(slot);
            let error = fast.change(link, Value::Polling(4000), old).unwrap_err();
            assert!(error.to_string().contains("now reads 1000 Hz"));
            assert_eq!(device.borrow().writes, [(slot, 2), (slot, 8)]);
            assert_eq!(fast.read(link)?, old);
            device.borrow_mut().receiver = None;
            assert!(fast.change(link, old, Value::Polling(2000)).is_err());
            assert_eq!(device.borrow().writes.len(), 2);
        }
        Ok(())
    }

    #[test]
    fn lost_polling_ack_reads_the_same_selector_then_stops() -> Result<()> {
        for lost in [0, 1] {
            let pid = 0xb7;
            let (mut link, device) = fixture(
                pid,
                Device {
                    slot: 1,
                    receiver: Some((HYPERPOLLING, false)),
                    firmware: [2, 0, 2, 0],
                    fast: [8; 6],
                    missing_ack: Some(lost),
                    ..Default::default()
                },
            );
            let fast = for_link(&mut link, control(pid));
            let old = fast.read(&mut link)?;
            let error = fast
                .change(&mut link, old, Value::Polling(4000))
                .unwrap_err();
            assert!(format!("{error:#}").contains("now reads 4000 Hz"));
            let d = device.borrow();
            assert_eq!(d.queries.last(), Some(&(2, lost)));
            assert_eq!(d.writes, [(0, 2), (1, 2)][..=usize::from(lost)]);
        }
        Ok(())
    }

    fn bundle(firmware: [u8; 4], tx: u8) -> Device {
        Device {
            slot: 1,
            firmware,
            bundled_store_tx: Some(tx),
            fast: [8; 6],
            ..Default::default()
        }
    }

    fn read_mouse(link: &mut Link) -> Option<(Control, Value)> {
        let pid = link.pid;
        super::super::read_controls_with(&PRODUCTS[&pid], link, |c, l| {
            ensure!(!c.rates_for(pid).is_empty(), "Not a polling control");
            c.read(l)
        })
        .into_iter()
        .filter(|(c, _)| !c.rates_for(pid).is_empty())
        .find_map(|(c, v)| Some((c, v.ok()?)))
    }

    #[test]
    fn all_direct_fast_mice_check_the_saved_selector_before_changing_live() -> Result<()> {
        let short = [0x91, 0x9e, 0x9f, 0xb2, 0xbe, 0xbf, 0xc1, 0xc3, 0xe5, 0xe6];
        let long = [0xdd, 0xe2, 0xe3, 0xeb, 0xef, 0xf0, 0xb005, 0xb007];
        for &pid in PRODUCTS.keys() {
            let supported = short.contains(&pid) || long.contains(&pid);
            assert_eq!(diagnostic::direct(pid).is_some(), supported, "{pid:04X}");
            assert_eq!(direct_profile(pid), supported && pid != 0x9e);
        }
        for pid in short.into_iter().chain(long) {
            let slot = onboard::spec(pid).unwrap().slots;
            let live_len = if short.contains(&pid) { 1 } else { 2 };
            let (mut link, device) = fixture(
                pid,
                Device {
                    slot,
                    ..bundle(
                        [9; 4],
                        if matches!(pid, 0x91 | 0xc3) {
                            0xff
                        } else {
                            MOUSE
                        },
                    )
                },
            );
            let (fast, old) = read_mouse(&mut link).unwrap();
            assert_eq!(old, Value::Polling(1000), "{pid:04X}");
            assert_eq!(device.borrow().queries, [(live_len, 0)], "{pid:04X}");
            device.borrow_mut().corrupt_profile_only = true;
            device.borrow_mut().truncated = true;
            assert!(fast.change(&mut link, old, Value::Polling(500)).is_err());
            assert_eq!(device.borrow().queries.last(), Some(&(2, slot)));
            assert!(device.borrow().writes.is_empty());
            device.borrow_mut().truncated = false;
            device.borrow_mut().queries.clear();
            fast.change(&mut link, old, Value::Polling(500))?;
            let d = device.borrow();
            assert_eq!(
                d.queries,
                [
                    (live_len, 0),
                    (2, slot),
                    (live_len, 0),
                    (2, slot),
                    (2, slot),
                    (live_len, 0)
                ]
            );
            assert_eq!(d.writes, [(0, 16), (slot, 16)]);
        }
        Ok(())
    }

    #[test]
    fn direct_mouse_discovery_remembers_the_verified_live_length_or_profile() -> Result<()> {
        let (mut link, device) = fixture(
            0xc3,
            Device {
                long_live_only: true,
                ..bundle([9; 4], 0xff)
            },
        );
        let (fast, old) = read_mouse(&mut link).unwrap();
        assert_eq!(device.borrow().queries, [(1, 0), (2, 0)]);
        device.borrow_mut().receiver = Some((HYPERPOLLING, false));
        assert!(fast.change(&mut link, old, Value::Polling(2000)).is_err());
        assert!(device.borrow().writes.is_empty());
        device.borrow_mut().receiver = None;
        fast.change(&mut link, old, Value::Polling(2000))?;
        assert!(
            device.borrow().queries[1..]
                .iter()
                .all(|&(len, _)| len == 2)
        );
        assert_eq!(device.borrow().writes, [(0, 4), (1, 4)]);

        for &pid in PRODUCTS
            .keys()
            .filter(|&&pid| direct_profile(pid) || pid == 0x9e)
        {
            let slot = onboard::spec(pid).unwrap().slots;
            let (mut link, device) = fixture(
                pid,
                Device {
                    slot,
                    fast: [0, 8, 8, 8, 8, 8],
                    ..bundle(
                        [9; 4],
                        if matches!(pid, 0x91 | 0xc3) {
                            0xff
                        } else {
                            MOUSE
                        },
                    )
                },
            );
            if pid == 0x9e {
                assert!(read_mouse(&mut link).is_none());
                assert_eq!(device.borrow().queries, [(1, 0)]);
                continue;
            }
            let (fast, old) = read_mouse(&mut link).unwrap();
            assert_eq!(fast.profile_polling_slot(), Some(slot), "{pid:04X}");
            assert_eq!(device.borrow().queries.last(), Some(&(2, slot)));
            assert!(fast.read_at(&mut link, 0).is_err());
            if slot > 1 {
                device.borrow_mut().slot = 1;
                assert!(fast.change(&mut link, old, Value::Polling(4000)).is_err());
                device.borrow_mut().slot = slot;
            }
            device.borrow_mut().receiver = Some((DOCK, false));
            assert!(fast.change(&mut link, old, Value::Polling(4000)).is_err());
            device.borrow_mut().receiver = None;
            assert!(device.borrow().writes.is_empty());
            fast.change(&mut link, old, Value::Polling(4000))?;
            assert_eq!(device.borrow().writes, [(slot, 2)]);
        }
        Ok(())
    }

    #[test]
    fn direct_switcher_keeps_the_verified_two_byte_live_get_through_restore() -> Result<()> {
        for (pid, firmware, tx) in BUNDLES {
            let (mut link, device) = fixture(
                pid,
                Device {
                    long_live_only: true,
                    ..bundle(firmware, tx)
                },
            );
            let reading = read_mouse(&mut link).unwrap();
            assert_eq!(device.borrow().queries, [(1, 0), (2, 0)]);
            let mut session = Session(Some((link, vec![reading])), None, None);
            let rule = Rule {
                pid,
                desktop: 1000,
                fullscreen: 4000,
            };

            device.borrow_mut().receiver = Some((HYPERPOLLING, false));
            assert!(Guarded::start(&mut session, rule).is_err());
            device.borrow_mut().receiver = None;
            device.borrow_mut().firmware = [0; 4];
            assert!(Guarded::start(&mut session, rule).is_err());
            device.borrow_mut().firmware = firmware;
            device.borrow_mut().truncated = true;
            assert!(Guarded::start(&mut session, rule).is_err());
            device.borrow_mut().truncated = false;
            assert!(device.borrow().writes.is_empty());

            let mut switcher = Guarded::start(&mut session, rule)?;
            assert!(switcher.step(&mut session, Some(true))?);
            switcher.finish(&mut session)?;
            let d = device.borrow();
            assert!(d.queries[1..].iter().all(|&q| q == (2, 0)));
            assert_eq!(d.writes, [(0, 2), (0, 8)]);
            assert_eq!(d.fast, [8; 6]);
        }
        Ok(())
    }

    #[test]
    fn reselecting_live_speed_updates_only_the_displayed_bank() -> Result<()> {
        for (pid, required, tx) in BUNDLES {
            let (mut link, device) = fixture(pid, bundle(required, tx));
            device.borrow_mut().fast[0] = 1;
            let fast = for_link(&mut link, control(pid)).observe_polling(&mut link)?;
            assert_eq!(fast.saved_polling(), Some((1, 1000)));
            let value = fast.read(&mut link)?;
            assert_eq!(value, Value::Polling(8000));
            device.borrow_mut().fast[1] = 2;
            assert!(fast.change(&mut link, value, value).is_err());
            assert!(device.borrow().writes.is_empty());
            device.borrow_mut().fast[1] = 8;
            fast.change(&mut link, value, value)?;
            assert_eq!(device.borrow().writes, [(1, 1)]);
            let current = for_link(&mut link, control(pid)).observe_polling(&mut link)?;
            assert_eq!(current.saved_polling(), Some((1, 8000)));
            assert!(current.change(&mut link, value, value).is_err());
            assert_eq!(device.borrow().writes, [(1, 1)]);
        }
        Ok(())
    }

    #[test]
    fn bundled_polling_checks_both_selectors_and_the_exact_transaction() -> Result<()> {
        for &pid in PRODUCTS.keys() {
            assert_eq!(
                bundled_threshold(pid).is_some(),
                BUNDLES.iter().any(|b| b.0 == pid)
            );
        }
        for (pid, required, tx) in BUNDLES {
            let (mut link, device) = fixture(pid, bundle(required, tx));
            let fast = for_link(&mut link, control(pid));
            let old = fast.read(&mut link)?;
            fast.change(&mut link, old, Value::Polling(8000))?;
            let d = device.borrow();
            assert_eq!(d.writes, [(0, 1), (1, 1)]);
            assert_eq!(d.fast[..2], [1, 1]);
            // Read storage before changing live, before saving and after saving.
            assert_eq!(
                d.queries,
                [(1, 0), (1, 0), (2, 1), (1, 0), (2, 1), (2, 1), (1, 0)]
            );
        }
        Ok(())
    }

    #[test]
    fn bundled_polling_rejects_missing_or_changed_storage() -> Result<()> {
        for (pid, required, tx) in BUNDLES {
            for truncated in [false, true] {
                let (mut link, device) = fixture(
                    pid,
                    Device {
                        corrupt_profile_only: true,
                        wrong_selector: !truncated,
                        truncated,
                        ..bundle(required, tx)
                    },
                );
                let fast = for_link(&mut link, control(pid));
                let old = fast.read(&mut link)?;
                assert!(fast.change(&mut link, old, Value::Polling(4000)).is_err());
                assert_eq!(device.borrow().queries.last(), Some(&(2, 1)));
                assert!(device.borrow().writes.is_empty());
            }
            let (mut link, device) = fixture(pid, bundle(required, tx));
            let fast = for_link(&mut link, control(pid));
            let old = fast.read(&mut link)?;
            device.borrow_mut().ignore_slot_write = true;
            assert!(fast.change(&mut link, old, Value::Polling(4000)).is_err());
            assert_eq!(device.borrow().writes, [(0, 2), (1, 2), (0, 8)]);
            assert_eq!(device.borrow().fast[..2], [8, 8]);
            device.borrow_mut().external_rate_on_live_write = Some(4);
            assert!(fast.change(&mut link, old, Value::Polling(4000)).is_err());
            assert_eq!(device.borrow().writes[3..], [(0, 2)]);
            assert_eq!(device.borrow().fast[..2], [2, 4]);
        }
        Ok(())
    }

    #[test]
    fn bundled_polling_lost_ack_checks_the_same_selector_without_retry() -> Result<()> {
        for (pid, required, tx) in BUNDLES {
            for lost in [0, 1] {
                let (mut link, device) = fixture(
                    pid,
                    Device {
                        missing_ack: Some(lost),
                        ..bundle(required, tx)
                    },
                );
                let fast = for_link(&mut link, control(pid));
                let old = fast.read(&mut link)?;
                let err = fast
                    .change(&mut link, old, Value::Polling(4000))
                    .unwrap_err();
                assert!(format!("{err:#}").contains("now reads 4000 Hz"));
                let d = device.borrow();
                assert_eq!(d.writes, [(0, 2), (1, 2)][..=usize::from(lost)]);
                assert_eq!(d.queries.last(), Some(&(1 + lost, lost)));
            }
        }
        Ok(())
    }

    #[test]
    fn high_speed_bundles_gate_eight_khz_on_mouse_firmware() -> Result<()> {
        for (pid, required, tx) in BUNDLES {
            let (mut link, device) = fixture(pid, bundle(required, tx));
            let fast = for_link(&mut link, control(pid));
            assert_eq!(fast.rates_for(pid).last(), Some(&8000));
            let old = fast.read(&mut link)?;
            for version in [[0; 4], [255; 4], [1, 0, 0, 0]] {
                device.borrow_mut().firmware = version;
                assert_eq!(
                    for_link(&mut link, control(pid)).rates_for(pid).last(),
                    Some(&4000)
                );
                assert!(fast.change(&mut link, old, Value::Polling(8000)).is_err());
                assert!(device.borrow().writes.is_empty());
            }
            // Permission to set 8 kHz live does not authorize a subsequent
            // stored SET if the firmware check fails between the two.
            device.borrow_mut().firmware = required;
            device.borrow_mut().firmware_on_live_write = Some([0; 4]);
            assert!(fast.change(&mut link, old, Value::Polling(8000)).is_err());
            assert_eq!(device.borrow().writes, [(0, 1)]);
            assert_eq!(device.borrow().fast[..2], [1, 8]);
        }
        Ok(())
    }
    #[test]
    fn every_paired_high_speed_mouse_can_use_a_confirmed_profile() {
        // DualDongleCompatibleDevices.json intersected with the mouse
        // highSpeedPollingRate feature. Naga V3 Pro has a dedicated route.
        let matrix: &[(u16, &[u16])] = &[
            (
                crate::pairing::DOCK_PRO,
                &[0xab, 0xb0, 0xcd, 0xd7, 0xdb, 0xdf, 0xe3, 0xea, 0xb00b],
            ),
            (
                HYPERPOLLING,
                &[
                    0xa6, 0xab, 0xb0, 0xb7, 0xb8, 0xbf, 0xc5, 0xcd, 0xd7, 0xdb, 0xdf, 0xe3, 0xea,
                    0xb005, 0xb007, 0xb00b,
                ],
            ),
            (
                DOCK,
                &[
                    0xa6, 0xab, 0xb0, 0xb7, 0xbf, 0xc1, 0xc5, 0xcd, 0xd7, 0xdb, 0xdf, 0xe3, 0xea,
                    0xb00b,
                ],
            ),
            (0xcf, &[]),
        ];
        for &(receiver, expected) in matrix {
            for &pid in PRODUCTS.keys() {
                assert_eq!(
                    paired_mouse(pid, receiver, false, Some([9; 4])).is_some(),
                    expected.contains(&pid),
                    "{pid:04X} via {receiver:04X}"
                );
            }
            for &pid in expected {
                let p = &PRODUCTS[&pid];
                assert!(p.mouse_receiver() && !p.dedicated());
                let slot = onboard::spec(pid).unwrap().slots;
                let (mut link, device) = fixture(
                    pid,
                    Device {
                        slot,
                        receiver: Some((receiver, false)),
                        firmware: [9; 4],
                        fast: [0, 8, 8, 8, 8, 8],
                        ..Default::default()
                    },
                );
                let fast = for_link(&mut link, control(pid));
                assert_eq!(fast.profile_polling_slot(), Some(slot));
                assert_eq!(fast.rates_for(pid), [125, 500, 1000, 2000, 4000, 8000]);
                assert_eq!(fast.read(&mut link).unwrap(), Value::Polling(1000));
                assert!(device.borrow().writes.is_empty());
                if receiver == DOCK {
                    device.borrow_mut().receiver = Some((receiver, true));
                    assert!(
                        fast.change(&mut link, Value::Polling(1000), Value::Polling(2000))
                            .is_err()
                    );
                    assert!(device.borrow().writes.is_empty());
                    let shared = for_link(&mut link, control(pid));
                    assert_eq!(shared.rates_for(pid), [125, 500, 1000]);
                    let note = mouse_hint(pid, Some(DOCK), true, shared).unwrap();
                    assert!(note.contains("onboard profile") && note.contains("two devices"));
                }
            }
        }
    }
    #[test]
    fn high_speed_requires_a_supported_mouse_receiver_and_firmware() {
        for (pid, required) in [
            (0xab, [2, 0, 2, 0]),
            (0xcd, [1, 0, 4, 0]),
            (0xd7, [1, 0, 4, 0]),
            (0xb00b, [1, 0, 0, 0]),
        ] {
            let standard = &PRODUCTS[&pid].controls;
            assert!(standard.iter().all(|c| !c.rates_for(pid).contains(&2000)));
            assert!(super::super::saved::accepts(
                pid,
                "Polling",
                Value::Polling(8000)
            ));
            for receiver in [0xa4, 0xb3, DOCK] {
                for version in [None, Some([0; 4]), Some([255; 4]), Some([0, 9, 9, 9])] {
                    let slow = paired_mouse(pid, receiver, false, version).unwrap();
                    assert_eq!(slow.rates_for(pid), [125, 500, 1000, 2000, 4000]);
                }
                let fast = paired_mouse(pid, receiver, false, Some(required)).unwrap();
                assert_eq!(fast.rates_for(pid), [125, 500, 1000, 2000, 4000, 8000]);
            }
            let shared = paired_mouse(pid, DOCK, true, Some(required)).unwrap();
            assert_eq!(shared.rates_for(pid), [125, 500, 1000]);
        }
        for (pid, receiver) in [
            (0xa8, DOCK),
            (0x9c, DOCK),
            (0xcd, 0xcf),
            (0xc1, 0xa4),
            (0xaa, 0xa4),
        ] {
            assert_eq!(paired_mouse(pid, receiver, false, Some([9; 4])), None);
        }
        assert!(!super::super::saved::accepts(
            0xa8,
            "Polling",
            Value::Polling(2000)
        ));
    }
    #[test]
    fn paired_mouse_verifies_live_and_selected_slot_separately() -> Result<()> {
        let pid = 0xcd;
        let device = Rc::new(RefCell::new(Device {
            slot: 3,
            receiver: Some((0xa4, false)),
            firmware: [1, 0, 4, 0],
            fast: [8; 6],
            ..Default::default()
        }));
        let mut link = Link {
            pid,
            io: Box::new(Wire(device.clone(), [0; 90])),
        };
        let standard = PRODUCTS[&pid]
            .controls
            .iter()
            .copied()
            .find(|c| matches!(c, Control::ProfilePolling(_)))
            .unwrap();
        let polling = for_link(&mut link, standard);
        let old = polling.read(&mut link)?;
        assert_eq!(old, Value::Polling(1000));
        device.borrow_mut().fast[0] = 0;
        assert_eq!(
            for_link(&mut link, standard).profile_polling_slot(),
            Some(3)
        );
        device.borrow_mut().fast[3] = 3;
        assert_eq!(for_link(&mut link, standard), standard);
        device.borrow_mut().fast[3] = 8;
        device.borrow_mut().fast[0] = 8;
        assert!(device.borrow().writes.is_empty());
        polling.change(&mut link, old, Value::Polling(8000))?;
        assert_eq!(device.borrow().writes, [(0, 1), (3, 1)]);
        device.borrow_mut().ignore_slot_write = true;
        assert!(
            polling
                .change(&mut link, Value::Polling(8000), old)
                .is_err()
        );
        assert_eq!(device.borrow().fast[3], 1);
        assert_eq!(device.borrow().fast[0], 1);
        assert_eq!(device.borrow().writes.last(), Some(&(0, 1)));
        device.borrow_mut().external_rate_on_live_write = Some(4);
        assert!(
            polling
                .change(&mut link, Value::Polling(8000), old)
                .is_err()
        );
        assert_eq!(device.borrow().fast[3], 4);
        assert_eq!(device.borrow().writes.last(), Some(&(0, 8)));
        device.borrow_mut().receiver = Some((DOCK, true));
        assert!(
            polling
                .change(&mut link, old, Value::Polling(4000))
                .is_err()
        );
        assert_eq!(device.borrow().writes.len(), 6);
        device.borrow_mut().receiver = Some((0xcf, false));
        assert_eq!(for_link(&mut link, standard), standard);
        link.pid = 0xc1;
        let direct = PRODUCTS[&link.pid]
            .controls
            .iter()
            .copied()
            .find(|c| matches!(c, Control::FastPolling { .. }))
            .unwrap();
        assert!(matches!(
            for_link(&mut link, direct),
            Control::ProfilePolling(_)
        ));
        device.borrow_mut().receiver = None;
        device.borrow_mut().firmware = [1, 10, 5, 0];
        assert_eq!(for_link(&mut link, direct), direct);
        Ok(())
    }

    #[test]
    fn paired_mouse_switcher_only_changes_live_and_profile_review_respects_reconnection()
    -> Result<()> {
        let pid = 0xcd;
        let d = Rc::new(RefCell::new(Device {
            slot: 2,
            receiver: Some((0xb3, false)),
            firmware: [1, 0, 4, 0],
            fast: [8; 6],
            ..Default::default()
        }));
        let mut link = Link {
            pid,
            io: Box::new(Wire(d.clone(), [0; 90])),
        };
        let settings = std::collections::BTreeMap::from([("Polling".into(), Value::Polling(8000))]);
        let review = |l: &mut Link| super::super::onboard_settings::review(l, 2, &settings);
        assert_eq!(review(&mut link)?.len(), 1);
        assert!(d.borrow().writes.is_empty());
        let control = paired_mouse(pid, 0xb3, false, Some(d.borrow().firmware)).unwrap();
        let mut session = Session(
            Some((link, vec![(control, Value::Polling(1000))])),
            None,
            Some(2),
        );
        let mut switcher = Switcher::start(
            &mut session,
            Rule {
                pid,
                desktop: 1000,
                fullscreen: 8000,
            },
        )?;
        switcher.update(&mut session, Some(true))?;
        switcher.update(&mut session, Some(false))?;
        assert_eq!(d.borrow().writes, [(0, 1), (0, 8)]);
        // A refreshed session can point the same PID/slot at a different
        // master. The original rule must not follow it, even at equal Hz.
        for receiver in [Some((DOCK, false)), Some((HYPERPOLLING, true)), None] {
            d.borrow_mut().receiver = receiver;
            assert!(switcher.update(&mut session, Some(true)).is_err());
            assert_eq!(d.borrow().writes.len(), 2);
        }
        d.borrow_mut().receiver = None;
        let plan = review(&mut session.0.as_mut().unwrap().0)?;
        assert_eq!(plan.len(), 0);
        assert_eq!(plan.skipped.len(), 1);
        Ok(())
    }
    fn setup() -> Result<(Session, Guarded, Rc<RefCell<Device>>)> {
        let pid = 0xcc;
        let device = Rc::new(RefCell::new(Device {
            slot: 2,
            identity: 1,
            divisor: 1,
            ..Default::default()
        }));
        let mut l = Link {
            pid,
            io: Box::new(Wire(device.clone(), [0; 90])),
        };
        let profile = PRODUCTS[&pid]
            .controls
            .iter()
            .find_map(|c| match c {
                Control::ProfilePolling(p) => Some(*p),
                _ => None,
            })
            .unwrap();
        let control = Control::ProfilePolling(profile.bind(&mut l)?);
        let mut s = Session(
            Some((l, vec![(control, Value::Polling(1000))])),
            None,
            Some(2),
        );
        let p = Guarded::start(
            &mut s,
            Rule {
                pid,
                desktop: 1000,
                fullscreen: 500,
            },
        )?;
        Ok((s, p, device))
    }
    #[test]
    fn profile_switch_pauses_and_resumes_an_approved_rate() -> Result<()> {
        let (mut s, mut p, d) = setup()?;
        assert!(p.step(&mut s, Some(true))?);
        d.borrow_mut().slot = 1;
        assert_eq!(s.physical_switch(), Some((0xcc, 1)));
        assert!(p.step(&mut s, Some(false))?);
        assert_eq!(p.status().rate, None);
        assert!(!p.step(&mut s, Some(true))?);
        d.borrow_mut().slot = 2;
        assert_eq!(s.physical_switch(), Some((0xcc, 2)));
        assert!(p.step(&mut s, Some(false))?);
        assert_eq!(p.status().rate, Some(1000));
        assert!(p.step(&mut s, Some(true))?);
        p.finish(&mut s)?;
        assert_eq!(d.borrow().writes, [(2, 2), (2, 1), (2, 2), (2, 1)]);
        Ok(())
    }

    #[test]
    fn keyboard_resume_checks_live_rate_even_if_the_profile_reads_desktop() -> Result<()> {
        let pid = 0x26b;
        let (link, d) = fixture(
            pid,
            Device {
                slot: 1,
                fast: [8; 6],
                lag: true,
                ..Device::default()
            },
        );
        let mut session = Session(
            Some((link, vec![(control(pid), Value::Polling(1000))])),
            None,
            Some(1),
        );
        let mut rule = Guarded::start(
            &mut session,
            Rule {
                pid,
                desktop: 1000,
                fullscreen: 8000,
            },
        )?;
        rule.step(&mut session, Some(true))?;
        assert_eq!(d.borrow().fast[..2], [1, 8]);
        d.borrow_mut().slot = 2;
        assert_eq!(session.physical_switch(), Some((pid, 2)));
        rule.step(&mut session, Some(false))?;
        assert_eq!(rule.status().rate, None);
        d.borrow_mut().slot = 1;
        assert_eq!(session.physical_switch(), Some((pid, 1)));
        rule.step(&mut session, Some(false))?;
        assert_eq!(rule.status().rate, Some(1000));
        assert_eq!(d.borrow().writes, [(0, 1), (0, 8)]);
        Ok(())
    }
    #[test]
    fn replaced_profile_or_external_rate_does_not_inherit_a_rule() -> Result<()> {
        for identity in [false, true] {
            let (mut s, mut p, d) = setup()?;
            if identity {
                d.borrow_mut().identity = 2;
            } else {
                d.borrow_mut().divisor = 8;
            }
            assert!(p.step(&mut s, Some(true)).is_err());
            assert!(d.borrow().writes.is_empty());
        }
        Ok(())
    }
}
