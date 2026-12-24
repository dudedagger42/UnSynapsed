//! Chroma 2.5 volatile frame output. Do not use the frame command as an
//! effect on a saved profile. It requires the live all-regions selector,
//! ownership of every region, and a validated device-specific layout.
use super::*;
use crate::link::{Delivery, Pace, Undelivered};
use crate::studio::{
    Timeline,
    layout::{self, Cell, Layout},
};

pub(super) const CUSTOM: Value = Value::Effect(8, [0; 3]);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Map {
    pub(super) id: u8,
    pub(super) frames: bool,
    /// Why frames are off although the model has a map.
    pub(super) blocked: Option<String>,
    pub(super) ports: Option<strips::Ports>,
}
pub(super) fn edition(l: &mut Link, model: u16, tx: u8) -> Option<u8> {
    if layout::find(model, 0).is_some() {
        return Some(0);
    }
    // Protocol 2.5 Get Edition Information. Only use a known layout.
    let data = l.request(tx, 0, 0x86, 3, &[]).ok()?;
    let &[id, _, ..] = data.as_slice() else {
        return None;
    };
    let id = id & 0x7f;
    let id = if id == 0 { 1 } else { id };
    layout::find(model, id).map(|_| id)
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
    let check = (|| {
        ensure!(geometry.frames, "This model has no verified frame format");
        if zones.values().any(|z| z.framed(l.pid)) {
            ensure!(
                usize::from(geometry.rows) == static_frame::ROWS
                    && usize::from(geometry.cols) == static_frame::COLUMNS,
                "Unexpected keyboard layout"
            );
            return Ok(());
        }
        ensure!(
            !external
                || ports.is_some_and(|p| {
                    (0..6).all(|i| p.physical[i] == 0 || zones.contains_key(&(26 + i as u8)))
                }),
            "Could not match every lighting port"
        );
        ensure!(
            zones.values().all(|z| z.tx == tx && z.mask & (1 << 8) != 0),
            "A zone does not list custom frames (mode 8)"
        );
        verify(l, tx, zones, geometry)
    })();
    Some(Map {
        id,
        frames: check.is_ok(),
        blocked: check.err().map(|e| format!("{e:#}")),
        ports,
    })
}

/// Bytes 3 and 4 of a region record. Captured keyboards send rows first: the
/// Blade 16 (029F) 06 10 for 6 x 16 and the Huntsman Elite (0226) 0C 17 for
/// its 9 x 23 map. Columns first is accepted too. Both orders name one grid,
/// and both numbers must match the compiled layout.
pub(super) fn dimensions(pid: u16, layout: &Layout, reported: [u8; 2]) -> bool {
    let (rows, cols) = (layout.rows, layout.cols);
    reported == [rows, cols]
        || reported == [cols, rows]
        // The Huntsman Elite has room for 12 rows. Its lights use the first nine.
        || (pid == 0x226 && reported == [12, 23] && (rows, cols) == (9, 23))
        // A real BlackWidow V4 Tenkeyless has room for 22 columns, like the
        // full-size models. Its lights use the first 18.
        || (matches!(pid, 0x2d5 | 0x2d7) && reported == [6, 22] && (rows, cols) == (6, 18))
}

