//! Display, idle and movement rules never touch stored profile brightness.
//! Own only live decorative zones that were present on the reviewed connection.
//! A Studio player already owns its zones and scales its own frames instead.
use super::*;
use crate::activity::{self, Activity};
use std::collections::BTreeSet;

fn ranges(model: u16) -> Option<(u8, u8)> {
    use crate::panels;
    const OFF: &str = "Switch Off Lighting";
    panels::for_tab(model, "Lighting")
        .iter()
        .find(|p| p.title == OFF)?
        .fields
        .iter()
        .find(|f| f.label == "Idle Timeout")
        .map(|f| (f.min.clamp(1, 60) as u8, f.max.clamp(1, 60) as u8))
}
pub fn options(model: u16, values: &crate::product::Preferences, motion: bool) -> Options {
    use crate::{
        panels,
        product::{Preference, preference_key},
    };
    const OFF: &str = "Switch Off Lighting";
    const DIM: &str = "Smart Dimming";
    let pref = |group, label| preference_key("Lighting", group, label);
    let enabled = |group, name| {
        matches!(
            values.get(&pref(group, name)),
            Some(Preference::Toggle(true))
        )
    };
    let minutes = ranges(model)
        .filter(|_| enabled(OFF, "Idle"))
        .map(|(lo, hi)| {
            if let Some(Preference::Number(n)) = values.get(&pref(OFF, "Idle Timeout")) {
                (*n).clamp(i32::from(lo), i32::from(hi)) as u8
            } else {
                lo
            }
        });
    let moving = if motion
        && enabled(DIM, "Enabled")
        && panels::for_tab(model, "Lighting")
            .iter()
            .any(|p| p.title == DIM)
    {
        Some(match values.get(&pref(DIM, "Dimming")) {
            Some(Preference::Choice(v)) if v == "0%" => 0,
            Some(Preference::Choice(v)) if v == "50%" => 50,
            _ => 25,
        })
    } else {
        None
    };
    Options {
        display: enabled(OFF, "Display Off"),
        minutes,
        moving,
    }
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Options {
    pub display: bool,
    pub minutes: Option<u8>,
    pub moving: Option<u8>,
}
impl Options {
    pub fn enabled(self) -> bool {
        self != Self::default()
    }
    fn check(self, a: Activity) -> Result<()> {
        ensure!(
            !self.display || a.display_off.is_some(),
            "The desktop did not report its display state."
        );
        if let Some(n) = self.minutes {
            ensure!((1..=60).contains(&n), "Choose a valid idle timeout.");
            ensure!(
                a.idle.is_some(),
                "The desktop did not report its idle time."
            );
        }
        if let Some(n) = self.moving {
            ensure!(matches!(n, 0 | 25 | 50), "Unknown Smart Dimming level.");
            ensure!(
                a.pointer.is_some(),
                "The desktop did not report cursor motion."
            );
        }
        Ok(())
    }
    fn percent(self, a: Activity, moving: bool) -> u8 {
        if self.display && a.display_off == Some(true)
            || self
                .minutes
                .zip(a.idle)
                .is_some_and(|(m, d)| d >= Duration::from_secs(60 * u64::from(m)))
        {
            0
        } else if moving {
            self.moving.unwrap_or(100)
        } else {
            100
        }
    }
}
pub(super) fn scale(level: u8, percent: u8) -> u8 {
    ((u16::from(level) * u16::from(percent.min(100)) + 50) / 100) as u8
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub profile: String,
    pub slot: Option<Slot>,
    pub options: Options,
}
pub type Status = BTreeMap<u16, Settings>;

#[derive(Clone)]
pub struct Request {
    pub pid: u16,
    pub target: Option<Settings>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Level {
    control: Control,
    normal: u8,
    last: u8,
}
impl Level {
    fn read(l: &mut Link, c: Control) -> Result<u8> {
        let Value::Brightness(n) = c.read_at(l, 0)? else {
            bail!("Invalid live brightness")
        };
        Ok(n)
    }
    fn write(l: &mut Link, c: Control, before: u8, next: u8) -> Result<()> {
        if let Control::Brightness {
            tx,
            zone,
            extended: true,
        } = c
        {
            ensure!(
                fixed(l.pid).any(|declared| declared == c),
                "Unverified live brightness channel"
            );
            // Never allow the general profile writer to take a zero selector.
            l.request(tx, 15, 4, 3, &[0, zone, next])?;
            Ok(())
        } else {
            c.write_at(l, 0, Value::Brightness(before), Value::Brightness(next))
        }
    }
    fn update(&mut self, l: &mut Link, profile: &Profile, next: u8) -> Result<()> {
        ensure!(
            Self::read(l, self.control)? == self.last,
            "{} changed outside UnSynapsed",
            self.control.label()
        );
        if self.last == next {
            return Ok(());
        }
        profile.check(l, false)?;
        let sent = Self::write(l, self.control, self.last, next);
        let result = Self::read(l, self.control);
        if matches!(result,Ok(n)if n==next) {
            self.last = next;
            return Ok(());
        }
        sent?;
        result?;
        bail!("{} did not confirm the live level", self.control.label())
    }
}
struct Rule {
    link: Link,
    profile: Profile,
    settings: Settings,
    controls: Vec<Control>,
    changed: Vec<Level>,
    scale: u8,
}
// These keyboards and mice list brightness regions directly. There is no
// zone/effect discovery command. Only extended 0F/84 and 0F/04 accept the
// volatile selector used here. Never fall back to a stored or legacy write.
fn fixed(pid: u16) -> impl Iterator<Item = Control> {
    PRODUCTS
        .get(&pid)
        .into_iter()
        .filter(|p| {
            !p.dedicated()
                && !p.bluetooth
                && p.interface.is_some()
                && p.variant != "Shared"
                && matches!(p.family, "Keyboard" | "Mouse")
                && !super::candidate(p.pid)
        })
        .flat_map(|p| p.controls.iter().copied())
        .filter(|c| {
            matches!(
                c,
                Control::Brightness {
                    extended: true,
                    zone: 0 | 1 | 4 | 5,
                    ..
                }
            )
        })
}
pub fn candidate(pid: u16) -> bool {
    // The Nommo and Firefly have stored brightness only. Never change it for an
    // idle/display rule that requires the live selector.
    !super::nommo::supported(pid)
        && !super::firefly::supported(pid)
        && (super::candidate(pid) || fixed(pid).next().is_some())
}
fn open_levels(pid: u16, routes: &radio::Routes) -> Result<Link> {
    ensure!(candidate(pid), "No live brightness route");
    radio::controls(pid, routes)
}
fn controls(l: &mut Link) -> Result<Vec<Control>> {
    let mut result = Vec::new();
    let mut used = BTreeSet::new();
    for c in fixed(l.pid) {
        let Control::Brightness { zone, .. } = c else {
            unreachable!()
        };
        ensure!(used.insert(zone), "Duplicate brightness address");
        result.push(c);
    }
    for tx in addresses(l.pid) {
        for c in regions(l, tx)? {
            let Control::Zone { zone, .. } = c else {
                bail!("Unknown light")
            };
            ensure!(used.insert(zone), "Duplicate lighting address");
            result.push(c);
        }
    }
    ensure!(!result.is_empty(), "No live lighting zones");
    Ok(result)
}
impl Rule {
    fn start(mut l: Link, settings: Settings, signal: Activity) -> Result<Self> {
        settings.options.check(signal)?;
        let profile = Profile::current(&mut l)?;
        ensure!(
            match (&settings.slot, &profile.0) {
                (None, None) => true,
                (Some(expected), Some((actual, _))) => expected.matches(actual),
                _ => false,
            },
            "Check the active onboard profile first."
        );
        let controls = controls(&mut l)?;
        for &c in &controls {
            Level::read(&mut l, c)?;
        }
        profile.check(&mut l, true)?;
        Ok(Self {
            link: l,
            profile,
            settings,
            controls,
            changed: Vec::new(),
            scale: 100,
        })
    }
    fn override_value(&self, c: Control, value: &mut Value) {
        // A fixed channel's editor reads a stored profile. Its live
        // override is already isolated by selector and must not mask it.
        if !matches!(c, Control::Zone { .. }) {
            return;
        }
        if let Some(v) = self
            .changed
            .iter()
            .find(|v| v.control == c && *value == Value::Brightness(v.last))
        {
            *value = Value::Brightness(v.normal);
        }
    }
    fn apply(&mut self, scenes: &mut Bank, percent: u8) -> Result<()> {
        if self.scale == percent {
            return Ok(());
        }
        self.profile.check(&mut self.link, true)?;
        ensure!(
            self.controls == controls(&mut self.link)?,
            "The set of lighting zones changed."
        );
        let scene = scenes.0.values_mut().find(|p| p.link.pid == self.link.pid);
        // Capture the latest user brightness only when an override begins.
        // Changing between two dimmed states always starts from that base.
        let mut levels = Vec::new();
        for &c in &self.controls {
            if scene
                .as_ref()
                .is_some_and(|s| s.zones.values().any(|z| c == z.region.level()))
            {
                continue;
            }
            let raw = Level::read(&mut self.link, c)?;
            let level = self
                .changed
                .iter()
                .find(|v| v.control == c)
                .copied()
                .unwrap_or(Level {
                    control: c,
                    normal: raw,
                    last: raw,
                });
            ensure!(
                raw == level.last,
                "{} was changed by another controller",
                c.label()
            );
            levels.push(level);
        }
        self.changed = levels;
        for level in &mut self.changed {
            level.update(&mut self.link, &self.profile, scale(level.normal, percent))?;
        }
        self.changed.retain(|v| v.normal != v.last);
        if let Some(s) = scene {
            ensure!(
                s.key == self.profile,
                "The active lighting scene belongs to a different profile"
            );
            s.scale = percent;
        }
        self.scale = percent;
        Ok(())
    }
    fn restore(&mut self, scenes: &mut Bank) -> Result<()> {
        for p in scenes
            .0
            .values_mut()
            .filter(|p| p.link.pid == self.link.pid)
        {
            p.scale = 100;
        }
        self.scale = 100;
        if self.changed.is_empty() {
            return Ok(());
        }
        self.profile.check(&mut self.link, true)?;
        let mut error = None;
        for level in &mut self.changed {
            if level.last != level.normal
                && let Err(e) = level.update(&mut self.link, &self.profile, level.normal)
            {
                error = Some(e);
            }
        }
        self.changed.retain(|v| v.normal != v.last);
        error.map_or(Ok(()), Err)
    }
}

#[derive(Default)]
pub struct Rules {
    active: BTreeMap<u16, Rule>,
    cooler: Option<(Settings, Box<hanbo::Levels>)>,
    pointer: Option<(i32, i32)>,
    moved: Option<Instant>,
}
fn check_slot(scope: &mut crate::brightness::Scope<'_>, profile: &Profile) -> Result<()> {
    if let Some(wanted) = scope.slot {
        ensure!(profile.id() == Some(wanted), "Lighting profile changed");
    }
    scope.slot = profile.id();
    Ok(())
}

fn brightness(
    l: &mut Link,
    profile: &Profile,
    available: &[Control],
    percent: u8,
    changed: &mut Vec<Level>,
    memory: &mut crate::brightness::Memory,
    scope: crate::brightness::Scope<'_>,
) -> Result<u8> {
    let mut bases = Vec::new();
    let mut owned = BTreeMap::new();
    for &c in available {
        let (Control::Zone { zone, .. }
        | Control::Brightness {
            extended: true,
            zone,
            ..
        }) = c
        else {
            bail!("Not a brightness channel");
        };
        let raw = Level::read(l, c)?;
        let level = changed
            .iter()
            .copied()
            .find(|v| v.control == c)
            .unwrap_or(Level {
                control: c,
                normal: raw,
                last: raw,
            });
        ensure!(
            raw == level.last,
            "{} changed in another controller",
            c.label()
        );
        bases.push((zone, level.normal));
        owned.insert(zone, level);
    }
    let result = memory.adjust(scope, None, &bases, |id, before, next| {
        let level = owned.get_mut(&id).context("Lighting zone missing")?;
        profile.check(l, false)?;
        let raw = Level::read(l, level.control)?;
        let expected = if level.normal == before {
            level.last
        } else {
            scale(before, percent)
        };
        let target = scale(next, percent);
        ensure!(
            raw == expected || raw == target,
            "{} changed while adjusting brightness",
            level.control.label()
        );
        level.last = raw;
        level.update(l, profile, target)?;
        level.normal = next;
        Ok(())
    });
    *changed = owned.into_values().filter(|v| v.normal != v.last).collect();
    let values = result?;
    Ok(crate::brightness::percent(values[0].1))
}

impl Rules {
    /// Modify the normal level behind a temporary idle or motion rule.
    /// No profile, effect or color write is involved. A playing scene owns
    /// its output until playback stops, including its restoration snapshot.
    pub fn brightness(
        &mut self,
        scenes: &mut Bank,
        routes: &radio::Routes,
        memory: &mut crate::brightness::Memory,
        mut scope: crate::brightness::Scope<'_>,
    ) -> Result<u8> {
        let pid = scope.pid;
        if pid == hanbo::PID {
            ensure!(scope.slot.is_none(), "No lighting memory on the cooler");
            if let Some(l) = scenes.1.as_mut() {
                return memory.program(scope, l.token, 255, l.program.brightness()?, |n| {
                    l.program.set_brightness(n)?;
                    l.frame()
                });
            }
            if let Some((_, levels)) = self.cooler.as_mut() {
                return levels.adjust(memory, scope);
            }
            return hanbo::Levels::open()?.adjust(memory, scope);
        }
        if let Some(player) = scenes.0.values_mut().find(|p| p.link.pid == pid) {
            player.key.check(&mut player.link, true)?;
            check_slot(&mut scope, &player.key)?;
            if let Program::Catalog(profile) = &player.program {
                let mut levels = Vec::new();
                for (&id, zone) in &player.zones {
                    let Value::Brightness(raw) = profile.frame(id, zone.saved)?.level else {
                        bail!("Unknown profile brightness");
                    };
                    levels.push((id, raw));
                }
                let next = memory.adjust(scope, Some(player.token), &levels, |id, _, raw| {
                    let Program::Catalog(profile) = &mut player.program else {
                        bail!("Lighting program changed");
                    };
                    profile.set_level(id, raw)?;
                    player.frame()
                })?;
                return Ok(crate::brightness::percent(next[0].1));
            }
            return memory.program(
                scope,
                player.token,
                255,
                player.program.brightness()?,
                |n| {
                    player.program.set_brightness(n)?;
                    player.frame()
                },
            );
        }
        if let Some(rule) = self.active.get_mut(&pid) {
            rule.profile.check(&mut rule.link, true)?;
            check_slot(&mut scope, &rule.profile)?;
            ensure!(
                controls(&mut rule.link)? == rule.controls,
                "Lighting zones changed"
            );
            return brightness(
                &mut rule.link,
                &rule.profile,
                &rule.controls,
                rule.scale,
                &mut rule.changed,
                memory,
                scope,
            );
        }
        let mut l = open_levels(pid, routes)?;
        ensure!(l.pid == pid, "Lighting connection changed");
        let profile = Profile::current(&mut l)?;
        check_slot(&mut scope, &profile)?;
        let all = controls(&mut l)?;
        brightness(&mut l, &profile, &all, 100, &mut vec![], memory, scope)
    }

    pub fn status(&self) -> Status {
        self.active
            .iter()
            .map(|(&id, r)| (id, r.settings.clone()))
            .chain(self.cooler.iter().map(|(s, _)| (hanbo::PID, s.clone())))
            .collect()
    }
    pub fn retain(&mut self, ids: &[u16]) {
        self.active.retain(|id, _| ids.contains(id));
        if !ids.contains(&hanbo::PID) {
            self.cooler = None
        }
    }
    pub fn overlay(&self, pid: u16, session: &mut Session, rows: &mut Readings) {
        if pid == hanbo::PID
            && let Some((_, levels)) = &self.cooler
            && let Some(super::super::SpecialSession::Hanbo(c)) = &mut session.1
        {
            levels.override_levels(c, rows);
            return;
        }
        if let Some(rule) = self.active.get(&pid)
            && rule.profile.id() == session.2
            && let Some((l, allowed)) = &mut session.0
            && l.pid == pid
        {
            for (c, v) in allowed {
                rule.override_value(*c, v);
            }
            for (c, v) in rows {
                if let Ok(v) = v {
                    rule.override_value(*c, v);
                }
            }
        }
    }
    pub fn before_scene_stop(
        &mut self,
        scenes: &mut Bank,
        token: u64,
        target: Option<Output>,
    ) -> Result<()> {
        let ids: Vec<_> = scenes
            .0
            .iter()
            .filter_map(|(t, s)| {
                (s.token == token && target.is_none_or(|a| a == *t)).then_some(s.link.pid)
            })
            .collect();
        let mut result = Ok(());
        for pid in ids {
            result = result.and(self.release(pid, scenes));
        }
        result
    }
    pub fn change(&mut self, r: Request, scenes: &mut Bank, routes: &radio::Routes) -> Result<()> {
        if r.pid == hanbo::PID {
            let next = if let Some(s) = r.target {
                ensure!(
                    s.slot.is_none() && s.options.enabled() && s.options.moving.is_none(),
                    "Select display or idle dimming for the cooler"
                );
                s.options.check(activity::sample())?;
                Some((s, Box::new(hanbo::Levels::open()?)))
            } else {
                None
            };
            self.stop(Some(r.pid), scenes)?;
            self.cooler = next;
            return self.tick(scenes);
        }
        let next = if let Some(settings) = r.target {
            ensure!(settings.options.enabled(), "Choose a lighting rule.");
            ensure!(
                settings.options.moving.is_none() || wireless(r.pid, routes),
                "Smart Dimming needs a wireless mouse."
            );
            Some(Rule::start(
                open_levels(r.pid, routes)?,
                settings,
                activity::sample(),
            )?)
        } else {
            None
        };
        self.stop(Some(r.pid), scenes)?;
        if let Some(rule) = next {
            self.active.insert(r.pid, rule);
        }
        Ok(())
    }
    // A brightness edit or a Studio transition must see the original level.
    // The next desktop sample can resume from the user's new value.
    pub fn release(&mut self, pid: u16, scenes: &mut Bank) -> Result<()> {
        if pid == hanbo::PID
            && let Some((_, c)) = self.cooler.as_mut()
            && let Err(e) = c.release()
        {
            self.cooler = None;
            return Err(e).context("Check cooler brightness before continuing");
        }
        if let Some(r) = self.active.get_mut(&pid)
            && let Err(e) = r.restore(scenes)
        {
            self.active.remove(&pid);
            return Err(e).context("Check live brightness before continuing");
        }
        Ok(())
    }
    pub fn stop(&mut self, pid: Option<u16>, scenes: &mut Bank) -> Result<()> {
        let mut error = None;
        if pid.is_none_or(|n| n == hanbo::PID)
            && let Some((_, mut c)) = self.cooler.take()
        {
            error = c.release().err()
        }
        for (_, mut rule) in self
            .active
            .extract_if(.., |&id, _| pid.is_none_or(|p| p == id))
        {
            if let Err(e) = rule.restore(scenes) {
                error = Some(e);
            }
        }
        if self.active.is_empty() {
            self.pointer = None;
            self.moved = None;
        }
        error.map_or(Ok(()), Err)
    }
    pub fn tick(&mut self, scenes: &mut Bank) -> Result<()> {
        if self.active.is_empty() && self.cooler.is_none() {
            return Ok(());
        }
        self.advance(scenes, activity::sample(), Instant::now())
    }
    fn advance(&mut self, scenes: &mut Bank, a: Activity, now: Instant) -> Result<()> {
        if let Some(xy) = a.pointer
            && self.pointer.replace(xy).is_some_and(|old| old != xy)
        {
            self.moved = Some(now);
        }
        let moving = self
            .moved
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(3));
        let mut error = None;
        if let Some((settings, c)) = self.cooler.as_mut()
            && let Err(e) = settings
                .options
                .check(a)
                .and_then(|()| c.apply(settings.options.percent(a, false)))
        {
            let restore = c.release();
            self.cooler = None;
            error = Some(
                restore
                    .err()
                    .unwrap_or(e)
                    .context("Check cooler lighting before restarting the rule"),
            )
        }
        for (_, mut rule) in self
            .active
            .extract_if(.., |_, r| {
                let opts = r.settings.options;
                match opts
                    .check(a)
                    .and_then(|()| r.apply(scenes, opts.percent(a, moving)))
                {
                    Ok(()) => false,
                    Err(e) => {
                        error = Some(e.context(format!(
                            "Lighting rule stopped for {}",
                            PRODUCTS[&r.link.pid].name
                        )));
                        true
                    }
                }
            })
            .collect::<Vec<_>>()
        {
            if let Err(e) = rule.restore(scenes) {
                error = Some(e.context("Check live brightness before restarting this rule"));
            }
        }
        error.map_or(Ok(()), Err)
    }
}
pub fn wireless(pid: u16, routes: &radio::Routes) -> bool {
    PRODUCTS.get(&pid).is_some_and(|p| {
        p.family == "Mouse" && (p.variant == "Receiver" || routes.contains_key(&pid))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::tests::fake;

    #[test]
    fn dial_respects_adaptive_brightness_and_yields_to_external_levels() -> Result<()> {
        use crate::brightness::{Memory, Scope, Turns};
        let mut r = rule()?;
        let mut bank = Bank::default();
        r.apply(&mut bank, 25)?;
        let mut rules = Rules::default();
        rules.active.insert(0xf2c, r);
        let mut memory = Memory::default();
        let mut turns = Turns::default();
        turns.push(crate::catalog::backlight::Action::Up);
        let scope = Scope {
            pid: 0xf2c,
            slot: None,
            turns: &turns,
        };
        assert_eq!(
            rules.brightness(&mut bank, &Default::default(), &mut memory, scope)?,
            51
        );
        let r = rules.active.get_mut(&0xf2c).unwrap();
        assert_eq!(levels(r)?, [33, 33]);
        r.apply(&mut bank, 100)?;
        assert_eq!(levels(r)?, [130, 130]);
        r.apply(&mut bank, 0)?;
        let c = r.controls[1];
        c.write_at(&mut r.link, 0, Value::Brightness(0), Value::Brightness(183))?;
        assert!(
            rules
                .brightness(&mut bank, &Default::default(), &mut memory, scope)
                .is_err()
        );
        let r = rules.active.get_mut(&0xf2c).unwrap();
        assert_eq!(levels(r)?, [0, 183]);
        Ok(())
    }
    #[test]
    fn fixed_channels_use_only_the_live_selector_and_restore_each_level() -> Result<()> {
        for (pid, count) in [(0x6e, 2), (0x21e, 1), (0x250, 1)] {
            assert!(candidate(pid) && !super::super::candidate(pid));
            let mut r = Rule::start(
                fake(pid),
                Settings {
                    profile: "Test".into(),
                    slot: None,
                    options: Options {
                        display: true,
                        ..Default::default()
                    },
                },
                signal(0, false, 0),
            )?;
            let mut bank = Bank::default();
            assert_eq!(r.controls.len(), count);
            let c = r.controls[0];
            let original = Value::Brightness(127);
            let different = Value::Brightness(201);
            assert!(c.write_at(&mut r.link, 0, original, different).is_err());
            Level::write(&mut r.link, c, 127, 201)?;
            r.apply(&mut bank, 0)?;
            assert_eq!(levels(&mut r)?, vec![0; count]);
            assert_eq!(c.read_at(&mut r.link, 1)?, original);
            let mut stored = Value::Brightness(0);
            r.override_value(c, &mut stored);
            assert_eq!(stored, Value::Brightness(0));
            r.restore(&mut bank)?;
            let mut expected = vec![127; count];
            expected[0] = 201;
            assert_eq!(levels(&mut r)?, expected);
            r.apply(&mut bank, 0)?;
            Level::write(&mut r.link, c, 0, 55)?;
            assert!(r.restore(&mut bank).is_err());
            assert_eq!(levels(&mut r)?[0], 55);
        }
        Ok(())
    }
    #[test]
    fn brightness_only_does_not_publish_unsupported_effects_or_legacy_commands() {
        for pid in [0x46, 0x50, 0x53, 0x203, 0xf51, 0x59f, 0x5ad] {
            assert!(!candidate(pid), "{pid:04X}");
        }
        let mut models = BTreeSet::new();
        for p in PRODUCTS.values().filter(|p| fixed(p.pid).next().is_some()) {
            assert!(!super::super::candidate(p.pid) && !p.dedicated());
            assert!(p.controls.iter().all(|c| !matches!(c, Control::Chroma(_))));
            models.insert(p.model);
        }
        assert!(models.len() >= 15);
    }
    fn signal(idle: u64, off: bool, x: i32) -> Activity {
        Activity {
            idle: Some(Duration::from_secs(idle)),
            display_off: Some(off),
            pointer: Some((x, 0)),
        }
    }
    fn rule() -> Result<Rule> {
        Rule::start(
            fake(0xf2c),
            Settings {
                profile: "Reading".into(),
                slot: None,
                options: Options {
                    display: true,
                    minutes: Some(2),
                    moving: Some(25),
                },
            },
            signal(0, false, 0),
        )
    }
    fn levels(rule: &mut Rule) -> Result<Vec<u8>> {
        rule.controls
            .iter()
            .map(|&c| Level::read(&mut rule.link, c))
            .collect()
    }
    #[test]
    fn display_idle_and_motion_restore_exact_levels_without_compounding() -> Result<()> {
        let mut r = rule()?;
        let mut scenes = Bank::default();
        let alt = r.controls[1];
        alt.write_at(
            &mut r.link,
            0,
            Value::Brightness(127),
            Value::Brightness(63),
        )?;
        let mut rules = Rules::default();
        rules.active.insert(0xf2c, r);
        let t = Instant::now();
        for (seconds, signal, expected) in [
            (0, signal(0, false, 1), [127, 63]),
            (1, signal(0, false, 10), [32, 16]),
            (2, signal(0, true, 10), [0, 0]),
            (3, signal(1, false, 10), [32, 16]),
            (4, signal(2, false, 10), [127, 63]),
            (5, signal(119, false, 10), [127, 63]),
            (6, signal(120, false, 10), [0, 0]),
            (7, signal(0, false, 10), [127, 63]),
        ] {
            rules.advance(&mut scenes, signal, t + Duration::from_secs(seconds))?;
            let r = rules.active.get_mut(&0xf2c).unwrap();
            assert_eq!(levels(r)?, expected);
            let mut value = Value::Brightness(expected[0]);
            r.override_value(r.controls[0], &mut value);
            assert_eq!(value, Value::Brightness(127));
        }
        Ok(())
    }
    #[test]
    fn external_brightness_is_never_replaced_by_a_restore() -> Result<()> {
        let mut r = rule()?;
        let mut scenes = Bank::default();
        r.apply(&mut scenes, 0)?;
        r.controls[0].write_at(&mut r.link, 0, Value::Brightness(0), Value::Brightness(224))?;
        assert!(r.restore(&mut scenes).is_err());
        assert_eq!(levels(&mut r)?, [224, 127]);
        Ok(())
    }
    #[test]
    fn scene_frames_and_unassigned_zones_follow_one_rule() -> Result<()> {
        let mut r = rule()?;
        let mut scenes = Bank::default();
        let (_, _, mut p) = super::super::tests::fixture()?;
        p.frame()?;
        let target = Output::Product(0xf2c);
        scenes.0.insert(target, p);
        r.apply(&mut scenes, 25)?;
        scenes.tick_all()?;
        assert_eq!(
            scenes.0[&target].zones[&26].last.level,
            Value::Brightness(7)
        );
        assert_eq!(levels(&mut r)?, [127, 32]);
        r.restore(&mut scenes)?;
        scenes.tick_all()?;
        assert_eq!(
            scenes.0[&target].zones[&26].last.level,
            Value::Brightness(26)
        );
        assert_eq!(levels(&mut r)?, [127, 127]);
        Ok(())
    }
    #[test]
    fn invalid_profile_or_missing_activity_never_arms_a_rule() {
        let mut settings = rule().unwrap().settings;
        assert!(Rule::start(fake(0xf2c), settings.clone(), Activity::default()).is_err());
        settings.slot = Some(Slot::named(1, "Other"));
        assert!(Rule::start(fake(0xf2c), settings, signal(0, false, 0)).is_err());
        assert!(wireless(176, &Default::default()));
        assert!(!wireless(175, &Default::default()));
        assert!(wireless(175, &BTreeMap::from([(175, 0xa4)])));
    }
}
