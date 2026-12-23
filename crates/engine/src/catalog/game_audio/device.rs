//! Temporary selectors only. No curve uploads, preset reordering, gain
//! changes, audio capture, or enabling haptics on a muted device.
use super::*;
use crate::catalog::units::{Scope, Unit};
use crate::{
    catalog::{Session, Value, bands, onboard, speakers, valkyrie, vibration},
    link::Link,
    pairing::radio,
};
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeSet;

// Keep the physical arrival in the transient selection, never the saved
// game rule. A replacement device needs its own preset and restore baseline.
pub type Request = BTreeMap<(u16, Field), (Unit, String)>;
pub fn commands(
    selected: &Rules,
    connected: &[u16],
    arrival: impl Fn(u16) -> Option<Unit>,
) -> Request {
    let mut result = Request::new();
    for (&model, settings) in selected {
        let mut visible = connected
            .iter()
            .filter_map(|pid| PRODUCTS.get(pid))
            .filter(|p| p.model == model);
        let Some(p) = visible.next() else { continue };
        if visible.next().is_some() {
            continue;
        }
        let Some(unit) = arrival(p.pid) else { continue };
        for field in Field::ALL {
            if let Some(Mode::Preset(name)) = settings.get(field)
                && field.native(p)
                && (field == Haptics || has_preset(p.pid, name))
            {
                result.insert((p.pid, field), (unit, name.to_string()));
            }
        }
    }
    result
}

pub(super) fn has_preset(pid: u16, name: &str) -> bool {
    if bands::order::supports(pid) {
        bands::order::PRESETS.iter().any(|v| v.1 == name)
    } else if bands::v4::supports(pid) || bands::supports(pid) {
        target(
            pid,
            bands::Bank {
                enabled: None,
                gains: None,
                index: 0,
            },
            name,
        )
        .is_some()
    } else if valkyrie::supports(pid) {
        valkyrie::Bank::named(pid, name, [0; 10]).is_some()
    } else {
        false
    }
}

fn target(pid: u16, bank: bands::Bank, name: &str) -> Option<bands::Bank> {
    let mut next = bank.target(pid, name, [0; 10], false)?.selection();
    next.enabled = bank.enabled;
    Some(next)
}
fn label(v: Value) -> Result<&'static str> {
    Ok(match v {
        Value::HapticProfile(v) => v.name(),
        Value::StoredEq(b) => b.title(),
        Value::HeadphoneEq(b) => b.name(),
        Value::BandEq(b) => b.name(),
        Value::SpeakerEq(b) => b.name(),
        _ => bail!("Unsupported audio value"),
    })
}
fn select(link: &mut Link, field: Field, before: Value, name: &str) -> Result<Value> {
    if label(before)? == name {
        return Ok(before);
    }
    let command = match (field, before) {
        (Haptics, Value::HapticProfile(profile)) => {
            let id = match name {
                "Controlled" => 1,
                "Balanced" => 2,
                "Dynamic" => 3,
                "Custom" => 4,
                _ => bail!("Unknown haptics preset"),
            };
            return vibration::recall(link, profile, id).map(Value::HapticProfile);
        }
        (Output, Value::StoredEq(board)) => {
            let id = bands::order::PRESETS
                .iter()
                .find(|p| p.1 == name)
                .context("Unknown EQ slot")?
                .0;
            ensure!(board.is_enabled(id), "Enable {name} on the headset first");
            Value::StoreEq(bands::order::Edit::Activate(id))
        }
        (Output, Value::HeadphoneEq(_)) => Value::HeadphoneEq(
            valkyrie::Bank::named(link.pid, name, [0; 10])
                .context("Unavailable preset")?
                .selection(),
        ),
        (Output, Value::BandEq(b)) => {
            Value::BandEq(target(link.pid, b, name).context("Unavailable EQ preset")?)
        }
        (Output, Value::SpeakerEq(_)) => Value::SpeakerEq(match name {
            "Game" => speakers::Curve::Game,
            "Movie" => speakers::Curve::Movie,
            "Music" => speakers::Curve::Music,
            "Custom" => speakers::Curve::RecallCustom,
            _ => bail!("Unsupported speaker preset"),
        }),
        _ => bail!("Unsupported preset"),
    };
    let c = field.control();
    c.change(link, before, command)?;
    let value = c.read(link)?;
    ensure!(label(value)? == name, "Could not verify {name}");
    Ok(value)
}

