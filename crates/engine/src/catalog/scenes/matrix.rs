//! Chroma 2.5 volatile frame output. Do not use the frame command as an
//! effect on a saved profile. It requires the live all-regions selector,
//! ownership of every region, and a validated device-specific layout.
use super::*;
use crate::catalog::legacy_matrix;
use crate::link::{Pace, Undelivered};
use crate::studio::{
    Timeline,
    layout::{self, Cell, Layout},
};

mod hdk;

pub(super) const CUSTOM: Value = Value::Effect(8, [0; 3]);

/// A zone can still play quick effects when per-LED playback is unavailable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameIssue {
    UnknownLayout,
    ZonesOnly,
    NoCustomFrame,
    Unverified,
    OtherRegions,
    NotRgb,
    Dimensions([u8; 2]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Coverage {
    Full,
    Hdk([u8; 4]),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Map {
    pub(super) id: u8,
    pub(super) frames: Result<Coverage, FrameIssue>,
    pub(super) ports: Option<strips::Ports>,
}
pub(super) fn edition(l: &mut Link, model: u16, tx: u8) -> Option<u8> {
    if layout::find(model, 0).is_some() {
        return Some(0);
    }
    // Protocol 2.5 Get Edition Information. Only use a known layout.
    let data = l.request(tx, 0, 0x86, 3, &[]).ok()?;
    let &[id, edition, ..] = data.as_slice() else {
        return None;
    };
    let id = id & 0x7f;
    let id = if id == 0 { 1 } else { id };
    if !supports_edition(l.pid, model, id, edition) {
        return None;
    }
    layout::find(model, id).map(|_| id)
}

pub(crate) fn supports_edition(pid: u16, model: u16, id: u8, edition: u8) -> bool {
    // Synapse keys its LED tables by product, edition and regional layout.
    // Some layouts exist only on a particular edition. Other editions reuse
    // a layout number with different LED or key addresses. In those cases
    // keep quick effects available but never stream an unverified map.
    match (model, id) {
        (0x0257, 18) => edition == 129,
        (0x0293, 16..=18) | (0x02b1, 2 | 10 | 16 | 18) => edition == 128,
        (0x0298, 5) => matches!((pid, edition), (0x0296, 128 | 130) | (0x0298, 128)),
        _ if edition == 0 => true,
        (0x0c00, _) => edition == 1,
        (0x0228, 4 | 10 | 15..=18) => edition == 128,
        (0x024e, 1 | 7 | 8 | 9 | 11 | 12 | 19) => edition == 134,
        (0x0228, 2 | 5 | 8 | 9 | 11)
        | (0x024e, 5)
        | (0x026c, 8)
        | (0x0295, 16)
        | (0x02b0, 4 | 6..=9) => false,
        _ => true,
    }
}

pub(super) fn probe(l: &mut Link, zones: &BTreeMap<u8, Region>) -> Option<Map> {
    let model = PRODUCTS.get(&l.pid)?.model;
    layout::variants(model).next()?;
    let tx = zones.values().next()?.tx;
    let id = edition(l, model, tx)?;
    let geometry = layout::find(model, id)?;
    let external = strips::spec(l.pid).is_some();
    let ports = external
        .then(|| strips::Ports::read(l).ok())
        .flatten()
        .filter(|p| p.limits(l.pid).is_ok() && p.total() > 0);
    let frames = if !geometry.frames {
        Err(FrameIssue::ZonesOnly)
    } else if external
        && !ports.is_some_and(|p| {
            (0..6).all(|i| p.physical[i] == 0 || zones.contains_key(&(26 + i as u8)))
        })
    {
        Err(FrameIssue::Unverified)
    } else if zones.values().any(|z| z.tx != tx) {
        Err(FrameIssue::OtherRegions)
    } else if zones.values().any(|z| z.mask & (1 << 8) == 0) {
        Err(FrameIssue::NoCustomFrame)
    } else {
        verify(l, tx, zones, geometry, ports)
    };
    let ports = if l.pid == strips::USB {
        ports.map(strips::Ports::playback_inventory)
    } else {
        ports
    };
    Some(Map { id, frames, ports })
}

fn verify(
    l: &mut Link,
    tx: u8,
    zones: &BTreeMap<u8, Region>,
    layout: &Layout,
    inventory: Option<strips::Ports>,
) -> Result<Coverage, FrameIssue> {
    if let Some(spec) = legacy_matrix::find(l.pid) {
        let (&id, zone) = zones.first_key_value().ok_or(FrameIssue::OtherRegions)?;
        if zones.len() != 1 || (layout.rows, layout.cols) != spec.size {
            return Err(FrameIssue::OtherRegions);
        }
        let (live, size) = spec.region(l, tx).map_err(|_| FrameIssue::Unverified)?;
        let effects = effect_control(l, tx, id).map_err(|_| FrameIssue::Unverified)?;
        if live != zone.level() || zone.legacy_size != Some(size) || effects != zone.color() {
            return Err(FrameIssue::Unverified);
        }
        if size != spec.size {
            return Err(FrameIssue::Dimensions([size.1, size.0]));
        }
        return Ok(Coverage::Full);
    }
    // These captures are for the direct USB backlight.
    // A different selector or another region cannot share this map.
    if matches!(l.pid, 0x022b | 0x028d | 0x0298) {
        if tx != 0x1f || l.io.paired_receiver().is_some() {
            return Err(FrameIssue::Unverified);
        }
        if zones.len() != 1 || !zones.contains_key(&5) {
            return Err(FrameIssue::OtherRegions);
        }
    }
    let raw = l.request(tx, 15, 0x80, 80, &[]).map_err(|e| {
        if frame_debug(l.pid) {
            eprintln!("[FRAME {:04X}] 0F/80 layout GET FAILED: {e:#}", l.pid);
        }
        FrameIssue::Unverified
    })?;
    let raw = crate::catalog::region_records(&raw).map_err(|_| FrameIssue::Unverified)?;
    if l.pid == strips::HDK {
        return hdk::verify(l, tx, zones, layout, raw);
    }
    if super::super::aggregate_argb(l.pid, tx, raw) {
        // One 6 x 80 report describes the full controller, not a single
        // port. Require precisely the active ports and the same dimensions
        // as the long-frame transport before taking ownership.
        if l.io.paired_receiver().is_some() || (layout.rows, layout.cols) != (6, 80) {
            return Err(FrameIssue::Unverified);
        }
        let shared = zones.values().any(|r| r.shared_argb);
        let ports = if shared {
            inventory.ok_or(FrameIssue::Unverified)?
        } else {
            strips::Ports::read(l).map_err(|_| FrameIssue::Unverified)?
        };
        ports.limits(l.pid).map_err(|_| FrameIssue::Unverified)?;
        let active = (0..6)
            .filter(|&i| ports.length(i) > 0)
            .map(|i| 26 + i as u8)
            .collect::<Vec<_>>();
        if active.is_empty() || !zones.keys().copied().eq(active) {
            return Err(FrameIssue::OtherRegions);
        }
        if shared {
            let ids = zones.keys().copied().collect::<Vec<_>>();
            let mask = shared_argb_effect_mask(l, tx, &ids).map_err(|_| FrameIssue::Unverified)?;
            if !zones.values().all(|r| r.shared_argb && r.mask == mask) {
                return Err(FrameIssue::Unverified);
            }
        } else {
            for (&id, region) in zones {
                if effect_control(l, tx, id).map_err(|_| FrameIssue::Unverified)? != region.color()
                {
                    return Err(FrameIssue::Unverified);
                }
            }
        }
        return Ok(Coverage::Full);
    }
    if zones.values().any(|r| r.shared_argb) || zones.is_empty() || raw.len() != zones.len() * 5 {
        return Err(FrameIssue::OtherRegions);
    }
    let mut seen = std::collections::BTreeSet::new();
    for r in raw.chunks_exact(5) {
        let id = r[0];
        if !seen.insert(id) || !zones.contains_key(&id) {
            return Err(FrameIssue::OtherRegions);
        }
        if r[2] != 3 {
            return Err(FrameIssue::NotRgb);
        }
        if zones.len() == 1 {
            // The 029F capture reports the keyboard as rows then columns.
            // Compare against the selected edition's DeviceMaxRow/Col,
            // never its visual bounds. For example, 0228 draws seven rows
            // but sends six. Neither reply order changes LED addresses.
            let keyboard = id == 5
                && (PRODUCTS[&l.pid].family == "Keyboard" || l.pid == 0x022b)
                && layout.rows > 1;
            let dimensions = [r[3], r[4]];
            // The wired DeathStalker V2 Pro TKL reported a full-size
            // region. Accept that record only. Its actual row packets
            // still end at column 16, as in the 0298 LED table.
            let captured = l.pid == 0x0298
                && r == [5, 0x19, 3, 6, 22]
                && (layout.rows, layout.cols) == (6, 17);
            // A real BlackWidow V4 Tenkeyless has room for 22 columns, like
            // the full-size models. Its LED table ends at column 18.
            let captured = captured
                || (direct_blackwidow_tkl(l)
                    && id == 5
                    && dimensions == [6, 22]
                    && (layout.rows, layout.cols) == (6, 18))
                // The Huntsman Elite has room for 12 rows. Its LED table ends
                // at the ninth.
                || (l.pid == 0x0226
                    && l.io.paired_receiver().is_none()
                    && id == 5
                    && dimensions == [12, 23]
                    && (layout.rows, layout.cols) == (9, 23))
                // #69: BlackWidow V4 Pro advertises 9 x 24, but its regional
                // LED tables use only rows 0..7. Never enlarge the output map.
                || (l.pid == 0x028d
                    && dimensions == [9, 24]
                    && (layout.rows, layout.cols) == (8, 24));
            if (keyboard || !dimensions.contains(&0))
                && !captured
                && dimensions != [layout.cols, layout.rows]
                && !(keyboard && dimensions == [layout.rows, layout.cols])
            {
                return Err(FrameIssue::Dimensions(dimensions));
            }
            if keyboard {
                // A running stream reuses the original quick-effect mask.
                // Check its live custom-frame claim again on each refresh.
                let live = effect_control(l, tx, id).map_err(|_| FrameIssue::Unverified)?;
                if live != zones[&id].color() {
                    return Err(FrameIssue::Unverified);
                }
            }
        }
    }
    Ok(Coverage::Full)
}

// One confirmed selector-zero transition belongs to every active port.
// Track it atomically before validating their independent brightness.
pub(super) fn confirm_shared_argb_activation(
    l: &mut Link,
    zones: &mut BTreeMap<u8, Zone>,
    ack: Result<Vec<u8>>,
) -> Result<()> {
    let r = zones.values().next().context("No ARGB ports")?.region;
    ensure!(
        zones
            .values()
            .all(|z| z.region.shared_argb && z.region.mask == r.mask),
        "Shared ARGB ownership changed"
    );
    if read_shared_argb(l, r.tx, r.mask)? != CUSTOM {
        ack?;
        bail!("ARGB controller did not confirm custom mode");
    }
    for z in zones.values_mut() {
        z.last.color = CUSTOM;
        z.pending = None;
    }
    for z in zones.values() {
        ensure!(
            z.region.read(l)? == z.last,
            "ARGB brightness changed during activation"
        );
    }
    Ok(())
}

pub(super) fn zone(cell: &Cell, ids: &[u8]) -> u8 {
    if ids.contains(&cell.region) {
        cell.region
    } else if ids.contains(&5) {
        5
    } else {
        ids.first().copied().unwrap_or(0)
    }
}

// Read every region before adopting any level. An effect change still
// rejects the complete observation, and no hardware brightness is written.
pub(super) fn follow_unowned_levels(l: &mut Link, zones: &mut BTreeMap<u8, Zone>) -> Result<()> {
    let mut observed = Vec::with_capacity(zones.len());
    for (&id, z) in zones.iter() {
        let current = z.region.read(l)?;
        ensure!(
            z.unowned_level_matches(current),
            "Zone {id} changed in another controller"
        );
        observed.push((id, current));
    }
    for (id, current) in observed {
        let z = zones.get_mut(&id).unwrap();
        if frame_debug(l.pid) && z.last.level != current.level {
            eprintln!(
                "[FRAME {:04X}] zone {id:02X} hardware brightness {:?} -> {:?} (custom mode unchanged)",
                l.pid, z.last.level, current.level
            );
        }
        z.follow_level(current);
    }
    Ok(())
}

// Shared USB ARGB has one effect register, but independent brightness
// registers. Verify all of them without reading the same mode per port.
pub(super) fn verify_shared_argb_current(l: &mut Link, zones: &BTreeMap<u8, Zone>) -> Result<()> {
    let first = zones.values().next().context("No ARGB ports")?;
    let r = first.region;
    ensure!(
        l.pid == strips::USB
            && r.shared_argb
            && zones.values().all(|z| {
                z.region.shared_argb
                    && z.region.tx == r.tx
                    && z.region.mask == r.mask
                    && z.last.color == CUSTOM
            }),
        "Shared ARGB ownership changed"
    );
    for z in zones.values() {
        let actual = z.region.level().read_at(l, 0)?;
        if frame_debug(l.pid) && actual != z.last.level {
            eprintln!(
                "[FRAME {:04X}] ARGB zone {:02X} brightness actual={actual:?} expected={:?}",
                l.pid, z.region.id, z.last.level
            );
        }
        ensure!(
            actual == z.last.level,
            "Zone {} changed in another controller",
            z.region.id
        );
    }
    // Check ownership immediately before returning to the frame sender.
    let actual = read_shared_argb(l, r.tx, r.mask)?;
    if frame_debug(l.pid) && actual != CUSTOM {
        eprintln!(
            "[FRAME {:04X}] ARGB shared effect actual={actual:?} expected={CUSTOM:?}",
            l.pid
        );
    }
    ensure!(actual == CUSTOM, "Shared ARGB effect changed");
    Ok(())
}

// Pure renderer shared by the independently clocked port sender. The
// checked layout defines every LED address; do not infer new ports.
#[cfg(windows)]
pub(super) fn render_argb(t: &Timeline, layout: &Layout, ids: &[u8], ms: u32) -> Result<Vec<u8>> {
    let mut image = vec![0; layout.rows as usize * layout.cols as usize * 3];
    for cell in &layout.cells {
        let rgb = t.pixel(ms, zone(cell, ids), layout, cell, 0.)?;
        for &address in &cell.leds {
            let at =
                ((address / 128) as usize * layout.cols as usize + (address % 128) as usize) * 3;
            image
                .get_mut(at..at + 3)
                .context("Invalid ARGB LED address")?
                .copy_from_slice(&rgb);
        }
    }
    Ok(image)
}

/// A BlackWidow V4 Tenkeyless on its cable or its own receiver. It kept the old
/// picture until custom mode was selected again after the rows. Behind a
/// shared mouse dock nobody has tested it.
fn direct_blackwidow_tkl(l: &Link) -> bool {
    matches!(l.pid, 0x02d5 | 0x02d7) && l.io.paired_receiver().is_none()
}

/// The transaction ID and length seen to show the rows, on the Tenkeyless and
/// on other models that also need it. None behind a shared mouse dock.
fn show_report(l: &Link, tx: u8) -> Option<(u8, u8)> {
    if l.io.paired_receiver().is_some() {
        return None;
    }
    match l.pid {
        _ if direct_blackwidow_tkl(l) => Some((tx, 6)),
        // Huntsman Elite
        0x0226 => Some((0xff, 12)),
        // Basilisk V3 Pro receiver
        0x00ab => Some((0x1f, 12)),
        _ => None,
    }
}

/// How often a smooth scene looks for another controller before it selects
/// custom mode again. Each look takes several milliseconds of a frame.
pub(super) const ZONE_CHECK: Duration = Duration::from_millis(250);
/// The same on a slow connection.
const SLOW_ZONE_CHECK: Duration = Duration::from_millis(1500);
/// More changed rows than this take two pictures on a slow connection.
const HALVED: usize = 4;
/// A lost reply, unless it says that something else changed.
fn unread(e: anyhow::Error) -> anyhow::Error {
    if crate::live_effects::displaced(&e) {
        return e;
    }
    Undelivered(format!("{e:#}")).into()
}
/// How many frames in a row may get lost before the scene ends. A radio has
/// short gaps. A cable doesn't, so a keyboard that misses frames needs rest.
fn failures(l: &Link) -> u8 {
    if wired_load(l) { 5 } else { 15 }
}
pub(super) struct Stream {
    tx: u8,
    coverage: Coverage,
    layout: std::sync::Arc<Layout>,
    ports: Option<(strips::Ports, port::OutputPort)>,
    id: u8,
    ids: Vec<u8>,
    pub(super) reactive: Option<reactive::Input>,
    /// One color per zone, as without live frames.
    by_zone: bool,
    last: Vec<u8>,
    pub(super) refresh: Option<Instant>,
    /// Which zone to look at before the next repeated custom mode.
    turn: usize,
    looked: Option<Instant>,
    /// Frames that failed in a row. `None` until the first one was shown.
    failed: Option<u8>,
    /// The last picture whose replies were read.
    confirmed: Option<Instant>,
    /// Send the even rows of the next large picture, or the odd ones.
    even: bool,
    /// Profile checks without a reply in a row.
    unchecked: u8,
    pub(super) load: load::Load,
    #[cfg(windows)]
    fast: Option<port::Animation>,
}
pub(super) struct Levels {
    pub(super) override_level: Option<u8>,
    pub(super) scale: u8,
}
impl Levels {
    fn for_port(&self, saved: Value) -> Result<Value> {
        let Value::Brightness(level) = saved else {
            bail!("Expected a brightness level")
        };
        Ok(Value::Brightness(adaptive::scale(
            self.override_level.unwrap_or(level),
            self.scale,
        )))
    }
}
impl Stream {
    // Linked software quick effects use a single verified matrix. Keep
    // its output and input handles when only animation parameters change.
    pub(super) fn matches_frame_panel(&self, panel: &Panel) -> bool {
        self.ports.is_none()
            && panel.lighting_map() == Some((self.id, true))
            && panel.zones.keys().copied().eq(self.ids.iter().copied())
            && panel.zones.values().all(|r| r.tx == self.tx)
    }

    pub(super) fn create(panel: &Panel, program: &Program) -> Result<Option<Self>> {
        let Program::Layers(t) = program else {
            return Ok(None);
        };
        let Some(id) = panel.stream_layout(t)? else {
            return Ok(None);
        };
        let mut stream = Self::open(panel, id)?;
        if t.reactive() {
            stream.reactive = Some(reactive::Input::open(panel, t, &stream.layout)?);
        }
        Ok(Some(stream))
    }

    pub(super) fn open(panel: &Panel, id: u8) -> Result<Self> {
        let model = PRODUCTS[&panel.pid].model;
        let layout = match panel.port_map() {
            Some(layout) => std::sync::Arc::new(layout),
            None => layout::shared(model, id).context("Missing lighting layout")?,
        };
        let coverage = panel
            .map
            .as_ref()
            .filter(|map| layout.frames && map.id == id)
            .and_then(|map| map.frames.ok())
            .context("Check the lighting layout and live frame support")?;
        let tx = panel.zones.values().next().context("No lighting zones")?.tx;
        let ports = if strips::spec(panel.pid).is_some() {
            let ports = panel
                .map
                .as_ref()
                .and_then(|m| m.ports)
                .context("Read the LED counts first")?;
            Some((ports, port::OutputPort::open(panel.pid)?))
        } else {
            None
        };
        ensure!(
            matches!(coverage, Coverage::Hdk(_)) == (panel.pid == strips::HDK),
            "Lighting layout changed"
        );
        Ok(Self {
            ports,
            coverage,
            reactive: None,
            by_zone: false,
            layout,
            tx,
            id,
            ids: panel.zones.keys().copied().collect(),
            last: Vec::new(),
            refresh: None,
            turn: 0,
            looked: None,
            failed: None,
            confirmed: None,
            even: false,
            unchecked: 0,
            load: Default::default(),
            #[cfg(windows)]
            fast: None,
        })
    }
    /// The scene that would play zone by zone, for all zones at once.
    pub(super) fn by_zone(panel: &Panel, id: u8) -> Result<Self> {
        let mut stream = Self::open(panel, id)?;
        stream.by_zone = true;
        Ok(stream)
    }
    pub(super) fn render(&mut self, t: &Timeline, ms: u32, peak: f32) -> Result<Vec<u8>> {
        if let Some(input) = &mut self.reactive {
            input.sample()?;
        }
        if self.by_zone {
            let used = self.ids.iter().filter(|&&id| t.uses(id)).enumerate();
            let colors = used
                .map(|(rank, &id)| Ok((id, t.sample(ms, id, rank, None, peak)?)))
                .collect::<Result<BTreeMap<_, _>>>()?;
            let dark = [0; 3];
            return self.image(|_, cell| Ok(*colors.get(&zone(cell, &self.ids)).unwrap_or(&dark)));
        }
        let elapsed = self.reactive.as_ref().map(|input| input.elapsed(t.length));
        self.image(|_, cell| {
            let press = self
                .reactive
                .as_ref()
                .and_then(|input| input.press(cell.key));
            let keys = crate::studio::KeyFrame {
                press,
                elapsed: elapsed.as_ref().map(|times| times.as_slice()),
            };
            let id = if matches!(self.coverage, Coverage::Hdk(_)) && !self.ids.contains(&5) {
                26 + (cell.leds[0] / 32) as u8
            } else {
                zone(cell, &self.ids)
            };
            t.pixel_with_keys(ms, id, &self.layout, cell, peak, keys)
        })
    }
    pub(super) fn game_image(&self, frame: &crate::chroma::Frame) -> Result<Vec<u8>> {
        self.image(|i, cell| Ok(frame.cell(&self.layout, cell, i)))
    }
    fn image(&self, mut sample: impl FnMut(usize, &Cell) -> Result<[u8; 3]>) -> Result<Vec<u8>> {
        let mut image = vec![0; self.layout.rows as usize * self.layout.cols as usize * 3];
        for (i, cell) in self.layout.cells.iter().enumerate() {
            let c = sample(i, cell)?;
            let stride = if self.ports.is_some() { 128 } else { 32 };
            for &address in &cell.leds {
                let at = ((address / stride) as usize * self.layout.cols as usize
                    + (address % stride) as usize)
                    * 3;
                image[at..at + 3].copy_from_slice(&c);
            }
        }
        Ok(image)
    }
    fn activate(
        &self,
        l: &mut Link,
        key: &Profile,
        zones: &mut BTreeMap<u8, Zone>,
        staged: Option<&[u8]>,
    ) -> Result<()> {
        if staged.is_none() && zones.values().all(|z| z.last.color == CUSTOM && !z.foreign) {
            return Ok(());
        }
        key.check(l, true)?;
        for zone in zones.values() {
            ensure!(
                zone.region.read(l)? == zone.last,
                "Lighting changed before entering Studio"
            );
        }
        // Effect 8 selects streaming on all regions. Account for a lost
        // acknowledgement or a partial transition one region at a time.
        if let Some(image) = staged {
            legacy_matrix::stage(l, self.tx, image)?;
        }
        for z in zones.values_mut() {
            z.pending = Some(Frame {
                color: CUSTOM,
                ..z.last
            });
        }
        let ack = self.request_custom(l);
        if zones.values().any(|z| z.region.shared_argb) {
            return confirm_shared_argb_activation(l, zones, ack);
        }
        let mut all = true;
        for z in zones.values_mut() {
            // Another app's custom mode reads the same before and after. Only
            // the reply to our own request shows that it was taken over.
            if (!z.foreign || ack.is_ok())
                && z.region
                    .read(l)
                    .is_ok_and(|actual| z.pending == Some(actual))
            {
                z.last.color = CUSTOM;
                z.pending = None;
                z.foreign = false;
            } else {
                all = false
            }
        }
        if !all {
            ack?;
            bail!("This device did not confirm Studio mode on every zone.");
        }
        // The custom mode echo alone cannot acknowledge a new staged image.
        if staged.is_some() {
            ack?;
        }
        Ok(())
    }
    fn request_custom(&self, l: &mut Link) -> Result<Vec<u8>> {
        let length = if legacy_matrix::find(l.pid).is_some() {
            12
        } else {
            6
        };
        l.request(self.tx, 15, 2, length, &[0, 0, 8])
    }
    /// Show the next staged picture between two full checks. Repeating the mode
    /// could take the lighting back from another controller, so look first.
    fn show_staged(&self, l: &mut Link, zones: &BTreeMap<u8, Zone>, image: &[u8]) -> Result<()> {
        for (id, z) in zones {
            ensure!(
                z.region.color().read_at(l, 0)? == CUSTOM,
                "Zone {id} changed in another controller"
            );
        }
        legacy_matrix::stage(l, self.tx, image)?;
        self.request_custom(l)?;
        Ok(())
    }
    /// Does this connection show each changed picture with an own command?
    pub(super) fn smooth(&self, l: &Link) -> bool {
        show_report(l, self.tx).is_some()
    }
    /// The regular look at a zone is not due for the next picture.
    #[cfg(test)]
    pub(super) fn looked_now(&mut self) {
        self.looked = Some(Instant::now() + Duration::from_secs(3600));
    }
    /// Look at the first zone before the next changed picture.
    #[cfg(test)]
    fn look_again(&mut self) {
        self.looked = None;
        self.turn = 0;
    }
    pub(super) fn check_read(&mut self) {
        self.unchecked = 0;
    }
    /// A short gap in the connection doesn't end a scene that already plays.
    pub(super) fn check_lost(&mut self, l: &Link, e: anyhow::Error) -> Result<()> {
        self.load.slow_down(l);
        if self.failed.is_none() || self.unchecked + 1 >= failures(l) {
            return Err(e.context("The device no longer takes lighting frames"));
        }
        self.unchecked += 1;
        Ok(())
    }
    /// The next frame sends every row, also when nothing changed.
    pub(super) fn forget_picture(&mut self) {
        self.last.clear();
    }
    /// Stop and join before a local control write, game takeover or rollback.
    /// A failed sender does not prevent guarded restoration of the old mode.
    pub(super) fn stop_fast(&mut self) {
        #[cfg(windows)]
        if let Some(fast) = self.fast.take() {
            drop(fast);
            // The background sender owns the last image, not this cache.
            self.last.clear();
            self.refresh = None;
        }
    }

    #[cfg(windows)]
    pub(super) fn fast_active(&self) -> bool {
        self.fast.is_some()
    }

    #[cfg(windows)]
    pub(super) fn fast_frame(
        &mut self,
        l: &mut Link,
        key: &Profile,
        zones: &mut BTreeMap<u8, Zone>,
        timing: (&Timeline, Instant, u8),
        level: Levels,
        full: bool,
    ) -> Result<()> {
        let (t, start, fps) = timing;
        ensure!(
            l.pid == strips::USB && self.reactive.is_none(),
            "Invalid ARGB frame stream"
        );
        let changed = zones
            .values()
            .try_fold(false, |changed, z| -> Result<bool> {
                Ok(changed || level.for_port(z.saved.level)? != z.last.level)
            })?;
        if let Some(fast) = &mut self.fast {
            fast.check().context("Independent ARGB sender stopped")?;
        }
        if changed {
            self.stop_fast();
        }
        if self.fast.is_none() {
            // This is the existing verified, synchronous activation path.
            // Do not start a second sender until custom mode is confirmed.
            let elapsed = (start.elapsed().as_millis() % u128::from(t.length.max(1))) as u32;
            let image = self.render(t, elapsed, 0.)?;
            self.update(l, key, zones, image, Some(level), full)?;
            let (ports, output) = self
                .ports
                .as_ref()
                .context("Missing ARGB frame interface")?;
            self.fast = port::Animation::launch(
                output,
                *ports,
                t.clone(),
                self.layout.clone(),
                self.ids.clone(),
                start,
                fps,
            )?;
            return Ok(());
        }
        if full
            || self
                .refresh
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            let check_started = Instant::now();
            // The independent interface-1 sender keeps its bounded lease
            // while interface-0 reads complete. Renew only after checking
            // every previously required ownership/layout/brightness field.
            let result = (|| {
                self.verify_layout(l, zones)?;
                verify_shared_argb_current(l, zones)?;
                self.fast
                    .as_mut()
                    .context("ARGB frame worker unavailable")?
                    .renew()
                    .context("Independent ARGB sender lease renewal failed")?;
                self.refresh = Some(Instant::now());
                Ok(())
            })();
            if check_started.elapsed() >= Duration::from_millis(100) && frame_stats(l.pid) {
                eprintln!(
                    "[ARGB 0F1F checks] {:.1} ms",
                    check_started.elapsed().as_secs_f64() * 1000.
                );
            }
            if let Err(e) = &result {
                if frame_debug(l.pid) {
                    eprintln!(
                        "[FRAME {:04X}] ARGB independent verification FAILED: {e:#}",
                        l.pid
                    );
                }
                self.stop_fast();
            }
            return result;
        }
        Ok(())
    }

    /// Is this still the lighting the stream was opened for? A reply that got
    /// lost says nothing about other controllers.
    pub(super) fn verify_layout(&self, l: &mut Link, zones: &BTreeMap<u8, Zone>) -> Result<()> {
        let regions = zones.iter().map(|(&id, z)| (id, z.region)).collect();
        let observed = probe(l, &regions);
        let expected = Some(Map {
            id: self.id,
            frames: Ok(self.coverage),
            ports: self.ports.as_ref().map(|(p, _)| *p),
        });
        if frame_debug(l.pid) && observed != expected {
            eprintln!(
                "[FRAME {:04X}] layout check FAILED observed={observed:?} expected={expected:?}",
                l.pid
            );
        }
        ensure!(
            observed
                .as_ref()
                .is_some_and(|now| now.id != self.id || now.frames != Err(FrameIssue::Unverified)),
            "The device did not answer the lighting check"
        );
        ensure!(observed == expected, "Lighting layout changed");
        Ok(())
    }

    pub(super) fn update(
        &mut self,
        l: &mut Link,
        key: &Profile,
        zones: &mut BTreeMap<u8, Zone>,
        mut image: Vec<u8>,
        level: Option<Levels>,
        full: bool,
    ) -> Result<()> {
        self.stop_fast();
        let staged = legacy_matrix::staged(l.pid).map(|_| image.as_slice());
        let every = match self.smooth(l) {
            true if bus::slow() => SLOW_FULL_CHECK,
            true => SMOOTH_FULL_CHECK,
            false => FULL_CHECK,
        };
        // On a slow connection the profile and the zones together would stop
        // the motion for too long, so the zones follow with the next picture.
        let later = full && self.smooth(l) && bus::slow() && self.failed.is_some();
        if later {
            self.refresh = None;
        }
        let refresh = !later && (full || self.refresh.is_none_or(|t| t.elapsed() >= every));
        if refresh {
            self.verify_layout(l, zones)?;
        }
        // Staged keyboards check every register before staging their next
        // picture. Only an already confirmed custom mode may follow dimming.
        let follow_levels = !crate::studio::quick::handles(l.pid)
            && level
                .as_ref()
                .is_some_and(|level| level.override_level.is_none() && level.scale == 100)
            && !zones.is_empty()
            && zones.values().all(Zone::unowned_level);
        if refresh && follow_levels {
            follow_unowned_levels(l, zones)?;
        }
        if let Some(image) = staged
            && !refresh
            && self.last != image
        {
            self.show_staged(l, zones, image)?;
        }
        // Some models need one additional mode command for each changed
        // picture. A periodic ownership check alone is not a new picture.
        let latch = show_report(l, self.tx);
        let entering =
            latch.is_some() && zones.values().any(|z| z.last.color != CUSTOM || z.foreign);
        if staged.is_none() || refresh {
            self.activate(l, key, zones, staged)?;
        }
        let shared_refresh =
            refresh && l.pid == strips::USB && zones.values().any(|z| z.region.shared_argb);
        if shared_refresh {
            verify_shared_argb_current(l, zones)?;
        }
        for z in zones.values_mut() {
            let level = match &level {
                Some(level) => level.for_port(z.saved.level)?,
                None => z.last.level,
            };
            if (refresh && !shared_refresh && !follow_levels) || z.last.level != level {
                let result = z.put(
                    l,
                    key,
                    Frame {
                        level,
                        color: CUSTOM,
                    },
                );
                if frame_debug(l.pid)
                    && let Err(e) = &result
                {
                    eprintln!(
                        "[FRAME {:04X}] zone {:02X} periodic level/effect check FAILED: {e:#}",
                        l.pid, z.region.id
                    );
                }
                result?;
            }
        }
        if staged.is_some() {
            self.last = image;
            if refresh {
                self.refresh = Some(Instant::now());
            }
            return Ok(());
        }
        if let Some((p, device)) = &self.ports {
            if refresh || self.last != image {
                device.send(p, &image)?;
                self.last = image;
                self.refresh = Some(Instant::now())
            }
            return Ok(());
        }
        let resend = if latch.is_some() { entering } else { refresh };
        let sent = self.send(l, key, zones, &mut image, resend);
        let load = self.load.finish(l);
        if sent.as_ref().err().is_none_or(|e| e.is::<Undelivered>()) {
            load?;
        }
        match sent {
            Ok(changed) => {
                if changed || self.failed.is_none() {
                    self.failed = Some(0);
                }
            }
            // A short gap in the connection costs single frames, not the
            // scene. `last` is empty now, so the next one is sent completely.
            Err(e) if latch.is_some() && e.is::<Undelivered>() => {
                let failed = self.failed.as_mut();
                return match failed.filter(|n| **n + 1 < failures(l)) {
                    Some(n) => {
                        *n += 1;
                        self.load.slow_down(l);
                        Ok(())
                    }
                    None => Err(e.context("The device no longer takes lighting frames")),
                };
            }
            Err(e) => return Err(e),
        }
        self.last = image;
        if refresh {
            self.refresh = Some(Instant::now())
        }
        Ok(())
    }
    /// Send the rows that differ from what the device shows, and show them. A
    /// row that has to wait for the next picture keeps its old colors in `image`.
    /// Returns whether there were any.
    fn send(
        &mut self,
        l: &mut Link,
        key: &Profile,
        zones: &BTreeMap<u8, Zone>,
        image: &mut [u8],
        resend: bool,
    ) -> Result<bool> {
        let latch = show_report(l, self.tx);
        let stride = self.layout.cols as usize * 3;
        let mut guard = Instant::now();
        let mut changed = false;
        // After an interrupted picture, the next one starts over.
        let last = std::mem::take(&mut self.last);
        let rows = image.chunks_exact(stride).enumerate().map(|(i, row)| {
            let row = match self.coverage {
                Coverage::Full => row,
                Coverage::Hdk(lengths) => &row[..3 * usize::from(lengths[i])],
            };
            (i, row)
        });
        let mut rows: Vec<_> = rows
            .filter(|&(i, row)| {
                let start = i * stride;
                !row.is_empty() && (resend || last.get(start..start + row.len()) != Some(row))
            })
            .collect();
        // Half the rows at a time move twice as often as complete pictures.
        let mut wait = Vec::new();
        if latch.is_some() && bus::slow() && !resend && !last.is_empty() && rows.len() > HALVED {
            let odd = usize::from(!self.even);
            self.even = !self.even;
            (rows, wait) = rows.into_iter().partition(|r| r.0 % 2 == odd);
            if rows.is_empty() {
                std::mem::swap(&mut rows, &mut wait);
            }
        }
        let wait: Vec<_> = wait.into_iter().map(|r| r.0).collect();
        let silent = latch.is_some() && bus::unread(self.failed, self.confirmed, &self.load);
        let final_row = rows.last().map(|r| r.0);
        for (i, row) in rows {
            // Smooth models have a regular check of their own between pictures.
            if latch.is_none() && guard.elapsed() >= Duration::from_millis(60) {
                key.check(l, false).map_err(unread)?;
                guard = Instant::now();
            }
            let result = if latch.is_some() {
                let tx = self.tx;
                // On a slow connection every reply costs as much time as a row.
                // The last one is still read: it carries its row number, so
                // that no older reply can confirm this picture.
                let pace = if silent || bus::slow() && Some(i) != final_row {
                    Pace::Sent
                } else {
                    Pace::Row
                };
                let row = || l.lighting_row_read(tx, i as u8, row, pace);
                self.load.time(row).map(drop)
            } else {
                l.lighting_row(self.tx, i as u8, row)
            };
            if frame_debug(l.pid)
                && let Err(e) = &result
            {
                eprintln!("[FRAME {:04X}] 0F/03 row={i} FAILED: {e:#}", l.pid);
            }
            result?;
            changed = true;
        }
        if changed && let Some((tx, length)) = latch {
            // Repeating the mode could take the lighting back from another
            // controller, so look first. Zones take turns, and the profile has
            // its own regular check.
            let every = if bus::slow() {
                SLOW_ZONE_CHECK
            } else {
                ZONE_CHECK
            };
            if self.looked.is_none_or(|t| t.elapsed() >= every) {
                self.look(l, zones)?;
            }
            let pace = if silent { Pace::Sent } else { Pace::Commit };
            let commit = || l.lighting_report(tx, (15, 2), length, &[0, 0, 8], pace);
            // Without a confirmation, an answer to a later question shows that
            // the device is done with this picture. Never start another before.
            let shown = self.load.time(commit)?;
            if !silent {
                // After pictures without replies, an old one could confirm this.
                if !shown || bus::slow() {
                    // Our own commit can hide another controller from this
                    // look, so the one before a commit stays due.
                    let due = self.looked;
                    self.look(l, zones)?;
                    self.looked = due;
                }
                self.confirmed = Some(Instant::now());
            }
        }
        for i in wait {
            let row = i * stride..(i + 1) * stride;
            image[row.clone()].copy_from_slice(&last[row]);
        }
        Ok(changed)
    }
    /// Does the next zone still show our frames?
    fn look(&mut self, l: &mut Link, zones: &BTreeMap<u8, Zone>) -> Result<()> {
        let turn = self.turn % zones.len().max(1);
        if let Some((id, z)) = zones.iter().nth(turn) {
            let once = wired_load(l);
            let mut read = || z.region.color().read_at(l, 0);
            let color = self
                .load
                .time(|| {
                    if once {
                        crate::link::tries(1, read)
                    } else {
                        read()
                    }
                })
                .map_err(unread)?;
            ensure!(color == CUSTOM, "Zone {id} changed in another controller");
        }
        self.turn = self.turn.wrapping_add(1);
        self.looked = Some(Instant::now());
        Ok(())
    }
}

#[cfg(test)]
mod legacy;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blackwidow_v4_tkl_shows_each_changed_frame_and_yields_to_another_controller() -> Result<()> {
        const CUSTOM_MODE: [u8; 8] = [15, 2, 0, 0, 8, 0, 0, 0];
        let (mut player, state) = super::super::mode_tests::keyboard_player(0x02d7, 6, 22, 0x62)?;
        player.frame()?;
        {
            let writes = &state.borrow().writes;
            assert_eq!(writes[0], CUSTOM_MODE);
            assert_eq!(writes.last().unwrap(), &CUSTOM_MODE);
            assert_eq!(writes.iter().filter(|w| **w == CUSTOM_MODE).count(), 2);
            // The reported grid is wider than the rows this model takes.
            let rows: Vec<_> = writes.iter().filter(|w| w[1] == 3).collect();
            assert_eq!(rows.len(), 6);
            assert!(rows.iter().all(|w| w[6] == 17 && w.len() == 7 + 18 * 3));
        }
        // An unchanged picture sends nothing, a changed row is shown.
        let before = state.borrow().writes.len();
        player.frame()?;
        assert_eq!(state.borrow().writes.len(), before);
        let edit = |player: &mut Player, rgb| {
            let Program::Layers(t) = &mut player.program else {
                unreachable!()
            };
            t.layers[0].stops.insert(0, rgb);
        };
        edit(&mut player, [1, 2, 3]);
        player.frame()?;
        {
            let writes = &state.borrow().writes[before..];
            assert_eq!(writes.len(), 2);
            assert_eq!((writes[0][1], writes[0][4]), (3, 3));
            assert_eq!(writes[1], CUSTOM_MODE);
        }
        // Another controller changed the zone since the last full check.
        state.borrow_mut().custom_echo = Some(vec![0, 5, 1, 0, 0, 1, 10, 11, 12]);
        player.stream.as_mut().unwrap().look_again();
        let before = state.borrow().writes.len();
        edit(&mut player, [4, 5, 6]);
        assert!(player.frame().is_err());
        let writes = &state.borrow().writes[before..];
        assert_eq!(writes.len(), 1);
        assert_eq!((writes[0][1], writes[0][4]), (3, 3));
        Ok(())
    }
    #[test]
    fn blackwidow_v4_tkl_rechecks_idle_frames_without_reselecting_the_mode() -> Result<()> {
        // The other models that select it after the rows do the same.
        for (pid, rows, cols, address) in [
            (0x02d5, 6, 22, 0x62),
            (0x02d7, 6, 22, 0x62),
            (0x0226, 12, 23, 0x62),
            (0x00ab, 0, 0, 0),
        ] {
            let (mut player, state) =
                super::super::mode_tests::keyboard_player(pid, rows, cols, address)?;
            player.frame()?;
            let before = state.borrow().writes.len();
            // Simulate both periodic layout checks, without a wall-clock sleep.
            let elapsed = Instant::now() - Duration::from_secs(11);
            player.verified = elapsed;
            player.stream.as_mut().unwrap().refresh = Some(elapsed);
            player.frame()?;
            assert_eq!(state.borrow().writes.len(), before, "idle {pid:04X}");

            // Ownership must still be checked before any future changes.
            let zone = if pid == 0x00ab { 1 } else { 5 };
            state.borrow_mut().custom_echo = Some(vec![0, zone, 1, 0, 0, 1, 10, 11, 12]);
            player.verified = elapsed;
            assert!(player.frame().is_err());
            assert_eq!(state.borrow().writes.len(), before);
        }
        Ok(())
    }

    #[test]
    fn a_slow_connection_gets_half_pictures_without_replies_and_short_checks() -> Result<()> {
        let _slow = bus::SlowHere::new();
        let (mut player, state) = super::super::mode_tests::keyboard_player(0x0226, 12, 23, 0x62)?;
        player.frame()?;
        let later = Instant::now() + Duration::from_secs(3600);
        let quiet = |player: &mut Player| {
            player.verified = later;
            player.checked = Some(later);
            let stream = player.stream.as_mut().unwrap();
            stream.refresh = Some(later);
            stream.looked = Some(later);
            stream.confirmed = Some(later);
        };
        quiet(&mut player);
        let image = player.stream.as_ref().unwrap().last.clone();
        player.stream.as_mut().unwrap().last.fill(9);
        state.borrow_mut().reads.clear();
        state.borrow_mut().writes.clear();
        player.frame()?;
        assert!(player.stream.as_ref().unwrap().last != image);
        player.frame()?;
        assert!(player.stream.as_ref().unwrap().last == image);
        player.frame()?;
        {
            let state = state.borrow();
            let rows = |odd| {
                let rows = state.writes.iter().filter(|w| w[1] == 3);
                rows.filter(|w| w[4] % 2 == u8::from(odd)).count()
            };
            assert_eq!((rows(true), rows(false)), (4, 5));
            // Each half is shown, and nothing else is sent or read.
            assert_eq!(state.writes.len(), 9 + 2);
            assert!(state.reads.is_empty());
        }
        // The long check takes two pictures and still finds somebody else.
        state.borrow_mut().custom_echo = Some(vec![0, 5, 1, 0, 0, 1, 10, 11, 12]);
        player.verified = Instant::now() - SLOW_FULL_CHECK - Duration::from_secs(1);
        player.frame()?;
        assert!(crate::live_effects::displaced(&player.frame().unwrap_err()));
        Ok(())
    }

    #[test]
    fn smooth_models_skip_lost_frames_but_not_another_controller() -> Result<()> {
        for (pid, rows, cols, address, lost) in [
            (0x02d5, 6, 22, 0x62, 3),
            (0x02d7, 6, 22, 0x62, 3),
            (0x0226, 12, 23, 0x62, 3),
            (0x00ab, 0, 0, 0, 0),
        ] {
            let start = || super::super::mode_tests::keyboard_player(pid, rows, cols, address);
            let edit = |player: &mut Player, rgb| {
                let Program::Layers(t) = &mut player.program else {
                    unreachable!()
                };
                t.layers[0].stops.insert(0, rgb);
            };
            // Without a first frame the scene never started.
            let (mut player, state) = start()?;
            state.borrow_mut().drop_row = Some(0);
            assert!(player.frame().is_err(), "{pid:04X}");

            let (mut player, state) = start()?;
            player.frame()?;
            for color in [[1, 2, 3], [4, 5, 6]] {
                edit(&mut player, color);
                state.borrow_mut().drop_row = Some(lost);
                for _ in 1..failures(&player.link) {
                    player.frame()?;
                }
                // One that arrives starts the count again.
                state.borrow_mut().drop_row = None;
                let before = state.borrow().writes.len();
                player.frame()?;
                let all = if pid == 0x00ab { 1 } else { rows.min(9) };
                assert_eq!(state.borrow().writes.len(), before + usize::from(all) + 1);
            }
            edit(&mut player, [7, 8, 9]);
            state.borrow_mut().drop_row = Some(lost);
            for _ in 1..failures(&player.link) {
                player.frame()?;
            }
            let error = player.frame().unwrap_err();
            assert!(!crate::live_effects::displaced(&error), "{error:#}");

            // Somebody else's lighting ends the scene at once.
            let (mut player, state) = start()?;
            player.frame()?;
            edit(&mut player, [1, 2, 3]);
            let zone = if pid == 0x00ab { 1 } else { 5 };
            state.borrow_mut().custom_echo = Some(vec![0, zone, 1, 0, 0, 1, 10, 11, 12]);
            player.stream.as_mut().unwrap().look_again();
            let error = player.frame().unwrap_err();
            assert!(crate::live_effects::displaced(&error), "{error:#}");
        }
        Ok(())
    }
    #[test]
    fn smooth_frames_read_only_what_is_due_and_survive_lost_replies() -> Result<()> {
        fn edit(player: &mut Player, rgb: [u8; 3]) {
            let Program::Layers(t) = &mut player.program else {
                unreachable!()
            };
            t.layers[0].stops.insert(0, rgb);
        }
        // No regular check comes due by itself, however slow the machine is.
        fn rest(player: &mut Player) {
            let later = Instant::now() + Duration::from_secs(3600);
            player.verified = later;
            player.checked = Some(later);
            let stream = player.stream.as_mut().unwrap();
            stream.refresh = Some(later);
            stream.looked = Some(later);
        }
        for (pid, rows, cols, address) in [
            (0x0226, 12, 23, 0x62),
            (0x00ab, 0, 0, 0),
            (0x02d5, 6, 22, 0x62),
            (0x02d7, 6, 22, 0x62),
        ] {
            let (mut player, state) =
                super::super::mode_tests::keyboard_player(pid, rows, cols, address)?;
            player.frame()?;
            for color in 1..=10 {
                rest(&mut player);
                edit(&mut player, [color, 2, 3]);
                state.borrow_mut().reads.clear();
                let before = state.borrow().writes.len();
                player.frame()?;
                assert_eq!(state.borrow().writes.len(), before + 2, "{pid:04X}");
                assert!(state.borrow().reads.is_empty(), "{pid:04X}");
            }
            player.stream.as_mut().unwrap().look_again();
            edit(&mut player, [20, 2, 3]);
            player.frame()?;
            assert_eq!(state.borrow().reads, [(15, 0x82)], "{pid:04X}");

            // Nothing is shown while the zone can't be read.
            let shown = || {
                let state = state.borrow();
                state.writes.iter().filter(|w| w[1] == 2).count()
            };
            for ends in [false, true] {
                rest(&mut player);
                player.stream.as_mut().unwrap().look_again();
                edit(&mut player, [30, 2, u8::from(ends)]);
                state.borrow_mut().deaf = Some((15, 0x82));
                let before = shown();
                for _ in 1..failures(&player.link) {
                    player.frame()?;
                }
                if ends {
                    let error = player.frame().unwrap_err();
                    assert!(!crate::live_effects::displaced(&error), "{error:#}");
                }
                assert_eq!(shown(), before, "{pid:04X}");
                state.borrow_mut().deaf = None;
                if !ends {
                    player.frame()?;
                    assert_eq!(shown(), before + 1, "{pid:04X}");
                }
            }
        }
        // The same for the check of the onboard profile.
        let (mut player, state) = super::super::mode_tests::keyboard_player(0x02d7, 6, 22, 0x62)?;
        player.frame()?;
        for ends in [false, true] {
            rest(&mut player);
            player.checked = None;
            edit(&mut player, [40, 2, u8::from(ends)]);
            state.borrow_mut().deaf = Some((0, 0x84));
            let before = state.borrow().writes.len();
            for _ in 1..failures(&player.link) {
                player.frame()?;
            }
            if ends {
                let error = player.frame().unwrap_err();
                assert!(!crate::live_effects::displaced(&error), "{error:#}");
            }
            assert_eq!(state.borrow().writes.len(), before);
            state.borrow_mut().deaf = None;
            if !ends {
                player.frame()?;
                assert_eq!(state.borrow().writes.len(), before + 2);
            }
        }
        Ok(())
    }
    #[test]
    fn blackwidow_v4_tkl_restores_its_effect_after_repeated_frames() -> Result<()> {
        let (mut player, state) = super::super::mode_tests::keyboard_player(0x02d7, 6, 22, 0x62)?;
        player.frame()?;
        player.restore()?;
        let writes = &state.borrow().writes;
        assert_eq!(
            writes[writes.len() - 2],
            [15, 2, 0, 5, 1, 0, 0, 1, 0, 255, 0]
        );
        assert_eq!(writes.last().unwrap(), &[15, 4, 0, 5, 127]);
        Ok(())
    }
    #[test]
    fn only_tested_connections_repeat_custom_mode_after_the_rows() {
        for (pid, expected) in [
            (0x02d7, Some((0x1f, 6))),
            (0x0226, Some((0xff, 12))),
            (0x00ab, Some((0x1f, 12))),
            // The cable of the same mouse has not been tested.
            (0x00aa, None),
            (0x026c, None),
        ] {
            let (link, state) = super::super::mode_tests::device(pid, &[3]);
            assert_eq!(show_report(&link, 0x1f), expected, "{pid:04X}");
            state.borrow_mut().paired = true;
            assert_eq!(show_report(&link, 0x1f), None, "{pid:04X} behind a dock");
        }
    }
    #[test]
    fn huntsman_elite_and_basilisk_v3_pro_show_each_changed_frame() -> Result<()> {
        const START: [u8; 8] = [15, 2, 0, 0, 8, 0, 0, 0];
        const SHOW: [u8; 14] = [15, 2, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        for (pid, size, address, rows, cols) in
            [(0x0226, [12, 23], 0x62, 9, 23), (0x00ab, [0; 2], 0, 1, 13)]
        {
            let (mut player, state) =
                super::super::mode_tests::keyboard_player(pid, size[0], size[1], address)?;
            player.frame()?;
            {
                let writes = &state.borrow().writes;
                assert_eq!(writes[0], START, "{pid:04X}");
                assert_eq!(writes.last().unwrap(), &SHOW);
                let sent: Vec<_> = writes.iter().filter(|w| w[1] == 3).collect();
                assert_eq!(sent.len(), rows);
                assert!(
                    sent.iter()
                        .all(|w| w[6] == cols - 1 && w.len() == 7 + usize::from(cols) * 3)
                );
            }
            // An unchanged picture sends nothing, a changed row is shown.
            let before = state.borrow().writes.len();
            player.frame()?;
            assert_eq!(state.borrow().writes.len(), before);
            let edit = |player: &mut Player, rgb| {
                let Program::Layers(t) = &mut player.program else {
                    unreachable!()
                };
                t.layers[0].stops.insert(0, rgb);
            };
            edit(&mut player, [1, 2, 3]);
            player.frame()?;
            {
                let writes = &state.borrow().writes[before..];
                assert_eq!(writes.len(), 2);
                assert_eq!(writes[0][1], 3);
                assert_eq!(writes[1], SHOW);
            }
            // Another controller changed the lighting since the last check.
            let zone = if pid == 0x00ab { 1 } else { 5 };
            state.borrow_mut().custom_echo = Some(vec![0, zone, 1, 0, 0, 1, 10, 11, 12]);
            player.stream.as_mut().unwrap().look_again();
            let before = state.borrow().writes.len();
            edit(&mut player, [4, 5, 6]);
            assert!(player.frame().is_err());
            {
                let writes = &state.borrow().writes[before..];
                assert_eq!(writes.len(), 1);
                assert_eq!(writes[0][1], 3);
            }
            // Its own effect comes back when nobody else took over.
            state.borrow_mut().custom_echo = None;
            player.restore()?;
            let writes = &state.borrow().writes;
            let restored = writes
                .iter()
                .filter(|w| w[1] == 2 && w[3] != 0 && w[4] == 1);
            assert_eq!(restored.count(), if pid == 0x00ab { 3 } else { 1 });
        }
        Ok(())
    }
    use crate::{
        link::Transport,
        studio::{Layer, layout::Selection},
    };
    use std::{cell::RefCell, rc::Rc};
    #[derive(Default)]
    struct State {
        hdk: Option<[u8; 4]>,
        mismatch: bool,
        custom_only: bool,
        partial: bool,
        external: bool,
        second: bool,
        levels: BTreeMap<u8, u8>,
        effects: BTreeMap<u8, Vec<u8>>,
        writes: Vec<Vec<u8>>,
        silent: bool,
    }
    struct Simulator {
        request: [u8; 90],
        state: Rc<RefCell<State>>,
    }
    impl Transport for Simulator {
        fn send(&mut self, b: &[u8; 90]) -> Result<()> {
            assert_eq!(b[1], 31);
            ensure!(!self.state.borrow().silent, "No response");
            self.request = *b;
            if b[7] >= 128 {
                return Ok(());
            }
            assert_eq!(b[6], 15);
            assert_eq!(b[8], 0, "live frame output must never select a flash slot");
            let mut s = self.state.borrow_mut();
            let value = &b[8..8 + b[5] as usize];
            s.writes.push(b[6..8 + b[5] as usize].into());
            match (b[7], value) {
                (2, [0, 0, 8, 0, 0, 0]) => {
                    s.effects.insert(5, vec![0, 5, 8, 0, 0, 0]);
                    if s.second && !s.partial {
                        s.effects.insert(10, vec![0, 10, 8, 0, 0, 0]);
                    }
                }
                (2, [0, id, 1 | 3, ..]) => {
                    s.effects.insert(*id, value.into());
                }
                (4, [0, id, n]) => {
                    s.levels.insert(*id, *n);
                }
                (3, [0, 0, row, 0, end, ..]) if s.hdk.is_some() => {
                    assert!(*row < 4);
                    assert_eq!(s.hdk.unwrap()[*row as usize], end + 1);
                    assert_eq!(b[5], 5 + 3 * (end + 1));
                }
                (3, [0, 0, 0, 0, 18, ..]) => assert_eq!(b[5], 62),
                _ => panic!("unexpected command {value:?}"),
            }
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            let mut b = self.request;
            let s = self.state.borrow();
            let z = b[9];
            let value = match (b[6], b[7]) {
                (0, 0xb5) => {
                    assert_eq!((b[5], b[8]), (5, 1));
                    let mut values = vec![1];
                    values.extend(s.hdk.unwrap());
                    values
                }
                (15, 0x80) if s.hdk.is_some() => vec![5, 10, 3, 4, 16],
                (15, 0x80) => {
                    let mut v = vec![5, 10, 3, if s.mismatch { 18 } else { 19 }, 1];
                    if s.second {
                        v.extend_from_slice(&[10, 10, 3, 1, 1]);
                    }
                    v
                }
                (15, 0x81) if s.custom_only => vec![b[8], 3, 8],
                (15, 0x81) => vec![b[8], 0, 1, 3, 8],
                (15, 0x82) if s.external => vec![0, z, 3, 0, 0, 0],
                (15, 0x82) => s
                    .effects
                    .get(&z)
                    .cloned()
                    .unwrap_or_else(|| vec![0, z, 1, 0, 0, 1, 255, 0, 0]),
                (15, 0x84) => vec![0, z, s.levels.get(&z).copied().unwrap_or(131)],
                (15, 2 | 4) => vec![],
                _ => panic!("unexpected read {:?}", &b[5..12]),
            };
            b[0] = 2;
            b[5] = value.len() as u8;
            b[8..8 + value.len()].copy_from_slice(&value);
            b[88] = b[2..88].iter().fold(0, |v, x| v ^ x);
            Ok(b)
        }
    }
    fn simulated_link(state: &Rc<RefCell<State>>) -> Link {
        Link {
            pid: if state.borrow().hdk.is_some() {
                strips::HDK
            } else {
                0xc04
            },
            io: Box::new(Simulator {
                request: [0; 90],
                state: state.clone(),
            }),
        }
    }
    fn start(state: &Rc<RefCell<State>>) -> Result<Player> {
        let mut l = simulated_link(state);
        let routes = radio::Routes::new();
        let panel = Panel::capture(&mut l, &routes)?.0;
        let mut over = Layer::new(Kind::Static, 4000);
        over.target = Some(Output::Product(l.pid));
        let layout = layout::find(l.pid, 0).unwrap();
        let id = layout.visible().next().unwrap().id;
        over.pixels = Some(Selection {
            layout: 0,
            cells: [id].into(),
        });
        over.stops.insert(0, [0, 255, 0]);
        let mut base = Layer::new(Kind::Static, 4000);
        base.stops.insert(0, [0, 0, 255]);
        let program = Program::Layers(Timeline {
            level: 10,
            layers: vec![over, base],
            ..Default::default()
        });
        let group = Group {
            pid: 0,
            slot: 0,
            token: 1,
            targets: Default::default(),
            panels: Default::default(),
            start: Instant::now(),
            replacing: Default::default(),
        };
        Player::prepare(l, &routes, &panel, &group, program, None)
    }
    #[test]
    fn independent_effects_keep_all_original_levels_including_off() -> Result<()> {
        let levels = Levels {
            override_level: None,
            scale: 100,
        };
        let values = [0, 1, 25, 127, 254, 255].map(Value::Brightness);
        for v in values {
            assert_eq!(levels.for_port(v)?, v);
        }
        let dim = Levels {
            override_level: None,
            scale: 50,
        };
        assert_eq!(dim.for_port(Value::Brightness(152))?, Value::Brightness(76));
        assert_eq!(dim.for_port(Value::Brightness(0))?, Value::Brightness(0));
        Ok(())
    }
    #[test]
    fn chroma_can_use_verified_stream_without_static_support_and_leaves_off_devices_alone()
    -> Result<()> {
        for level in [0, 131] {
            let state = Rc::new(RefCell::new(State {
                custom_only: true,
                levels: [(5, level)].into(),
                effects: [(5, vec![0, 5, 3, 0, 0, 0])].into(),
                ..Default::default()
            }));
            let mut link = simulated_link(&state);
            let routes = radio::Routes::new();
            let panel = Panel::capture(&mut link, &routes)?.0;
            let (program, group) = super::super::game::initial(link.pid);
            assert!(!panel.supports(&program));
            let mut player = Player::prepare(link, &routes, &panel, &group, program, None)?;
            let paint = crate::chroma::fixture(
                crate::chroma::Kind::Mousepad,
                serde_json::json!({"effect":"CHROMA_STATIC","param":{"color":0x123456}}),
            );
            let attached = player.attach_game(&panel, &paint);
            if level == 0 {
                assert!(attached.is_err() && state.borrow().writes.is_empty());
            } else {
                attached?;
                player.frame()?;
                assert_eq!(state.borrow().effects[&5][2], 8);
                player.restore()?;
                assert_eq!(state.borrow().effects[&5][2], 3);
                assert_eq!(state.borrow().levels[&5], level);
            }
        }
        Ok(())
    }
    fn start_game(state: &Rc<RefCell<State>>) -> Result<(Player, Panel)> {
        let routes = radio::Routes::new();
        let mut link = simulated_link(state);
        let pid = link.pid;
        let panel = Panel::capture(&mut link, &routes)?.0;
        let (program, group) = super::super::game::initial(pid);
        let mut player = Player::prepare(link, &routes, &panel, &group, program, None)?;
        let paint = crate::chroma::fixture(
            crate::chroma::Kind::Mousepad,
            serde_json::json!({"effect":"CHROMA_STATIC","param":{"color":1234}}),
        );
        player.attach_game(&panel, &paint)?;
        player.frame()?;
        assert_eq!(state.borrow().effects[&5][2], 8);
        Ok((player, panel))
    }
    #[test]
    fn chroma_studio_probe_checks_the_live_game_without_writes() -> Result<()> {
        let state = Rc::new(RefCell::new(State::default()));
        let routes = radio::Routes::new();
        let (mut player, panel) = start_game(&state)?;
        let pid = player.link.pid;
        let writes = state.borrow().writes.len();
        // Custom mode is still rejected without an owner.
        assert!(Panel::capture(&mut player.link, &routes).is_err());
        let mut bank = Bank::default();
        bank.0.insert(Output::Product(pid), player);
        assert_eq!(bank.probe(pid, &routes)?, panel);
        assert!(bank.probe(pid, &[(pid, 0xf1)].into()).is_err());
        state.borrow_mut().levels.insert(5, 120);
        assert!(bank.probe(pid, &routes).is_err());
        state.borrow_mut().levels.remove(&5);
        state.borrow_mut().external = true;
        assert!(bank.probe(pid, &routes).is_err());
        assert_eq!(state.borrow().writes.len(), writes);
        assert!(bank.tokens().next().is_none());
        state.borrow_mut().external = false;
        bank.end_games(&Default::default())?;
        assert_eq!(state.borrow().effects[&5], [0, 5, 1, 0, 0, 1, 255, 0, 0]);
        Ok(())
    }
    #[test]
    fn chroma_tracks_hardware_dimming_and_restores_only_the_original_effect() -> Result<()> {
        let state = Rc::new(RefCell::new(State {
            levels: [(5, 19)].into(),
            ..Default::default()
        }));
        let (mut player, _) = start_game(&state)?;
        state.borrow_mut().levels.insert(5, 38);
        player.verified = Instant::now() - Duration::from_secs(11);
        player.frame()?;
        assert_eq!(player.zones[&5].saved.level, Value::Brightness(38));
        assert_eq!(player.zones[&5].last.level, Value::Brightness(38));
        let mut bank = Bank::default();
        bank.0.insert(Output::Product(player.link.pid), player);
        // Stop while dimmed to zero, before the next refresh.
        state.borrow_mut().levels.insert(5, 0);
        bank.end_games(&Default::default())?;
        let s = state.borrow();
        assert_eq!(s.levels[&5], 0);
        assert_eq!(s.effects[&5], [0, 5, 1, 0, 0, 1, 255, 0, 0]);
        assert!(s.writes.iter().all(|w| w[1] != 4));
        Ok(())
    }
    #[test]
    fn a_game_that_ends_on_a_silent_device_restores_it_later() -> Result<()> {
        let state = Rc::new(RefCell::new(State::default()));
        let (player, _) = start_game(&state)?;
        let mut bank = Bank::default();
        bank.0.insert(Output::Product(player.link.pid), player);
        state.borrow_mut().silent = true;
        assert!(bank.end_games(&Default::default()).is_err());
        assert!(bank.owes_lighting());
        // Its brightness changed on the device in the meantime.
        state.borrow_mut().silent = false;
        state.borrow_mut().levels.insert(5, 38);
        bank.retry_owed(Instant::now() + owed::LONGEST);
        assert!(!bank.owes_lighting());
        let s = state.borrow();
        assert_eq!(s.effects[&5], [0, 5, 1, 0, 0, 1, 255, 0, 0]);
        assert_eq!(s.levels[&5], 38);
        assert!(s.writes.iter().all(|w| w[1] != 4));
        Ok(())
    }
    #[test]
    fn a_scene_on_some_zones_starts_over_a_game_that_is_still_owed() -> Result<()> {
        let state = Rc::new(RefCell::new(State {
            second: true,
            ..Default::default()
        }));
        let routes = radio::Routes::new();
        let (mut player, _) = start_game(&state)?;
        let pid = player.link.pid;
        let output = Output::Product(pid);
        let unit = Unit::new(pid, b"mat", 1);
        player.arrival = Some(unit);
        let mut bank = Bank::default();
        bank.0.insert(output, player);
        state.borrow_mut().silent = true;
        assert!(bank.end_games(&Default::default()).is_err());
        assert!(bank.owes_lighting());
        state.borrow_mut().silent = false;
        let panel = bank.probe(pid, &routes)?;
        let mut green = Layer::new(Kind::Static, 4000);
        green.stops.insert(0, [0, 255, 0]);
        green.mask = [5].into();
        let scene = Timeline {
            layers: vec![green],
            ..Default::default()
        };
        let group = Group {
            pid: 0,
            slot: 0,
            token: 5,
            targets: [(output, Program::Layers(scene))].into(),
            panels: [(pid, panel)].into(),
            replacing: Default::default(),
            start: Instant::now(),
        };
        crate::simulation::with_control_links(vec![simulated_link(&state)], || {
            bank.start(&group, &routes, &[(pid, unit)].into())
        })?;
        assert!(bank.tokens().eq([(output, 5)]) && !bank.owes_lighting());
        let original = |id| vec![0, id, 1, 0, 0, 1, 255, 0, 0];
        assert_eq!(state.borrow().effects[&5], [0, 5, 1, 0, 0, 1, 0, 255, 0]);
        assert_eq!(state.borrow().effects[&10], original(10));
        bank.stop(Some(5), None, None)?;
        assert_eq!(state.borrow().effects[&5], original(5));
        assert_eq!(state.borrow().levels[&5], 131);
        Ok(())
    }
    #[test]
    fn chroma_dimming_never_excuses_a_changed_layout_or_foreign_effect() -> Result<()> {
        for mismatch in [false, true] {
            let state = Rc::new(RefCell::new(State::default()));
            let (mut player, _) = start_game(&state)?;
            let writes = state.borrow().writes.len();
            state.borrow_mut().levels.insert(5, 38);
            state.borrow_mut().mismatch = mismatch;
            state.borrow_mut().external = !mismatch;
            assert!(player.restore().is_err());
            assert_eq!(state.borrow().writes.len(), writes);
        }
        Ok(())
    }
    #[test]
    fn chroma_inherits_only_unscaled_quick_frame_brightness_ownership() -> Result<()> {
        for (quick, scale) in [(true, 100), (true, 50), (false, 100)] {
            // 26 is the timeline's explicit 10% level. Matching it by
            // coincidence does not make that brightness register unowned.
            let state = Rc::new(RefCell::new(State {
                levels: [(5, 26)].into(),
                ..Default::default()
            }));
            let mut player = start(&state)?;
            if quick && let Program::Layers(t) = &mut player.program {
                t.layers[0].quick = Some(crate::studio::quick::Live::default());
            }
            player.scale = scale;
            player.frame()?;
            let pid = player.link.pid;
            let output = Output::Product(pid);
            let mut bank = Bank::default();
            bank.0.insert(output, player);
            let paint = crate::chroma::fixture(
                crate::chroma::Kind::Mousepad,
                serde_json::json!({"effect":"CHROMA_STATIC","param":{"color":1234}}),
            );
            bank.game(pid, &paint, true, &radio::Routes::new())?;
            bank.tick()?;
            let writes = state.borrow().writes.len();
            state.borrow_mut().levels.insert(5, 38);
            bank.0.get_mut(&output).unwrap().verified = Instant::now() - Duration::from_secs(11);
            if quick && scale == 100 {
                bank.tick()?;
                bank.end_games(&Default::default())?;
                assert_eq!(bank.tokens().collect::<Vec<_>>(), vec![(output, 1)]);
                bank.stop(None, None, None)?;
                assert_eq!(state.borrow().effects[&5][2], 1);
                assert!(state.borrow().writes.iter().all(|w| w[1] != 4));
            } else {
                assert!(bank.tick().is_err());
                assert_eq!(state.borrow().writes.len(), writes);
            }
            assert_eq!(state.borrow().levels[&5], 38);
        }
        Ok(())
    }
    #[test]
    fn chroma_frame_failure_releases_the_game_without_overwriting_a_foreign_effect() -> Result<()> {
        let state = Rc::new(RefCell::new(State::default()));
        let mut player = start(&state)?;
        let pid = player.link.pid;
        let out = Output::Product(pid);
        player.frame()?;
        let mut bank = Bank::default();
        bank.0.insert(out, player);
        let paint = crate::chroma::fixture(
            crate::chroma::Kind::Mousepad,
            serde_json::json!({"effect":"CHROMA_STATIC","param":{"color":1234}}),
        );
        bank.game(pid, &paint, true, &radio::Routes::new())?;
        bank.tick()?;
        assert_eq!(bank.game_owner(out), Some(paint.owner));
        let writes = state.borrow().writes.len();
        state.borrow_mut().external = true;
        bank.0.get_mut(&out).unwrap().verified = Instant::now() - Duration::from_secs(11);
        assert!(bank.tick().is_err());
        assert!(bank.take_lost().is_empty(), "another app took the lights");
        assert!(bank.game_owner(out).is_none());
        assert_eq!(state.borrow().writes.len(), writes);
        Ok(())
    }
    #[test]
    fn game_pauses_studio_preserves_raw_brightness_and_resumes_without_input_sampling() -> Result<()>
    {
        let state = Rc::new(RefCell::new(State::default()));
        let mut p = start(&state)?;
        p.frame()?;
        let original = state.borrow().writes.last().unwrap().clone();
        let level = state.borrow().levels.clone();
        let output = Output::Product(p.link.pid);
        let mut bank = Bank::default();
        bank.0.insert(output, p);
        let paint = crate::chroma::fixture(
            crate::chroma::Kind::Mousepad,
            serde_json::json!({"effect":"CHROMA_STATIC","param":{"color":0x123456}}),
        );
        bank.game(0xc04, &paint, true, &radio::Routes::new())?;
        assert!(bank.sample_keys().is_none());
        bank.tick()?;
        assert_eq!(bank.tokens().collect::<Vec<_>>(), vec![(output, 1)]);
        assert_eq!(state.borrow().levels, level);
        let frame = state.borrow().writes.last().unwrap().clone();
        assert!(frame[7..].chunks_exact(3).all(|p| p == [0x56, 0x34, 0x12]));
        let writes = state.borrow().writes.len();
        bank.tick()?;
        assert_eq!(state.borrow().writes.len(), writes);
        bank.end_games(&Default::default())?;
        assert_eq!(state.borrow().writes.last(), Some(&original));
        assert_eq!(state.borrow().levels, level);
        bank.stop(None, None, None)?;
        assert_eq!(state.borrow().levels[&5], 131);
        assert_eq!(state.borrow().effects[&5], [0, 5, 1, 0, 0, 1, 255, 0, 0]);
        Ok(())
    }
    // Reproduce the live brightness readback reported on the Basilisk:
    // 19 -> 38 while the device remains in effect 8. The simulator exercises
    // the shared matrix implementation without touching physical hardware.
    #[test]
    fn unscaled_quick_frame_follows_hardware_brightness_and_restores_only_effect() -> Result<()> {
        let state = Rc::new(RefCell::new(State {
            levels: [(5, 19)].into(),
            ..Default::default()
        }));
        let mut player = start(&state)?;
        let Program::Layers(t) = &mut player.program else {
            unreachable!()
        };
        t.layers[0].quick = Some(crate::studio::quick::Live::default());
        player.frame()?;
        assert!(player.follows_frame_levels());
        state.borrow_mut().levels.insert(5, 38);
        player.verified = Instant::now() - Duration::from_secs(11);
        player.frame()?;
        assert_eq!(player.zones[&5].saved.level, Value::Brightness(38));
        assert_eq!(player.zones[&5].last.level, Value::Brightness(38));
        // A refresh before the next periodic frame must also accept the
        // new readback, but only for this already-owned custom mode.
        state.borrow_mut().levels.insert(5, 19);
        let (panel, key, frames) = Panel::capture_playing(
            &mut player.link,
            &radio::Routes::new(),
            Some(&player.zones),
            true,
            Custom::Refuse,
        )?;
        player.check_previous(&panel, &key, &frames)?;
        assert!(Panel::capture(&mut player.link, &radio::Routes::new()).is_err());
        // Stop before another periodic tick: preserve current 38 and
        // restore only the native static effect.
        state.borrow_mut().levels.insert(5, 38);
        player.restore()?;
        let s = state.borrow();
        assert_eq!(s.levels[&5], 38);
        assert_eq!(s.effects[&5], [0, 5, 1, 0, 0, 1, 255, 0, 0]);
        assert!(s.writes.iter().all(|w| w[1] != 4));
        Ok(())
    }

    #[test]
    fn explicit_reset_recovers_custom_without_writing_brightness_or_flash() -> Result<()> {
        for supported in [false, true] {
            let state = Rc::new(RefCell::new(State {
                custom_only: !supported,
                levels: [(5, 38)].into(),
                effects: [(5, vec![0, 5, 8, 0, 0, 0])].into(),
                ..Default::default()
            }));
            let mut link = simulated_link(&state);
            let routes = radio::Routes::new();
            assert!(Panel::capture(&mut link, &routes).is_err());
            let result = super::super::reset_static_on(&mut link, &routes);
            assert_eq!(result.is_ok(), supported);
            let s = state.borrow();
            assert_eq!(s.levels[&5], 38);
            assert_eq!(s.writes.len(), supported as usize);
            assert_eq!(s.effects[&5][2], if supported { 1 } else { 8 });
        }
        Ok(())
    }

    #[test]
    fn quick_frame_still_rejects_foreign_effect_and_scaled_brightness_changes() -> Result<()> {
        for scaled in [false, true] {
            let state = Rc::new(RefCell::new(State {
                levels: [(5, 38)].into(),
                ..Default::default()
            }));
            let mut player = start(&state)?;
            let Program::Layers(t) = &mut player.program else {
                unreachable!()
            };
            t.layers[0].quick = Some(crate::studio::quick::Live::default());
            if scaled {
                player.scale = 50;
            }
            player.frame()?;
            let count = state.borrow().writes.len();
            if scaled {
                assert_eq!(state.borrow().levels[&5], 19);
                state.borrow_mut().levels.insert(5, 38);
            } else {
                state.borrow_mut().external = true;
            }
            player.verified = Instant::now() - Duration::from_secs(11);
            assert!(player.frame().is_err());
            assert!(player.restore().is_err());
            assert_eq!(state.borrow().writes.len(), count);
        }
        Ok(())
    }

    #[test]
    fn hdk_writes_only_present_leds_and_stops_before_changed_strip_counts() -> Result<()> {
        let state = Rc::new(RefCell::new(State {
            hdk: Some([16, 0, 16, 4]),
            ..Default::default()
        }));
        let mut player = start(&state)?;
        assert!(state.borrow().writes.is_empty());
        player.frame()?;
        let sent = state.borrow().writes.clone();
        let rows = sent.iter().filter(|r| r[1] == 3).collect::<Vec<_>>();
        assert_eq!(
            rows.iter().map(|r| (r[4], r[6])).collect::<Vec<_>>(),
            [(0, 15), (2, 15), (3, 3)]
        );
        // First cell in the editor maps to the end of the third strip.
        assert_eq!(&rows[1][7 + 15 * 3..], &[0, 255, 0]);
        state.borrow_mut().hdk = Some([16, 0, 16, 16]);
        player.stream.as_mut().unwrap().refresh = None;
        assert!(player.frame().is_err());
        assert_eq!(state.borrow().writes, sent);
        Ok(())
    }

    #[test]
    fn hdk_restores_original_effect_and_rejects_unknown_counts() -> Result<()> {
        let state = Rc::new(RefCell::new(State {
            hdk: Some([0, 0, 0, 0]),
            ..Default::default()
        }));
        let routes = radio::Routes::new();
        for lengths in [[0; 4], [0, 16, 17, 0]] {
            state.borrow_mut().hdk = Some(lengths);
            let panel = Panel::capture(&mut simulated_link(&state), &routes)?.0;
            assert!(panel.frame_check().is_err());
            assert!(state.borrow().writes.is_empty());
        }
        state.borrow_mut().hdk = Some([16; 4]);
        let mut player = start(&state)?;
        player.frame()?;
        player.restore()?;
        assert_eq!(state.borrow().effects[&5], [0, 5, 1, 0, 0, 1, 255, 0, 0]);
        assert_eq!(state.borrow().levels[&5], 131);
        Ok(())
    }

    #[test]
    fn custom_frame_routes_pixels_and_restores_color_and_raw_brightness() -> Result<()> {
        let state = Rc::new(RefCell::new(State::default()));
        let mut player = start(&state)?;
        player.frame()?;
        let sent = state.borrow().writes.len();
        assert_eq!(sent, 3);
        let frame = state.borrow().writes[2].clone();
        let address = layout::find(0xc04, 0)
            .unwrap()
            .visible()
            .next()
            .unwrap()
            .leds[0];
        for (column, color) in frame[7..].chunks_exact(3).enumerate() {
            assert_eq!(
                color,
                if column == address as usize {
                    [0, 255, 0]
                } else {
                    [0, 0, 255]
                }
            );
        }
        player.frame()?;
        assert_eq!(state.borrow().writes.len(), sent);
        player.restore()?;
        let s = state.borrow();
        assert_eq!(s.levels[&5], 131);
        assert_eq!(s.effects[&5], [0, 5, 1, 0, 0, 1, 255, 0, 0]);
        Ok(())
    }
    #[test]
    fn changed_geometry_foreign_effect_and_partial_start_never_receive_a_frame() -> Result<()> {
        let state = Rc::new(RefCell::new(State {
            mismatch: true,
            ..Default::default()
        }));
        assert!(start(&state).is_err());
        assert!(state.borrow().writes.is_empty());
        *state.borrow_mut() = State {
            second: true,
            partial: true,
            ..Default::default()
        };
        let mut player = start(&state)?;
        assert!(player.frame().is_err());
        player.restore()?;
        assert_eq!(state.borrow().writes.len(), 2);
        assert_eq!(state.borrow().effects[&5][2], 1);
        assert!(!state.borrow().effects.contains_key(&10));
        *state.borrow_mut() = State::default();
        let mut player = start(&state)?;
        state.borrow_mut().external = true;
        assert!(player.frame().is_err());
        player.restore()?;
        assert!(state.borrow().writes.is_empty());
        Ok(())
    }
}