fn verify(l: &mut Link, tx: u8, zones: &BTreeMap<u8, Region>, layout: &Layout) -> Result<()> {
    let raw = l.request(tx, 15, 0x80, 80, &[])?;
    let raw = crate::catalog::region_records(&raw)?;
    ensure!(
        !zones.is_empty() && raw.len() == zones.len() * 5,
        "Other lighting regions are present"
    );
    let mut seen = std::collections::BTreeSet::new();
    for r in raw.chunks_exact(5) {
        let id = r[0];
        ensure!(
            seen.insert(id) && zones.contains_key(&id) && r[2] == 3,
            "RGB region inventory changed"
        );
        if zones.len() == 1 && r[3] != 0 && r[4] != 0 {
            ensure!(
                dimensions(l.pid, layout, [r[3], r[4]]),
                "Unexpected lighting dimensions {} x {}. Expected {} rows x {} columns",
                r[3],
                r[4],
                layout.rows,
                layout.cols
            );
        }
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

pub(super) struct Stream {
    tx: u8,
    layout: std::sync::Arc<Layout>,
    ports: Option<(strips::Ports, port::OutputPort)>,
    id: u8,
    ids: Vec<u8>,
    pub(super) reactive: Option<reactive::Input>,
    last: Vec<u8>,
    refresh: Option<Instant>,
    retry: Retry,
    turn: usize,
    /// When a zone was last read to notice another controller.
    looked: Option<Instant>,
}
/// Models that get custom mode (8) again after every changed frame, because
/// they may keep the previous picture until then. Their replies are read too.
/// Every other model keeps its rows unread and its mode untouched.
fn again(pid: u16) -> Option<(u8, u8)> {
    match pid {
        // The report confirmed on a real Basilisk V3 Pro, through its receiver.
        0x00ab => Some((0x1f, 12)),
        // Experimental. A working app sends this to the Huntsman Elite, but
        // nobody has confirmed its frames by eye.
        0x0226 => Some((0xff, 12)),
        // Experimental. A BlackWidow V4 TKL showed no effects without it.
        // These repeat the report that starts its stream, wired or wireless.
        0x02d7 => Some((0x1f, 6)),
        0x02d5 => Some((0x9f, 6)),
        _ => None,
    }
}
pub(super) fn fast(pid: u16) -> bool {
    again(pid).is_some() || static_frame::playable(pid)
}
const ZONE_CHECK: Duration = Duration::from_millis(250);
/// Fast frames need more misses for the same time without contact.
pub(super) fn failures(pid: u16) -> u8 {
    if fast(pid) { 3 * FAILURES } else { FAILURES }
}
/// The full check takes long enough to see as a pause in the animation. Models
/// that select custom mode again read a zone before every changed frame, so
/// another controller is still noticed and the full check can be rarer.
pub(super) fn full_check(pid: u16) -> Duration {
    Duration::from_secs(if fast(pid) || firefly::supported(pid) {
        10
    } else {
        1
    })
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
        ensure!(
            layout.frames && panel.lighting_map() == Some((id, true)),
            "Check the lighting layout and live frame support"
        );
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
        Ok(Self {
            ports,
            reactive: None,
            layout,
            tx,
            id,
            ids: panel.zones.keys().copied().collect(),
            last: Vec::new(),
            refresh: None,
            retry: Retry::default(),
            turn: 0,
            looked: None,
        })
    }
    pub(super) fn render(&mut self, t: &Timeline, ms: u32, peak: f32) -> Result<Vec<u8>> {
        if let Some(input) = &mut self.reactive {
            input.sample()?;
        }
        self.image(|_, cell| {
            let press = self
                .reactive
                .as_ref()
                .and_then(|input| input.press(cell.key));
            t.pixel_with_press(ms, zone(cell, &self.ids), &self.layout, cell, peak, press)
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
    fn activate(&self, l: &mut Link, key: &Profile, zones: &mut BTreeMap<u8, Zone>) -> Result<()> {
        if zones.values().all(|z| z.last.color == CUSTOM && !z.foreign) {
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
        let ack = l.request(self.tx, 15, 2, 6, &[0, 0, 8, 0, 0, 0]);
        let mut all = true;
        for z in zones.values_mut() {
            // Another app's mode 8 reads the same before and after. Only the
            // reply to our own request shows that it was taken over.
            if (!z.foreign || ack.is_ok())
                && z.region.read(l).is_ok_and(|actual| {
                    actual
                        == Frame {
                            color: CUSTOM,
                            ..z.last
                        }
                })
            {
                z.last.color = CUSTOM;
                z.foreign = false;
            } else {
                all = false
            }
        }
        if !all {
            ack.context("Could not take over the lighting")?;
            bail!("This device did not confirm Studio mode on every zone.");
        }
        Ok(())
    }
    #[cfg(test)]
    pub(super) fn look_again(&mut self) {
        self.looked = None;
    }
    pub(super) fn unconfirmed(&self) -> bool {
        self.retry.unconfirmed
    }
    /// Check one zone now and then before custom mode is selected again, or it
    /// would replace an effect that someone else chose.
    fn still_ours(&mut self, l: &mut Link, zones: &BTreeMap<u8, Zone>) -> Result<()> {
        self.turn = self.turn.wrapping_add(1);
        let zone = zones
            .values()
            .nth(self.turn % zones.len().max(1))
            .context("No lighting zones")?;
        let color = zone.region.color().read_at(l, 0).map_err(|e| {
            let reason = format!("Could not check zone {}: {e:#}", zone.region.id);
            anyhow::Error::from(Undelivered(reason))
        })?;
        ensure!(
            color == CUSTOM,
            "Zone {} changed in another controller. It now shows {}",
            zone.region.id,
            color.display()
        );
        Ok(())
    }
    pub(super) fn update(
        &mut self,
        l: &mut Link,
        key: &Profile,
        zones: &mut BTreeMap<u8, Zone>,
        image: Vec<u8>,
        level: Option<Levels>,
        full: bool,
    ) -> Result<()> {
        if let Some(zone) = zones.values_mut().find(|z| z.region.framed(l.pid)) {
            return self.keyboard(l, key, zone, image, level, full);
        }
        let refresh = full
            || self
                .refresh
                .is_none_or(|t| t.elapsed() >= full_check(l.pid));
        if refresh {
            let regions = zones.iter().map(|(&id, z)| (id, z.region)).collect();
            ensure!(
                probe(l, &regions)
                    == Some(Map {
                        id: self.id,
                        frames: true,
                        blocked: None,
                        ports: self.ports.as_ref().map(|(p, _)| *p)
                    }),
                "Lighting layout changed"
            );
        }
        self.activate(l, key, zones)?;
        for z in zones.values_mut() {
            let level = match &level {
                Some(level) => level.for_port(z.saved.level)?,
                None => z.last.level,
            };
            if refresh || z.last.level != level {
                z.put(
                    l,
                    key,
                    Frame {
                        level,
                        color: CUSTOM,
                    },
                )?;
            }
        }
        if let Some((p, device)) = &self.ports {
            if refresh || self.last != image {
                device.send(p, &image)?;
                self.last = image;
                self.refresh = Some(Instant::now())
            }
            return Ok(());
        }
        let sent = self.send(l, key, zones, &image, refresh);
        if !self.retry.accept(sent, failures(l.pid))? {
            // Some rows may be missing, so nothing on the device is known.
            self.last.clear();
            return Ok(());
        }
        self.last = image;
        if refresh {
            self.refresh = Some(Instant::now())
        }
        Ok(())
    }
    /// A keyboard that takes whole frames and never reports its colors.
    fn keyboard(
        &mut self,
        l: &mut Link,
        key: &Profile,
        zone: &mut Zone,
        image: Vec<u8>,
        level: Option<Levels>,
        full: bool,
    ) -> Result<()> {
        let level = match level {
            Some(level) => level.for_port(zone.saved.level)?,
            None => zone.last.level,
        };
        let target = Frame {
            level,
            color: CUSTOM,
        };
        if full || zone.last != target {
            zone.put(l, key, target)?;
        }
        if !full && self.last == image {
            return Ok(());
        }
        key.check(l, false)?;
        // The first frame and a still picture use the pace confirmed on a
        // keyboard. Only a moving picture needs the fast one.
        let moving = !self.last.is_empty() && self.last != image;
        let sent = static_frame::send_keys(l, &image, moving);
        if self.retry.accept(sent, failures(l.pid))? {
            self.last = image;
            zone.foreign = false;
        } else {
            self.last.clear();
        }
        Ok(())
    }
    fn send(
        &mut self,
        l: &mut Link,
        key: &Profile,
        zones: &BTreeMap<u8, Zone>,
        image: &[u8],
        refresh: bool,
    ) -> Result<Delivery> {
        let stride = self.layout.cols as usize * 3;
        let mut guard = Instant::now();
        let again = again(l.pid);
        let mut sent = None;
        for (i, row) in image.chunks_exact(stride).enumerate() {
            if !refresh && self.last.get(i * stride..(i + 1) * stride) == Some(row) {
                continue;
            }
            if guard.elapsed() >= Duration::from_millis(60) {
                key.check(l, false)?;
                guard = Instant::now();
            }
            let delivery = if again.is_some() {
                l.lighting_row(self.tx, i as u8, row)?
            } else {
                l.unread_row(self.tx, i as u8, row, Duration::from_millis(1))?;
                Delivery::Confirmed
            };
            sent = sent.max(Some(delivery));
        }
        if let (Some((tx, len)), Some(rows)) = (again, sent) {
            // Each look costs several milliseconds. Once in a while is enough
            // to notice another controller, and a full frame always looks.
            if refresh || self.looked.is_none_or(|t| t.elapsed() >= ZONE_CHECK) {
                self.still_ours(l, zones)?;
                self.looked = Some(Instant::now());
            }
            let shown = l
                .lighting_report(tx, 15, 2, len, &[0, 0, 8], Pace::Commit)
                .context("Lighting frame was not shown")?;
            sent = Some(rows.max(shown));
        }
        Ok(sent.unwrap_or(match self.retry.unconfirmed {
            true => Delivery::Unconfirmed,
            false => Delivery::Confirmed,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        link::Transport,
        studio::{Layer, layout::Selection},
    };
    use std::{cell::RefCell, rc::Rc};
    #[derive(Default)]
    struct State {
        mismatch: bool,
        custom_only: bool,
        partial: bool,
        external: bool,
        second: bool,
        levels: BTreeMap<u8, u8>,
        effects: BTreeMap<u8, Vec<u8>>,
        writes: Vec<Vec<u8>>,
    }
    struct Simulator {
        request: [u8; 90],
        state: Rc<RefCell<State>>,
    }
    impl Transport for Simulator {
        fn send(&mut self, b: &[u8; 90]) -> Result<()> {
            assert_eq!(b[1], 31);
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
                (15, 2..=4) => vec![],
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
            pid: 0xc04,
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
            takeover: false,
        };
        Player::prepare(l, &routes, &panel, &group, program, None)
    }
    #[test]
    fn only_four_connections_select_custom_mode_again() {
        let found: Vec<_> = PRODUCTS
            .keys()
            .copied()
            .filter(|&pid| again(pid).is_some())
            .collect();
        assert_eq!(found, [0x00ab, 0x0226, 0x02d5, 0x02d7]);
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
    #[test]
    fn chroma_studio_probe_checks_the_live_game_without_writes() -> Result<()> {
        let state = Rc::new(RefCell::new(State::default()));
        let routes = radio::Routes::new();
        let mut link = simulated_link(&state);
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
        let writes = state.borrow().writes.len();
        // Without an owner it is foreign, and a second game cannot take it.
        let unowned = Panel::capture(&mut player.link, &routes)?.0;
        assert_eq!(unowned.takeover(), Some(Takeover::KeepsLast));
        let (program, group) = super::super::game::initial(pid);
        let second = Player::prepare(
            simulated_link(&state),
            &routes,
            &unowned,
            &group,
            program,
            None,
        );
        assert!(
            second
                .err()
                .unwrap()
                .to_string()
                .contains("another app's lighting")
        );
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
        bank.tick_all()?;
        assert_eq!(bank.game_owner(out), Some(paint.owner));
        let writes = state.borrow().writes.len();
        state.borrow_mut().external = true;
        bank.0.get_mut(&out).unwrap().verified = Instant::now() - Duration::from_secs(2);
        assert!(bank.tick_all().is_err());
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
        bank.tick_all()?;
        assert_eq!(bank.tokens().collect::<Vec<_>>(), vec![(output, 1)]);
        assert_eq!(state.borrow().levels, level);
        let frame = state.borrow().writes.last().unwrap().clone();
        assert!(frame[7..].chunks_exact(3).all(|p| p == [0x56, 0x34, 0x12]));
        let writes = state.borrow().writes.len();
        bank.tick_all()?;
        assert_eq!(state.borrow().writes.len(), writes);
        bank.end_games(&Default::default())?;
        assert_eq!(state.borrow().writes.last(), Some(&original));
        assert_eq!(state.borrow().levels, level);
        bank.stop(None, None, None)?;
        assert_eq!(state.borrow().levels[&5], 131);
        assert_eq!(state.borrow().effects[&5], [0, 5, 1, 0, 0, 1, 255, 0, 0]);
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