#[derive(Clone, Copy)]
struct Lease {
    prior: Value,
    expected: Value,
}
enum Transport {
    Native(Link),
    Receiver(crate::catalog::sound::Session),
}
struct Connection {
    endpoint: Transport,
    slot: Option<u8>,
    owned: BTreeMap<Field, Lease>,
}
impl Connection {
    fn open(pid: u16, routes: &radio::Routes) -> Result<Self> {
        if pid == 0x555 {
            let (session, _) = crate::catalog::sound::open(&PRODUCTS[&pid])?;
            return Ok(Self {
                endpoint: Transport::Receiver(session),
                slot: None,
                owned: BTreeMap::new(),
            });
        }
        let mut link = radio::controls(pid, routes)?;
        ensure!(link.pid == pid, "Unexpected audio route");
        let slot = onboard::baseline(&mut link)?;
        Ok(Self {
            endpoint: Transport::Native(link),
            slot,
            owned: BTreeMap::new(),
        })
    }
    fn transition(&mut self, field: Field, name: Option<&str>) -> Result<Value> {
        let old = self.owned.get(&field).copied();
        let before = match &mut self.endpoint {
            Transport::Native(link) => {
                onboard::guard(link, self.slot)?;
                field.control().read(link)?
            }
            Transport::Receiver(s) => {
                ensure!(field == Output, "Expected a receiver EQ preset");
                s.select_game_eq(None)?
            }
        };
        if old.is_some_and(|e| e.expected != before) {
            self.owned.remove(&field);
            bail!("Preset changed outside this rule. Kept the current selection");
        }
        let prior = old.map_or(before, |v| v.prior);
        if field == Output
            && let Value::BandEq(bank) = prior
        {
            let pid = match &self.endpoint {
                Transport::Native(l) => l.pid,
                Transport::Receiver(_) => 0x555,
            };
            ensure!(
                has_preset(pid, bank.name()),
                "The active EQ cannot be recalled. Select a saved preset first"
            );
        }
        let goal = name.unwrap_or(label(prior)?);
        let actual = match &mut self.endpoint {
            Transport::Native(link) => select(link, field, before, goal)?,
            Transport::Receiver(s) => {
                let Value::BandEq(b) = before else {
                    bail!("Unsupported receiver setting")
                };
                if b.name() == goal {
                    before
                } else {
                    let next = target(0x555, b, goal).context("Unavailable receiver EQ preset")?;
                    let value = s.select_game_eq(Some((b, next)))?;
                    ensure!(label(value)? == goal, "Receiver EQ not confirmed");
                    value
                }
            }
        };
        self.owned.remove(&field);
        if name.is_some() && prior != actual {
            self.owned.insert(
                field,
                Lease {
                    prior,
                    expected: actual,
                },
            );
        }
        if name.is_none() {
            ensure!(
                actual == prior,
                "The previous preset has changed. Check the device"
            );
        }
        Ok(actual)
    }
}
pub struct Report {
    pub pid: u16,
    pub control: Control,
    pub result: Result<Value, String>,
}
impl Report {
    pub fn refresh(&self, editor: &mut Session) {
        if let Some(crate::catalog::SpecialSession::Sound(s)) = &mut editor.1 {
            s.update_game_eq(self.pid, self.result.as_ref().ok().copied());
        }
        if let Some((link, allowed)) = &mut editor.0
            && link.pid == self.pid
        {
            allowed.retain(|(c, _)| *c != self.control);
            if let Ok(v) = self.result {
                allowed.push((self.control, v));
            }
        }
    }
}

