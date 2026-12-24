//! Volatile lighting on catalog devices. Generic devices must advertise
//! every region and effect needed for playback and restoration. Frame-only
//! devices with a known layout and release sequence have dedicated players.
pub mod adaptive;
mod ambient;
#[cfg(all(test, windows))]
mod bench;
pub mod check;
mod cooler;
pub mod firefly;
mod game;
mod matrix;
pub(super) mod nommo;
mod port;
mod profile;
pub use profile::ProfileLighting;
mod reactive;
pub mod rivals;
#[cfg(test)]
mod streams;
#[cfg(test)]
mod takeover;
use super::hanbo;
use super::strips;
use super::system::static_frame;
use super::units::{Scope, Unit};
use super::{Control, Link, PRODUCTS, Readings, Session, Value, effect_control, onboard, regions};
use crate::link::{Delivery, Undelivered};
use crate::{
    live_effects::{next_frame, next_studio_frame},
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
/// Off, one color and custom frames. A keyboard that takes frames needs no
/// effect list for them, and its own list names effects that it ignores.
const FRAMES: u16 = 1 | 1 << 1 | 1 << 8;
impl Region {
    fn find(l: &mut Link, tx: u8, id: u8) -> Result<(Self, Frame)> {
        let mut r = Self {
            tx,
            id,
            mask: FRAMES,
        };
        if !r.framed(l.pid) {
            let Control::Effect { mask, .. } = effect_control(l, tx, id)? else {
                bail!("Invalid effect list")
            };
            r.mask = mask;
        }
        Ok((r, r.read(l)?))
    }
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
        framed(pid, self.tx, self.id)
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

fn framed(pid: u16, tx: u8, zone: u8) -> bool {
    static_frame::live(pid, Control::Zone { tx, zone })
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
/// picture cannot be read back, so only the Apply button replaces it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takeover {
    /// Stopping returns every zone to the effect stored in the active profile.
    StoredEffect,
    /// No stored effect can be read. Stopping leaves the last picture.
    KeepsLast,
    /// This keyboard never reports what it shows, whoever set it.
    Unreadable,
    /// The same for a mouse mat with separate lights.
    Mat,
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
                "This keyboard cannot report its current colors, so UnSynapsed cannot restore them. When you stop, the last colors stay until you choose another effect or the computer sleeps."
            }
            Self::Mat => {
                "This mouse mat cannot report its current colors, so UnSynapsed cannot restore them. When you stop, the last colors stay until you choose another effect or reconnect the mat. Close other lighting apps first."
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
    pid == hanbo::PID
        || nommo::supported(pid)
        || firefly::supported(pid)
        || addresses(pid).next().is_some()
}
/// Catalog game players still need live zone validation. Dedicated devices
/// use the worker's current link instead of opening a catalog endpoint.
pub fn game_candidate(pid: u16) -> bool {
    candidate(pid) || super::nxp::known(pid)
}
fn open(pid: u16, routes: &radio::Routes) -> Result<Link> {
    ensure!(candidate(pid), "No Chroma discovery endpoint");
    radio::controls(pid, routes)
}

impl Panel {
    /// One zone that shows another app's custom lighting.
    #[cfg(any(test, feature = "test-support"))]
    pub fn foreign_sample(pid: u16) -> Self {
        let zone = Region {
            tx: 0x1F,
            id: 5,
            mask: FRAMES,
        };
        Self {
            pid,
            receiver: None,
            zones: BTreeMap::from([(5, zone)]),
            map: None,
            wiring: None,
            foreign: BTreeMap::from([(5, None)]),
        }
    }
    pub fn probe(pid: u16, routes: &radio::Routes) -> Result<Self> {
        if pid == hanbo::PID {
            hanbo::Lights::open(None)?;
            return Ok(cooler::panel());
        }
        let mut l = open(pid, routes)?;
        if nommo::supported(pid) {
            return nommo::probe(&mut l, routes);
        }
        if firefly::supported(pid) {
            return firefly::probe(&mut l, routes, false);
        }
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
        prior: Option<&BTreeMap<u8, Zone>>,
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
                // The lid logo beside this keyboard accepts an effect without
                // confirming it, which would stop the keyboard as well.
                if static_frame::playable(pid) && !framed(pid, tx, zone) {
                    continue;
                }
                let (r, frame) = Region::find(l, tx, zone)?;
                ensure!(zones.insert(zone, r).is_none(), "Ambiguous lighting zone");
                if frame.color == matrix::CUSTOM
                    && prior
                        .and_then(|zones| zones.get(&zone))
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
            if firefly::supported(self.pid) {
                Takeover::Mat
            } else if self.foreign.keys().all(framed) {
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
    /// Frames follow known reports, but nobody has seen them work here yet.
    pub fn experimental(&self) -> bool {
        matches!(self.lighting_map(), Some((_, true)))
            && matches!(self.pid, 0x0226 | 0x02d5 | 0x02d7)
    }
    pub fn labels(&self) -> impl Iterator<Item = (u8, &'static str)> + '_ {
        self.zones.values().map(|r| {
            (
                r.id,
                if self.pid == hanbo::PID {
                    cooler::label(r.id)
                } else if nommo::supported(self.pid) {
                    nommo::label(r.id)
                } else {
                    r.color().label().trim_end_matches(" effect")
                },
            )
        })
    }
    pub fn supports(&self, program: &Program) -> bool {
        match program {
            Program::Catalog(profile) => profile.supported(self),
            Program::Zones(_) => false,
            Program::Preset(l) => {
                l.effect <= 3
                    && !(l.effect == 2 && l.random)
                    && (l.effect <= 1 || !self.zones.values().any(|r| r.framed(self.pid)))
                    && l.level <= 100
                    && self.zones.values().all(|r| r.mask & (1 << l.effect) != 0)
            }
            Program::Layers(t) => {
                if t.validate().is_err() || (program.audio() && !meter::AVAILABLE) {
                    return false;
                }
                let Ok(layout) = self.stream_layout(t) else {
                    return false;
                };
                !t.layers
                    .iter()
                    .any(|l| l.enabled() && l.kind == Kind::Battery)
                    && self.zones.keys().any(|id| t.uses(*id))
                    && if let Some(id) = layout {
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
                    } else if t.reactive() {
                        // stream_layout already checked the hardware preset on
                        // every selected region. Static is not required.
                        true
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
struct Profile(Option<(Slot, onboard::LightingMode)>);
impl Profile {
    fn current(l: &mut Link) -> Result<Self> {
        Ok(Self(
            onboard::baseline(l)?
                .map(|id| onboard::lighting_key(l, id))
                .transpose()?,
        ))
    }
    fn id(&self) -> Option<u8> {
        self.0.as_ref().map(|k| k.0.id)
    }
    fn check(&self, l: &mut Link, full: bool) -> Result<()> {
        if full {
            ensure!(*self == Self::current(l)?, "Lighting profile changed");
        } else {
            onboard::guard(l, self.id())?;
            if let Some((_, mode)) = &self.0 {
                mode.check(l)?;
            }
        }
        Ok(())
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
            color: if light.effect == 5 {
                Value::Preset(super::presets::Preset::Reactive {
                    duration: light.speed,
                    color: light.rgb,
                })
            } else {
                Value::Effect(light.effect, rgb)
            },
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
        let found = r.read(l);
        if !matches!(&found, Ok(frame) if *frame == self.last) {
            // Quote the raw reply. A device can also report its own frames
            // in a form that is not known here.
            let raw = l
                .request(r.tx, 15, 0x82, 80, &[0, r.id])
                .map_or_else(|e| format!("{e:#}"), |b| check::hex(&b[..b.len().min(12)]));
            let changed = format!(
                "Zone {} changed in another controller. Expected {:?} at {:?}. Read {raw}",
                r.id, self.last.color, self.last.level
            );
            return Err(match found {
                Ok(frame) => anyhow::anyhow!("{changed} at {:?}", frame.level),
                Err(e) => e.context(changed),
            });
        }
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
/// How many failed frames in a row end a scene that already worked.
const FAILURES: u8 = 5;
/// A wireless device can miss a report in passing. The first frame must be
/// taken. After that, skip a failed frame and send the next one completely.
#[derive(Default)]
struct Retry {
    shown: bool,
    failed: u8,
    unconfirmed: bool,
}
impl Retry {
    /// `false` means that this frame was skipped.
    fn accept(&mut self, sent: Result<Delivery>, limit: u8) -> Result<bool> {
        match sent {
            Ok(delivery) => {
                *self = Self {
                    shown: true,
                    failed: 0,
                    unconfirmed: delivery == Delivery::Unconfirmed,
                };
                Ok(true)
            }
            Err(e) if self.shown && e.is::<Undelivered>() => {
                self.failed += 1;
                if self.failed >= limit {
                    return Err(e.context(format!("{limit} frames in a row failed")));
                }
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
}
/// A keyboard that takes whole frames and never reports its color.
#[derive(Default)]
struct Board {
    color: Option<[u8; 3]>,
    retry: Retry,
}
impl Zone {
    fn show(
        &mut self,
        l: &mut Link,
        key: &Profile,
        board: &mut Board,
        rgb: [u8; 3],
        full: bool,
    ) -> Result<()> {
        if !full && board.color == Some(rgb) {
            return Ok(());
        }
        key.check(l, false)?;
        // Only a color that keeps changing needs the fast pace. The first
        // frame and a still color use the pace confirmed on a keyboard.
        let moving = board.color.is_some_and(|last| last != rgb);
        if board
            .retry
            .accept(static_frame::send(l, rgb, moving), FAILURES)?
        {
            board.color = Some(rgb);
            self.foreign = false;
        } else {
            board.color = None;
        }
        Ok(())
    }
}
// Frame-only accessories render the preset in software and dim the RGB
// values directly. Keep their persistent brightness entirely independent.
fn pixel(
    program: &Program,
    now: Duration,
    peak: f32,
    map: &crate::studio::layout::Layout,
    cell: &crate::studio::layout::Cell,
) -> Result<[u8; 3]> {
    let (color, level) = match program {
        Program::Catalog(_) | Program::Zones(_) => bail!("Use a supported pixel effect"),
        Program::Preset(l) => {
            let time = now.as_secs_f32();
            let rgb = match l.effect {
                0 => [0; 3],
                1 => l.rgb,
                2 if !l.random => l.rgb.map(|v| {
                    (v as f32 * (0.5 + 0.5 * (time * std::f32::consts::PI).cos())).round() as u8
                }),
                3 => crate::studio::rainbow(time / 9.),
                _ => bail!("Choose a supported Studio effect"),
            };
            (rgb, l.brightness())
        }
        Program::Layers(t) => (
            t.pixel(
                (now.as_millis() % u128::from(t.length)) as u32,
                cell.region,
                map,
                cell,
                peak,
            )?,
            t.level,
        ),
    };
    Ok(color.map(|x| adaptive::scale(x, level)))
}
/// How often a playing scene checks that its onboard profile is still active.
const PROFILE_CHECK: Duration = Duration::from_millis(500);
struct Player {
    link: Link,
    key: Profile,
    zones: BTreeMap<u8, Zone>,
    token: u64,
    program: Program,
    start: Instant,
    verified: Instant,
    checked: Option<Instant>,
    due: Option<Instant>,
    scale: u8,
    /// The sound level for effects that follow it, measured for all devices.
    sound: Result<f32, String>,
    ambient: ambient::Ambient,
    stream: Option<matrix::Stream>,
    keyboard: Board,
    nommo: Option<nommo::Stream>,
    firefly: Option<firefly::Stream>,
    game: Option<game::Layer>,
}
impl Player {
    fn check_previous(
        &self,
        panel: &Panel,
        key: &Profile,
        frames: &BTreeMap<u8, Frame>,
    ) -> Result<()> {
        ensure!(
            self.link.pid == panel.pid
                && &self.key == key
                && self.zones.iter().all(|(id, z)| {
                    panel.zones.get(id) == Some(&z.region) && frames.get(id) == Some(&z.last)
                }),
            "The previous scene changed. Stop it before replacing it."
        );
        Ok(())
    }

    fn prepare(
        mut link: Link,
        routes: &radio::Routes,
        panel: &Panel,
        group: &Group,
        program: Program,
        prior: Option<&Self>,
    ) -> Result<Self> {
        let mut firefly = None;
        let (mut fresh, key, original, nommo) = if firefly::supported(link.pid) {
            let (panel, stream) = firefly::prepare(&mut link, routes, prior)?;
            firefly = Some(stream);
            (panel, Profile(None), BTreeMap::new(), None)
        } else if nommo::supported(link.pid) {
            let (panel, stream) = nommo::prepare(&mut link, routes, prior)?;
            (panel, Profile(None), BTreeMap::new(), Some(stream))
        } else {
            let (panel, key, original) =
                Panel::capture_playing(&mut link, routes, prior.map(|p| &p.zones))?;
            (panel, key, original, None)
        };
        if let Some(w) = &panel.wiring {
            w.validate(fresh.pid)?;
            fresh.wiring = Some(w.clone());
        }
        // Game frames may use a confirmed custom stream even on devices
        // without the static preset. Token zero cannot come from Studio.
        let game = group.token == 0;
        let custom_game = game && matches!(fresh.lighting_map(), Some((_, true)));
        let foreign = std::mem::take(&mut fresh.foreign);
        ensure!(
            Panel {
                foreign: BTreeMap::new(),
                ..panel.clone()
            } == fresh
                && (custom_game || fresh.supports(&program)),
            "Lighting capabilities changed. Check the device again."
        );
        // A game cannot stop to ask, so it never replaces lighting that nobody
        // can restore. It may borrow a scene that the user already allowed.
        ensure!(
            foreign.is_empty() || !game,
            "{} Play a Gamer Room scene on it first, then restart the game.",
            if fresh.zones.values().any(|r| r.framed(fresh.pid)) {
                "This keyboard cannot report its color, so a game cannot restore it."
            } else {
                "This device shows another app's lighting, which a game cannot restore."
            }
        );
        ensure!(
            group.takeover || foreign.is_empty(),
            "The current lighting cannot be restored. Press Apply in Studio first."
        );
        ensure!(
            foreign.is_empty() || foreign == panel.foreign,
            "The other app's lighting or the saved effect changed. Check the device again."
        );
        if let Some(old) = prior {
            old.check_previous(&fresh, &key, &original)?;
        }
        // Nommo and Firefly expose render targets but no readable hardware
        // effects. Never ask the generic zone player to own those regions.
        let stream = if nommo.is_some() || firefly.is_some() {
            fresh.zones.clear();
            None
        } else {
            matrix::Stream::create(&fresh, &program)?
        };
        let mut zones = BTreeMap::new();
        for (id, region) in fresh.zones {
            if matches!(&program, Program::Catalog(profile) if !profile.uses(id)) {
                continue;
            }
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
        Ok(Self {
            link,
            key,
            zones,
            token: group.token,
            program,
            start: group.start,
            sound: Ok(0.),
            ambient: Default::default(),
            stream,
            keyboard: Board::default(),
            nommo,
            firefly,
            game: None,
            verified: Instant::now(),
            checked: None,
            due: None,
            scale: 100,
        })
    }
    /// Only models that were seen to keep up get smooth frames. Every other
    /// device keeps the slower, proven pace.
    fn fast(&self) -> bool {
        self.firefly.is_some() || self.stream.is_some() && matrix::fast(self.link.pid)
    }
    fn frame(&mut self) -> Result<()> {
        let every = if self.fast() {
            matrix::full_check(self.link.pid)
        } else {
            Duration::from_secs(1)
        };
        let full = self.verified.elapsed() >= every;
        // Fast frames come more often than the profile needs to be checked.
        if full || !self.fast() || self.checked.is_none_or(|t| t.elapsed() >= PROFILE_CHECK) {
            self.key.check(&mut self.link, full)?;
            self.checked = Some(Instant::now());
        }
        if full {
            self.verified = Instant::now();
        }
        if self.game.is_some() {
            return self.game_frame(full);
        }
        let peak = if self.program.audio() {
            self.sound.clone().map_err(anyhow::Error::msg)?
        } else {
            0.
        };
        self.ambient.refresh(&mut self.program)?;
        if let Some(s) = &mut self.nommo {
            let rgb = nommo::render(
                self.link.pid,
                &self.program,
                self.start.elapsed(),
                peak,
                self.scale,
            )?;
            return s.show(&mut self.link, &rgb, full);
        }
        if let Some(s) = &mut self.firefly {
            let rgb = firefly::render(&self.program, self.start.elapsed(), peak, self.scale)?;
            return s.show(&mut self.link, &rgb, full);
        }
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
                Some(level),
                full,
            );
        }
        for (i, (&id, zone)) in self.zones.iter_mut().enumerate() {
            let mut frame = match &self.program {
                Program::Catalog(profile) => profile.frame(id, zone.saved)?,
                Program::Zones(_) => bail!("Choose a matching lighting profile"),
                Program::Preset(light) => Frame::from_light(*light),
                Program::Layers(t) if t.reactive() => Frame::from_light(
                    t.native_reactive()
                        .context("Reactive needs a compatible keyboard layout")?,
                ),
                Program::Layers(t) => Frame::from_light(Light {
                    effect: 1,
                    level: t.level,
                    rgb: t.sample((elapsed % u128::from(t.length)) as u32, id, i, None, peak)?,
                    ..Default::default()
                }),
            };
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
            if framed && let Value::Effect(_, rgb) = color {
                zone.show(&mut self.link, &self.key, &mut self.keyboard, rgb, full)?;
            }
        }
        Ok(())
    }
    fn restore(mut self) -> Result<()> {
        self.key.check(&mut self.link, true)?;
        if let Some(s) = self.nommo.take() {
            return s.stop(&mut self.link);
        }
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
/// The result of starting a scene on one or more devices.
#[derive(Clone, Debug, Default)]
pub struct Started {
    pub failed: Failures,
    /// These devices play, but did not acknowledge their first frame.
    pub unconfirmed: Vec<Output>,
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
/// The pause after a frame on devices without a fast pace.
const PAUSE: Duration = Duration::from_millis(80);
/// Draws one frame and returns when this device is due again.
fn paced(frame: impl FnOnce() -> Result<()>, fast: bool) -> Result<Instant> {
    let start = Instant::now();
    frame()?;
    let end = Instant::now();
    Ok(if fast {
        next_studio_frame(start, end)
    } else {
        next_frame(start, end, PAUSE)
    })
}
/// Devices whose lighting stopped by itself, and why.
#[derive(Debug)]
pub struct Interrupted(pub Vec<(u16, String)>);
impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text: Vec<_> = self.0.iter().map(|(_, text)| text.as_str()).collect();
        f.write_str(&text.join("\n"))
    }
}
impl std::error::Error for Interrupted {}
#[derive(Default)]
pub struct Bank(
    BTreeMap<Output, Player>,
    Option<Box<cooler::Cooler>>,
    Option<meter::Meter>,
);

/// How far apart smooth devices may be and still draw in the same round.
const TOGETHER: Duration = Duration::from_millis(10);
/// Devices that share one receiver. They take turns, or their replies could
/// be mistaken for each other.
struct Line<'a>(Vec<(Output, &'a mut Player)>);
/// These builds have transports that cannot move to another thread.
const ALONE: bool = cfg!(any(test, feature = "test-support", target_os = "macos"));
// SAFETY: with `ALONE`, `together` runs every line on the calling thread. Only
// the timing test turns that off, and it opens real devices, which can move.
#[cfg(any(test, feature = "test-support", target_os = "macos"))]
unsafe impl Send for Line<'_> {}
#[cfg(test)]
static TIMING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
fn alone() -> bool {
    #[cfg(test)]
    if TIMING.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    ALONE
}
/// Do all of the work at the same time and wait for the slowest.
fn together<T: Send, R: Send>(
    mut work: Vec<T>,
    alone: bool,
    run: impl Fn(T) -> R + Sync,
) -> Vec<R> {
    if alone || work.len() < 2 {
        return work.into_iter().map(run).collect();
    }
    let last = work.pop();
    let run = &run;
    std::thread::scope(|s| {
        let others: Vec<_> = work
            .into_iter()
            .map(|w| s.spawn(super::units::scoped(move || run(w))))
            .collect();
        let last = last.map(run);
        others
            .into_iter()
            .map(|t| {
                t.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .chain(last)
            .collect()
    })
}
impl Bank {
    pub fn probe(&mut self, pid: u16, routes: &radio::Routes) -> Result<Panel> {
        if pid == hanbo::PID
            && let Some(cooler) = &self.1
        {
            return cooler.probe();
        }
        let Some(player) = self.0.values_mut().find(|p| p.link.pid == pid) else {
            return Panel::probe(pid, routes);
        };
        // The user can open Studio after a game entered custom mode. Check
        // our exact handle, profile and last values without interrupting it.
        ensure!(
            player.link.io.paired_receiver().map(|r| r.0) == routes.get(&pid).copied(),
            "Lighting connection changed"
        );
        if player.nommo.is_some() {
            return nommo::probe(&mut player.link, routes);
        }
        if player.firefly.is_some() {
            return firefly::probe(&mut player.link, routes, true);
        }
        let (panel, key, frames) =
            Panel::capture_playing(&mut player.link, routes, Some(&player.zones))?;
        player.check_previous(&panel, &key, &frames)?;
        Ok(panel)
    }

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
            .filter(|(_, token)| *token != 0)
    }
    /// Devices of this scene that did not acknowledge their last frame.
    pub fn unconfirmed(&self, token: u64) -> Vec<Output> {
        let stream = |p: &Player| {
            p.stream.as_ref().is_some_and(matrix::Stream::unconfirmed)
                || p.firefly.as_ref().is_some_and(firefly::Stream::unconfirmed)
        };
        self.0
            .iter()
            .filter(|(_, p)| p.token == token && (p.keyboard.retry.unconfirmed || stream(p)))
            .map(|(t, _)| *t)
            .collect()
    }
    pub fn animated(&self) -> bool {
        self.1.is_some()
            || self.0.values().any(|p| {
                p.game.is_some()
                    || p.nommo.is_some()
                    || p.firefly.is_some()
                    || p.stream.is_some()
                    || matches!(&p.program, Program::Layers(t) if !t.reactive())
            })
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
    pub fn start(
        &mut self,
        group: &Group,
        routes: &radio::Routes,
        arrivals: &BTreeMap<u16, Unit>,
    ) -> Result<Failures> {
        self.start_with(group, routes, arrivals, |pid| open(pid, routes))
    }
    fn start_with(
        &mut self,
        group: &Group,
        routes: &radio::Routes,
        arrivals: &BTreeMap<u16, Unit>,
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
                // A grouped preview may open several transports. Pin each one
                // to its own physical arrival, including any input stream.
                let unit = *arrivals
                    .get(&panel.pid)
                    .context("Refresh the lighting device.")?;
                let scope = Scope::Device(unit);
                if target == cooler::TARGET {
                    lights = Some(Box::new(scope.run(|| {
                        cooler::Cooler::prepare(self.1.as_deref(), panel, group, program)
                    })?));
                    return Ok(());
                }
                if program.audio() && self.2.is_none() {
                    self.2 = Some(meter::open()?);
                }
                let prior = self.0.get(&target);
                ensure!(
                    PRODUCTS.get(&panel.pid).is_some_and(|p| p.model == model)
                        && prior.map(|p| p.token) == group.replacing.get(&target).copied()
                        && prior.is_none_or(|p| p.token != group.token),
                    "The lighting target changed."
                );
                let p = scope.run(|| {
                    Player::prepare(
                        open(panel.pid)?,
                        routes,
                        panel,
                        group,
                        program.clone(),
                        prior,
                    )
                })?;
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
                    if player.nommo.is_some() {
                        // prepare transferred the checked mode and release duty.
                        old.nommo = None;
                    }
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
    /// When to call `tick` again after one that ran from `start` to `end`.
    pub fn next(&self, start: Instant, end: Instant) -> Instant {
        if self.0.values().any(Player::fast) {
            next_studio_frame(start, end)
        } else {
            next_frame(start, end, PAUSE)
        }
    }
    /// Draws every device now, for tests that don't wait for the next frame.
    #[cfg(test)]
    fn tick_all(&mut self) -> Result<()> {
        for p in self.0.values_mut() {
            p.due = None;
        }
        if let Some(l) = self.1.as_mut() {
            l.due = None;
        }
        self.tick()
    }
    /// Measure the sound once for every device that follows it.
    fn listen(&mut self) {
        if !self.0.values().any(|p| p.program.audio()) {
            self.2 = None;
            return;
        }
        let sound = (|| {
            if self.2.is_none() {
                self.2 = Some(meter::open()?);
            }
            self.2.as_mut().context("No sound level")?.peak()
        })()
        .map_err(|e: anyhow::Error| format!("{e:#}"));
        for p in self.0.values_mut() {
            p.sound.clone_from(&sound);
        }
    }
    /// Draws the devices that are due, all at the same time. One failed device
    /// stops alone. Every failure is reported.
    pub fn tick(&mut self) -> Result<()> {
        let waits = |due: Option<Instant>| due.is_some_and(|t| t > Instant::now());
        let mut errors = Vec::new();
        let mut unrestored = Vec::new();
        let check = "Check device lighting before playing again";
        if let Some(l) = self.1.as_mut()
            && !waits(l.due)
            && let Err(e) = paced(|| l.frame(), false).map(|due| l.due = Some(due))
        {
            errors.push((
                hanbo::PID,
                format!("{:#}", e.context("Stopped cooler lighting")),
            ));
            if let Err(e) = l.stop() {
                unrestored.push((hanbo::PID, format!("{:#}", e.context(check))));
            }
            self.1 = None;
        }
        self.listen();
        let mut lines = BTreeMap::<u16, Line>::new();
        // Devices that are almost due join this round. Alone, they would miss
        // it by a moment and wait for a whole frame more.
        let soon = Instant::now() + TOGETHER;
        for (&t, p) in &mut self.0 {
            let ready = if p.fast() {
                p.due.is_none_or(|due| due <= soon)
            } else {
                !waits(p.due)
            };
            if ready {
                let port = p.link.io.paired_receiver().map_or(p.link.pid, |r| r.0);
                let line = lines.entry(port).or_insert_with(|| Line(Vec::new()));
                line.0.push((t, p));
            }
        }
        let failed = together(lines.into_values().collect(), alone(), |line: Line| {
            let mut failed = Vec::new();
            for (t, p) in line.0 {
                let fast = p.fast();
                match paced(|| p.frame(), fast) {
                    Ok(due) => p.due = Some(due),
                    Err(e) => failed.push((t, e)),
                }
            }
            failed
        });
        for (t, e) in failed.into_iter().flatten() {
            let e = e.context(format!("Stopped lighting for {}", t.name()));
            let Some(p) = self.0.remove(&t) else {
                continue;
            };
            let pid = p.link.pid;
            errors.push((pid, format!("{e:#}")));
            if let Err(e) = p.restore() {
                let e = e.context(format!("{}. {check}", t.name()));
                unrestored.push((pid, format!("{e:#}")));
            }
        }
        errors.append(&mut unrestored);
        if errors.is_empty() {
            Ok(())
        } else {
            Err(Interrupted(errors).into())
        }
    }
}

#[cfg(test)]
mod mode_tests;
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
