//! Volatile lighting on catalog devices. The catalog only authorizes a
//! capability query. The device must advertise every region and effect we
//! will use, including the exact effect needed to restore the user's colors.
pub mod adaptive;
mod ambient;
pub mod check;
mod cooler;
mod matrix;
mod port;
pub mod rivals;
#[cfg(test)]
mod streams;
#[cfg(test)]
mod takeover;
use super::hanbo;
use super::strips;
use super::system::static_frame;
use super::{Control, Link, PRODUCTS, Readings, Session, Value, effect_control, onboard, regions};
use crate::{
    meter,
    model::{Light, Slot},
    pairing::radio,
    studio::{Group, Kind, Output, Program},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Region {
    tx: u8,
    id: u8,
    mask: u16,
}
impl Region {
    fn level(self) -> Control {
        Control::Zone {
            tx: self.tx,
            zone: self.id,
        }
    }
    fn color(self) -> Control {
        Control::Effect {
            tx: self.tx,
            zone: self.id,
            mask: self.mask,
        }
    }
    /// The firmware reports effects here without showing them. Its color
    /// is sent as a whole frame and can never be read back.
    fn framed(self, pid: u16) -> bool {
        static_frame::live(pid, self.level())
    }
    fn read(self, l: &mut Link) -> Result<Frame> {
        let level = self.level().read_at(l, 0)?;
        if self.framed(l.pid) {
            return Ok(Frame {
                level,
                color: matrix::CUSTOM,
            });
        }
        let color = self.color().read_at(l, 0)?;
        ensure!(
            color == matrix::CUSTOM || super::presets::supported(self.mask, color),
            "Zone {} needs a restorable quick effect",
            self.id
        );
        Ok(Frame { level, color })
    }
    /// The effect kept in an onboard profile. Never a guess or a default.
    fn stored(self, l: &mut Link, slot: Option<u8>) -> Option<Value> {
        if self.framed(l.pid) {
            return None;
        }
        let color = self.color().read_at(l, slot?).ok()?;
        (color != matrix::CUSTOM && super::presets::supported(self.mask, color)).then_some(color)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panel {
    pub pid: u16,
    receiver: Option<u16>,
    zones: BTreeMap<u8, Region>,
    map: Option<matrix::Map>,
    wiring: Option<Box<strips::Wiring>>,
    // Zones showing custom lighting (mode 8) that UnSynapsed did not start,
    // with the effect stored in the active profile when it can be read.
    foreign: BTreeMap<u8, Option<Value>>,
}
/// Another program, or a frame it left behind, owns the live lighting. Its
/// picture cannot be read back, so replacing it needs the user's consent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takeover {
    /// Stopping returns every zone to the effect stored in the active profile.
    StoredEffect,
    /// No stored effect can be read. Stopping leaves the last picture.
    KeepsLast,
    /// This keyboard never reports what it shows, whoever set it.
    Unreadable,
}
impl Takeover {
    pub fn notice(self) -> &'static str {
        match self {
            Self::StoredEffect => {
                "This device is showing custom lighting from another app. UnSynapsed cannot read it back or restore it. When you stop, the effect saved in the active onboard profile is shown instead. Close other lighting apps first."
            }
            Self::KeepsLast => {
                "This device is showing custom lighting from another app. UnSynapsed cannot read it back or restore it, and no saved effect could be read. When you stop, the last colors stay until you choose another effect or reconnect the device. Close other lighting apps first."
            }
            Self::Unreadable => {
                "This keyboard cannot report its current colors, so UnSynapsed cannot restore them. It shows one color at a time on the whole keyboard. When you stop, the last color stays until you choose another one or the computer sleeps."
            }
        }
    }
}
fn addresses(pid: u16) -> impl Iterator<Item = u8> {
    PRODUCTS
        .get(&pid)
        .into_iter()
        .filter(|p| !p.dedicated() && p.variant != "Shared")
        .flat_map(|p| p.controls.iter())
        .filter_map(|c| {
            if let Control::Chroma(tx) = c {
                Some(*tx)
            } else {
                None
            }
        })
}
pub fn candidate(pid: u16) -> bool {
    pid == hanbo::PID || addresses(pid).next().is_some()
}
fn open(pid: u16, routes: &radio::Routes) -> Result<Link> {
    ensure!(candidate(pid), "No Chroma discovery endpoint");
    radio::controls(pid, routes)
}

impl Panel {
    pub fn probe(pid: u16, routes: &radio::Routes) -> Result<Self> {
        if pid == hanbo::PID {
            hanbo::Lights::open(None)?;
            return Ok(cooler::panel());
        }
        let mut l = open(pid, routes)?;
        Ok(Self::capture(&mut l, routes)?.0)
    }
    fn capture(
        l: &mut Link,
        routes: &radio::Routes,
    ) -> Result<(Self, Profile, BTreeMap<u8, Frame>)> {
        Self::capture_playing(l, routes, None)
    }
    fn capture_playing(
        l: &mut Link,
        routes: &radio::Routes,
        prior: Option<&Player>,
    ) -> Result<(Self, Profile, BTreeMap<u8, Frame>)> {
        let pid = l.pid;
        let key = Profile::current(l)?;
        let mut zones = BTreeMap::new();
        let mut original = BTreeMap::new();
        let mut foreign = BTreeMap::new();
        for tx in addresses(pid) {
            for region in regions(l, tx)? {
                let Control::Zone { zone, .. } = region else {
                    bail!("Invalid region")
                };
                let Control::Effect { mask, .. } = effect_control(l, tx, zone)? else {
                    bail!("Invalid effect list")
                };
                let r = Region { tx, id: zone, mask };
                ensure!(zones.insert(zone, r).is_none(), "Ambiguous lighting zone");
                let frame = r.read(l)?;
                if frame.color == matrix::CUSTOM
                    && prior
                        .and_then(|p| p.zones.get(&zone))
                        .is_none_or(|z| z.foreign || z.last != frame)
                {
                    foreign.insert(zone, r.stored(l, key.id()));
                }
                original.insert(zone, frame);
            }
        }
        ensure!(!zones.is_empty(), "No restorable zone");
        let map = matrix::probe(l, &zones);
        key.check(l, true)?;
        Ok((
            Self {
                pid,
                receiver: routes.get(&pid).copied(),
                map,
                wiring: None,
                foreign,
                zones,
            },
            key,
            original,
        ))
    }
    pub fn with_cables(mut self, values: Option<&crate::product::Preferences>) -> Self {
        if strips::spec(self.pid).is_some()
            && let Some(values) = values
        {
            self.wiring = Some(Box::new(strips::Wiring::get(values)));
        }
        self
    }
    pub fn port_map(&self) -> Option<crate::studio::layout::Layout> {
        let p = self.map.as_ref()?.ports.as_ref()?;
        self.wiring
            .as_deref()
            .unwrap_or(&strips::Wiring::default())
            .layout(self.pid, Some(p))
            .ok()
    }
    pub fn lighting_map(&self) -> Option<(u8, bool)> {
        self.map.as_ref().map(|m| (m.id, m.frames))
    }
    /// The live lighting belongs to another program. Playing needs consent.
    pub fn takeover(&self) -> Option<Takeover> {
        (!self.foreign.is_empty()).then(|| {
            let framed = |id: &u8| self.zones.get(id).is_some_and(|r| r.framed(self.pid));
            if self.foreign.keys().all(framed) {
                Takeover::Unreadable
            } else if self.foreign.values().all(Option::is_some) {
                Takeover::StoredEffect
            } else {
                Takeover::KeepsLast
            }
        })
    }
    /// Why individual lights are unavailable on a device with a known map.
    pub fn frames_blocked(&self) -> Option<&str> {
        self.map.as_ref()?.blocked.as_deref()
    }
    /// The layout to stream for this timeline. A traveling effect on the
    /// whole device needs individual lights. A zone has only one color.
    pub(crate) fn stream_layout(&self, t: &crate::studio::Timeline) -> Option<u8> {
        t.matrix_layout().or_else(|| {
            let (id, true) = self.lighting_map()? else {
                return None;
            };
            (strips::spec(self.pid).is_none()
                && t.spatial()
                && !t.layers.iter().any(|l| l.quick.is_some())
                && self.zones.keys().all(|zone| t.uses(*zone)))
            .then_some(id)
        })
    }
    pub fn labels(&self) -> impl Iterator<Item = (u8, &'static str)> + '_ {
        self.zones.values().map(|r| {
            (
                r.id,
                if self.pid == hanbo::PID {
                    cooler::label(r.id)
                } else {
                    r.color().label().trim_end_matches(" effect")
                },
            )
        })
    }
    pub fn supports(&self, program: &Program) -> bool {
        match program {
            Program::Preset(l) => {
                l.effect <= 3
                    && !(l.effect == 2 && l.random)
                    && (l.effect <= 1 || !self.zones.values().any(|r| r.framed(self.pid)))
                    && l.level <= 100
                    && self.zones.values().all(|r| r.mask & (1 << l.effect) != 0)
            }
            Program::Layers(t) => {
                program.supports(false)
                    && !t
                        .layers
                        .iter()
                        .any(|l| l.enabled() && l.kind == Kind::Battery)
                    && self.zones.keys().any(|id| t.uses(*id))
                    && if let Some(id) = self.stream_layout(t) {
                        self.lighting_map() == Some((id, true))
                            && (strips::spec(self.pid).is_none()
                                || self.port_map().is_some_and(|m| {
                                    let present = m.all();
                                    t.layers
                                        .iter()
                                        .filter_map(|l| l.pixels.as_ref())
                                        .all(|s| s.cells.is_subset(&present))
                                }))
                            && t.layers.iter().all(|l| {
                                l.target.is_none_or(|out| {
                                    out == Output::Product(PRODUCTS[&self.pid].model)
                                })
                            })
                    } else {
                        self.zones
                            .values()
                            .filter(|r| t.uses(r.id))
                            .all(|r| r.mask & 2 != 0)
                    }
            }
        }
    }
}

#[derive(PartialEq, Eq, Debug)]
struct Profile(Option<(Slot, bool)>);
impl Profile {
    fn current(l: &mut Link) -> Result<Self> {
        Ok(Self(
            onboard::baseline(l)?
                .map(|id| onboard::active_key(l, id))
                .transpose()?,
        ))
    }
    fn id(&self) -> Option<u8> {
        self.0.as_ref().map(|k| k.0.id)
    }
    fn check(&self, l: &mut Link, full: bool) -> Result<()> {
        if full {
            ensure!(*self == Self::current(l)?, "Lighting profile changed");
            Ok(())
        } else {
            onboard::guard(l, self.id())
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Frame {
    level: Value,
    color: Value,
}
impl Frame {
    fn from_light(light: Light) -> Self {
        let rgb = if matches!(light.effect, 1 | 2) {
            light.rgb
        } else {
            [0; 3]
        };
        Self {
            color: Value::Effect(light.effect, rgb),
            level: Value::Brightness(((u16::from(light.brightness()) * 255 + 50) / 100) as u8),
        }
    }
}
struct Zone {
    region: Region,
    saved: Frame,
    last: Frame,
    // Still another program's custom lighting. Cleared by the first
    // confirmed write, so an abandoned start never replaces it.
    foreign: bool,
}
impl Zone {
    fn put(&mut self, l: &mut Link, key: &Profile, target: Frame) -> Result<()> {
        let r = self.region;
        ensure!(
            r.read(l)? == self.last,
            "Zone {} changed in another controller",
            r.id
        );
        for (control, next) in [(r.color(), target.color), (r.level(), target.level)] {
            let mut expected = self.last;
            let part = if control == r.color() {
                &mut expected.color
            } else {
                &mut expected.level
            };
            if *part == next {
                continue;
            }
            let before = std::mem::replace(part, next);
            key.check(l, false)?;
            let ack = control.write_at(l, 0, before, next);
            // A lost acknowledgement can still be a confirmed write.
            // Only a complete echo authorizes a later restore.
            match r.read(l) {
                Ok(current) if current == expected => {
                    self.last = expected;
                    self.foreign &= control != r.color();
                }
                reply => {
                    ack?;
                    reply?;
                    bail!("Zone {} did not confirm the live effect", r.id)
                }
            }
        }
        Ok(())
    }
}
struct Player {
    link: Link,
    key: Profile,
    zones: BTreeMap<u8, Zone>,
    token: u64,
    program: Program,
    start: Instant,
    verified: Instant,
    scale: u8,
    meter: Option<meter::Meter>,
    ambient: ambient::Ambient,
    stream: Option<matrix::Stream>,
    // The last whole-keyboard color on a model without readable effects.
    keyboard: Option<[u8; 3]>,
}
impl Player {
    fn prepare(
        mut link: Link,
        routes: &radio::Routes,
        panel: &Panel,
        group: &Group,
        program: Program,
        prior: Option<&Self>,
    ) -> Result<Self> {
        let (mut fresh, key, original) = Panel::capture_playing(&mut link, routes, prior)?;
        if let Some(w) = &panel.wiring {
            w.validate(fresh.pid)?;
            fresh.wiring = Some(w.clone());
        }
        let foreign = std::mem::take(&mut fresh.foreign);
        ensure!(
            Panel {
                foreign: BTreeMap::new(),
                ..panel.clone()
            } == fresh
                && fresh.supports(&program),
            "Lighting capabilities changed. Check the device again."
        );
        ensure!(
            foreign.is_empty() || group.takeover,
            "The current lighting cannot be restored. Confirm the takeover in Studio first."
        );
        ensure!(
            foreign.is_empty() || foreign == panel.foreign,
            "The other app's lighting or the saved effect changed. Check the device again."
        );
        if let Some(old) = prior {
            ensure!(
                old.link.pid == link.pid
                    && old.key == key
                    && old
                        .zones
                        .iter()
                        .all(|(id, z)| original.get(id) == Some(&z.last)),
                "The previous scene changed. Stop it before replacing it."
            );
        }
        let stream = matrix::Stream::create(&fresh, &program)?;
        let mut zones = BTreeMap::new();
        for (id, region) in fresh.zones {
            if stream.is_none() && matches!(&program,Program::Layers(t) if !t.uses(id)) {
                continue;
            }
            let last = original[&id];
            let saved = prior.and_then(|p| p.zones.get(&id)).map_or(
                Frame {
                    color: foreign.get(&id).copied().flatten().unwrap_or(last.color),
                    ..last
                },
                |z| z.saved,
            );
            zones.insert(
                id,
                Zone {
                    region,
                    saved,
                    last,
                    foreign: foreign.contains_key(&id),
                },
            );
        }
        let meter = program.audio().then(meter::open).transpose()?;
        Ok(Self {
            link,
            key,
            zones,
            token: group.token,
            program,
            start: group.start,
            meter,
            ambient: Default::default(),
            stream,
            keyboard: None,
            verified: Instant::now(),
            scale: 100,
        })
    }
    fn frame(&mut self) -> Result<()> {
        let full = self.verified.elapsed() >= Duration::from_secs(1);
        self.key.check(&mut self.link, full)?;
        if full {
            self.verified = Instant::now();
        }
        let peak = self
            .meter
            .as_mut()
            .map(meter::Meter::peak)
            .transpose()?
            .unwrap_or(0.);
        self.ambient.refresh(&mut self.program)?;
        let elapsed = self.start.elapsed().as_millis();
        if let (Some(stream), Program::Layers(t)) = (&mut self.stream, &self.program) {
            let data = stream.render(t, (elapsed % u128::from(t.length)) as u32, peak)?;
            let raw = ((u16::from(t.level) * 255 + 50) / 100) as u8;
            let level = matrix::Levels {
                override_level: (!t.layers.iter().any(|l| l.quick.is_some())).then_some(raw),
                scale: self.scale,
            };
            return stream.update(
                &mut self.link,
                &self.key,
                &mut self.zones,
                data,
                level,
                full,
            );
        }
        for (i, (&id, zone)) in self.zones.iter_mut().enumerate() {
            let light = match &self.program {
                Program::Preset(light) => *light,
                Program::Layers(t) => Light {
                    effect: 1,
                    level: t.level,
                    rgb: t.sample((elapsed % u128::from(t.length)) as u32, id, i, None, peak)?,
                    ..Default::default()
                },
            };
            let mut frame = Frame::from_light(light);
            if matches!(&self.program,Program::Layers(t) if t.layers.iter().any(|l|l.quick.is_some()))
            {
                frame.level = zone.saved.level;
            }
            if let Value::Brightness(level) = frame.level {
                frame.level = Value::Brightness(adaptive::scale(level, self.scale));
            }
            let framed = zone.region.framed(self.link.pid);
            let color = frame.color;
            if framed {
                frame.color = matrix::CUSTOM;
            }
            if full || zone.last != frame {
                zone.put(&mut self.link, &self.key, frame)?;
            }
            if framed
                && let Value::Effect(_, rgb) = color
                && (full || self.keyboard != Some(rgb))
            {
                self.key.check(&mut self.link, false)?;
                static_frame::send(&mut self.link, rgb, true)?;
                self.keyboard = Some(rgb);
                zone.foreign = false;
            }
        }
        Ok(())
    }
    fn restore(mut self) -> Result<()> {
        self.key.check(&mut self.link, true)?;
        let mut error = None;
        for zone in self.zones.values_mut() {
            let mut target = zone.saved;
            // Custom frames cannot be replayed. Restore the level alone.
            if zone.foreign || target.color == matrix::CUSTOM {
                target.color = zone.last.color;
            }
            if target != zone.last
                && let Err(e) = zone.put(&mut self.link, &self.key, target)
            {
                error = Some(e);
            }
        }
        error.map_or(Ok(()), Err)
    }
    fn original(&self, c: Control, value: &mut Value) {
        for zone in self.zones.values() {
            if c == zone.region.level() && *value == zone.last.level {
                *value = zone.saved.level;
            }
            if c == zone.region.color() && *value == zone.last.color {
                *value = zone.saved.color;
            }
        }
    }
}
/// Devices that did not start, each with its own reason.
pub type Failures = BTreeMap<Output, String>;
const INTERRUPTED: &str = "Scene interrupted. Check device lighting";
pub fn describe(failed: &Failures) -> String {
    failed
        .iter()
        .map(|(t, reason)| format!("{}: {reason}", t.name()))
        .collect::<Vec<_>>()
        .join("\n")
}
#[derive(Default)]
pub struct Bank(BTreeMap<Output, Player>, Option<Box<cooler::Cooler>>);
impl Bank {
    pub fn relinquish(&mut self) {
        self.0.clear();
        if let Some(mut cooler) = self.1.take() {
            cooler.relinquish();
        }
    }
    pub fn tokens(&self) -> impl Iterator<Item = (Output, u64)> + '_ {
        self.0
            .iter()
            .map(|(t, p)| (*t, p.token))
            .chain(self.1.iter().map(|c| (cooler::TARGET, c.token)))
    }
    /// Inspect a device without mistaking our own scene for another app's.
    pub fn inspect(&self, pid: u16, routes: &radio::Routes) -> Result<Panel> {
        match self.0.values().find(|p| p.link.pid == pid) {
            Some(player) => {
                let mut l = open(pid, routes)?;
                Ok(Panel::capture_playing(&mut l, routes, Some(player))?.0)
            }
            None => Panel::probe(pid, routes),
        }
    }
    pub fn animated(&self) -> bool {
        self.1.is_some()
            || self
                .0
                .values()
                .any(|p| matches!(p.program, Program::Layers(_)))
    }
    pub fn retain(&mut self, ids: &[u16]) {
        self.0.retain(|_, p| ids.contains(&p.link.pid));
        if !ids.contains(&hanbo::PID) {
            self.1 = None
        }
    }
    pub fn overlay(&self, pid: u16, session: &mut Session, rows: &mut Readings) {
        let Some(p) = self
            .0
            .values()
            .find(|p| p.link.pid == pid && p.key.id() == session.2)
        else {
            return;
        };
        if let Some((l, allowed)) = &mut session.0
            && l.pid == pid
        {
            for (c, v) in allowed {
                p.original(*c, v);
            }
            for (c, v) in rows {
                if let Ok(v) = v {
                    p.original(*c, v);
                }
            }
        }
    }
    /// Start every device that can start. Returns the others with a reason.
    pub fn start(&mut self, group: &Group, routes: &radio::Routes) -> Result<Failures> {
        self.start_with(group, routes, |pid| open(pid, routes))
    }
    fn start_with(
        &mut self,
        group: &Group,
        routes: &radio::Routes,
        open: impl Fn(u16) -> Result<Link>,
    ) -> Result<Failures> {
        ensure!(
            group.token != 0 && !group.targets.is_empty(),
            "No lighting destination"
        );
        let mut failed = Failures::new();
        let mut next = BTreeMap::new();
        let mut lights = None;
        for (&target, program) in &group.targets {
            let Output::Product(model) = target else {
                continue;
            };
            let prepared = (|| -> Result<()> {
                let panel = group.panels.get(&model).context("Inspect lighting first")?;
                if target == cooler::TARGET {
                    lights = Some(Box::new(cooler::Cooler::prepare(
                        self.1.as_deref(),
                        panel,
                        group,
                        program,
                    )?));
                    return Ok(());
                }
                let prior = self.0.get(&target);
                ensure!(
                    PRODUCTS.get(&panel.pid).is_some_and(|p| p.model == model)
                        && prior.map(|p| p.token) == group.replacing.get(&target).copied()
                        && prior.is_none_or(|p| p.token != group.token),
                    "The lighting target changed."
                );
                let p = Player::prepare(
                    open(panel.pid)?,
                    routes,
                    panel,
                    group,
                    program.clone(),
                    prior,
                )?;
                next.insert(target, p);
                Ok(())
            })();
            if let Err(e) = prepared {
                failed.insert(target, format!("{e:#}"));
            }
        }
        for (t, mut player) in next {
            let attempt = (|| {
                if let Some(mut old) = self.0.remove(&t) {
                    old.zones.retain(|id, _| !player.zones.contains_key(id));
                    old.restore()?;
                }
                player.frame()
            })();
            match attempt {
                Ok(()) => {
                    self.0.insert(t, player);
                }
                Err(e) => {
                    let e = if player.restore().is_err() {
                        e.context(INTERRUPTED)
                    } else {
                        e
                    };
                    failed.insert(t, format!("{e:#}"));
                }
            }
        }
        if let Some(mut scene) = lights {
            match scene.activate(self.1.as_deref_mut()) {
                Ok(()) => self.1 = Some(scene),
                Err(e) => {
                    let before = self.1.take().map(|mut v| v.stop()).transpose();
                    let e = if scene.stop().is_err() || before.is_err() {
                        e.context(INTERRUPTED)
                    } else {
                        e
                    };
                    failed.insert(cooler::TARGET, format!("{e:#}"));
                }
            }
        }
        Ok(failed)
    }
    pub fn stop(
        &mut self,
        token: Option<u64>,
        target: Option<Output>,
        pid: Option<u16>,
    ) -> Result<()> {
        let mut error = None;
        if target.is_none_or(|t| t == cooler::TARGET)
            && pid.is_none_or(|n| n == hanbo::PID)
            && let Some(mut l) = self.1.take_if(|p| token.is_none_or(|t| p.token == t))
        {
            error = l.stop().err();
        }
        for (t, p) in self.0.extract_if(.., |t, p| {
            target.is_none_or(|o| o == *t)
                && token.is_none_or(|id| p.token == id)
                && pid.is_none_or(|id| p.link.pid == id)
        }) {
            if let Err(e) = p.restore() {
                error = Some(e.context(format!("Stopped lighting for {}", t.name())));
            }
        }
        error.map_or(Ok(()), Err)
    }
    /// One failed device stops alone. Every failure is reported.
    pub fn tick(&mut self) -> Result<()> {
        let mut errors = Vec::new();
        let mut unrestored = Vec::new();
        let check = "Check device lighting before playing again";
        if let Some(l) = self.1.as_mut()
            && let Err(e) = l.frame()
        {
            errors.push(format!("{:#}", e.context("Stopped cooler lighting")));
            if let Err(e) = l.stop() {
                unrestored.push(format!("{:#}", e.context(check)));
            }
            self.1 = None;
        }
        for (t, p) in self.0.extract_if(.., |t, p| match p.frame() {
            Ok(()) => false,
            Err(e) => {
                let e = e.context(format!("Stopped lighting for {}", t.name()));
                errors.push(format!("{e:#}"));
                true
            }
        }) {
            if let Err(e) = p.restore() {
                let e = e.context(format!("{}. {check}", t.name()));
                unrestored.push(format!("{e:#}"));
            }
        }
        errors.append(&mut unrestored);
        ensure!(errors.is_empty(), "{}", errors.join("\n"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::tests::fake, studio::Timeline};
    pub(super) fn fixture() -> Result<(Group, Panel, Player)> {
        let routes = radio::Routes::new();
        let mut l = fake(0xf2c);
        let (panel, _, _) = Panel::capture(&mut l, &routes)?;
        assert_eq!(
            panel.labels().map(|(id, _)| id).collect::<Vec<_>>(),
            [26, 28]
        );
        let mut t = Timeline {
            level: 10,
            ..Default::default()
        };
        t.layers[0].mask.insert(26);
        let program = Program::Layers(t);
        let group = Group {
            pid: 0,
            slot: 0,
            token: 7,
            targets: BTreeMap::from([(Output::Product(l.pid), program.clone())]),
            panels: BTreeMap::from([(l.pid, panel.clone())]),
            start: Instant::now(),
            replacing: BTreeMap::new(),
            takeover: false,
        };
        let player = Player::prepare(l, &routes, &panel, &group, program, None)?;
        Ok((group, panel, player))
    }
    #[test]
    fn timeline_output_uses_only_selected_advertised_zones_and_editors_keep_original_raw_values()
    -> Result<()> {
        let (_, panel, mut p) = fixture()?;
        assert_eq!(p.zones.len(), 1);
        let region = panel.zones[&26];
        let original = p.zones[&26].saved;
        let other = panel.zones[&28].read(&mut p.link)?;
        p.frame()?;
        let mut now = region.read(&mut p.link)?;
        assert_eq!(now.level, Value::Brightness(26));
        assert_eq!(other, panel.zones[&28].read(&mut p.link)?);
        assert_eq!(original.level, Value::Brightness(127));
        p.original(region.level(), &mut now.level);
        p.original(region.color(), &mut now.color);
        assert_eq!(original, now);
        let mut bank = Bank::default();
        let t = Output::Product(panel.pid);
        bank.0.insert(t, p);
        bank.stop(Some(1), None, None)?;
        bank.stop(Some(7), Some(Output::Mouse), None)?;
        assert_eq!(bank.tokens().collect::<Vec<_>>(), [(t, 7)]);
        bank.stop(Some(7), Some(t), None)?;
        assert!(bank.0.is_empty());
        Ok(())
    }
    #[test]
    fn unsupported_effects_do_not_play_and_external_levels_are_not_overwritten() -> Result<()> {
        let (_, panel, mut p) = fixture()?;
        let r = panel.zones[&26];
        assert!(!panel.supports(&Program::Preset(Light {
            effect: 2,
            ..Default::default()
        })));
        p.frame()?;
        r.level().write_at(
            &mut p.link,
            0,
            Value::Brightness(26),
            Value::Brightness(230),
        )?;
        let zone = p.zones.get_mut(&26).unwrap();
        assert!(zone.put(&mut p.link, &p.key, zone.saved).is_err());
        assert_eq!(r.read(&mut p.link)?.level, Value::Brightness(230));
        Ok(())
    }
    #[test]
    fn live_preset_restore_is_exact_and_rejects_unknown_options() -> Result<()> {
        let mut l = fake(0xa4);
        let (panel, profile, values) = Panel::capture(&mut l, &Default::default())?;
        let r = panel.zones[&10];
        let saved = values[&10];
        let mut z = Zone {
            region: r,
            last: saved,
            saved,
            foreign: false,
        };
        z.put(&mut l, &profile, Frame::from_light(Light::default()))?;
        assert_ne!(saved, r.read(&mut l)?);
        z.put(&mut l, &profile, saved)?;
        assert_eq!(saved, r.read(&mut l)?);
        l.request(r.tx, 15, 2, 6, &[0, 10, 3, 1, 0, 0])?;
        assert!(Panel::capture(&mut l, &Default::default()).is_err());
        Ok(())
    }
    #[test]
    fn saved_links_have_stable_keys() {
        let example = BTreeMap::from([
            (Output::Mouse, "a"),
            (Output::Dock, "b"),
            (Output::Product(0xf2c), "c"),
        ]);
        let text = serde_json::to_string(&example).unwrap();
        assert_eq!(text, r#"{"Mouse":"a","Dock":"b","Product-0F2C":"c"}"#);
        assert_eq!(example, serde_json::from_str(&text).unwrap());
    }
}