#[derive(Default)]
pub struct Bank {
    active: BTreeMap<u16, Connection>,
    requested: Request,
}
impl Bank {
    // Do not reacquire a manually changed or failed selector on each poll.
    pub fn select(&mut self, new: Request, routes: &radio::Routes) -> Vec<Report> {
        let mut changed = self
            .requested
            .keys()
            .chain(new.keys())
            .copied()
            .collect::<BTreeSet<_>>();
        changed.retain(|k| self.requested.get(k) != new.get(k));
        self.requested = new;
        let mut reports = Vec::new();
        for (pid, field) in changed {
            let preset = self.requested.get(&(pid, field));
            if preset.is_none()
                && !self
                    .active
                    .get(&pid)
                    .is_some_and(|d| d.owned.contains_key(&field))
            {
                continue;
            }
            let run = (|| -> Result<Value> {
                let p = PRODUCTS.get(&pid).context("Unknown audio device")?;
                ensure!(field.native(p), "No matching hardware preset");
                if let Some((_, n)) = preset {
                    ensure!(
                        field.choices(p).contains(&Mode::Preset(n.clone())),
                        "Preset unavailable"
                    );
                }
                let device = match self.active.entry(pid) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => {
                        let (unit, _) = preset.context("No active game preset to restore")?;
                        e.insert(Scope::Device(*unit).run(|| Connection::open(pid, routes))?)
                    }
                };
                device.transition(field, preset.map(|(_, name)| name.as_str()))
            })();
            reports.push(Report {
                pid,
                control: field.control(),
                result: run.map_err(|e| format!("{} · {e:#}", field.column())),
            });
        }
        self.active.retain(|_, d| !d.owned.is_empty());
        reports
    }
    pub fn requested(&self, pid: u16, control: Control) -> bool {
        self.requested
            .keys()
            .any(|&(id, field)| id == pid && field.control() == control)
    }
    pub fn manual(&mut self, pid: u16, control: Control) {
        if let Some(d) = self.active.get_mut(&pid) {
            d.owned.retain(|field, _| field.control() != control);
            if d.owned.is_empty() {
                self.active.remove(&pid);
            }
        }
    }
    pub fn retain(&mut self, pids: &[u16]) {
        self.active.retain(|pid, _| pids.contains(pid));
        self.requested.retain(|(pid, _), _| pids.contains(pid));
    }
    pub fn stop(&mut self, only: Option<u16>) -> Vec<Report> {
        let mut target = self.requested.clone();
        target.retain(|(pid, _), _| only.is_some_and(|i| *pid != i));
        self.select(target, &radio::Routes::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{tests::fake, vibration::Profile};
    const PID: u16 = 1383;
    fn create() -> Connection {
        Connection {
            endpoint: Transport::Native(fake(PID)),
            slot: None,
            owned: BTreeMap::new(),
        }
    }

    #[test]
    fn stored_haptics_restore_unless_someone_else_changed_the_selector() -> Result<()> {
        let mut d = create();
        let initial = d.transition(Haptics, Some("Controlled"))?;
        assert_eq!(initial, Value::HapticProfile(Profile::Controlled));
        assert!(d.owned.is_empty());
        d.transition(Haptics, Some("Dynamic"))?;
        let held = d.transition(Haptics, Some("Custom"))?;
        assert!(matches!(held, Value::HapticProfile(Profile::Custom { .. })));
        assert_eq!(d.transition(Haptics, None)?, initial);
        assert!(d.owned.is_empty());
        d.transition(Haptics, Some("Balanced"))?;
        let Transport::Native(link) = &mut d.endpoint else {
            unreachable!()
        };
        vibration::recall(link, Profile::Balanced, 3)?;
        assert!(d.transition(Haptics, None).is_err());
        let Transport::Native(link) = &mut d.endpoint else {
            unreachable!()
        };
        assert_eq!(vibration::read(link)?, Profile::Dynamic);
        assert!(d.owned.is_empty());
        Ok(())
    }
    #[test]
    fn manual_or_disconnected_device_is_never_reopened_on_game_exit() -> Result<()> {
        for manual in [true, false] {
            let mut d = create();
            d.transition(Haptics, Some("Balanced"))?;
            let mut players = Bank {
                active: BTreeMap::from([(PID, d)]),
                requested: Request::from([(
                    (PID, Haptics),
                    (Unit::new(PID, b"headset", 1), "Balanced".into()),
                )]),
            };
            if manual {
                players.manual(PID, Control::HapticProfile);
            } else {
                players.retain(&[]);
            }
            assert!(players.active.is_empty());
            assert!(players.stop(None).is_empty());
        }
        Ok(())
    }

    #[test]
    fn automatic_eq_switches_activate_only_an_existing_band_bank() -> Result<()> {
        let mut d = create();
        let Transport::Native(link) = &mut d.endpoint else {
            unreachable!()
        };
        let start = Output.control().read(link)?;
        let preset = if label(start)? == "Game" {
            "Music"
        } else {
            "Game"
        };
        assert_eq!(label(d.transition(Output, Some(preset))?)?, preset);
        assert!(d.transition(Output, Some("Unknown")).is_err());
        assert_eq!(d.transition(Output, None)?, start);
        Ok(())
    }
}
