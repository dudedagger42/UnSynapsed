//! Replay individual, confirmed headset edits on a new connection. A portable
//! profile, an editor preview or a read of factory defaults cannot arm a write.
use super::{
    Change, Control, PRODUCTS, Readings, Session, Value, bands, listening,
    saved::{compatible, setting_key},
    sound,
    units::{Scope, Unit},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub fn supported(pid: u16) -> bool {
    PRODUCTS.get(&pid).is_some_and(|p| {
        matches!(p.family, "Audio" | "Earbuds" | "Audio earphones")
            && p.controls.iter().copied().any(eligible)
    })
}

// Do not change the system mixer, microphone mute/gain, transport, illumination,
// remote mode or game-driven latency policy when a headset comes online.
pub fn eligible(c: Control) -> bool {
    use listening::Field as L;
    use sound::Setting as S;
    matches!(
        c,
        Control::Sound(
            S::Haptic
                | S::Sidetone
                | S::SideLevel
                | S::Cancellation
                | S::Idle
                | S::Power
                | S::Timeout
                | S::DoNotDisturb
        ) | Control::Haptics
            | Control::HapticGain
            | Control::HapticProfile
            | Control::PlaybackEq
            | Control::MicEq
            | Control::Headset(_)
            | Control::Valkyrie(_)
            | Control::Sidetone(_)
            | Control::Cancellation
            | Control::BluetoothSleep
            | Control::SilenceTimeout
            | Control::SilenceDetection
            | Control::DoNotDisturb
            | Control::Prompt(_)
            | Control::GameChat
            | Control::Listening(L::AutoPause | L::Gestures | L::Call | L::Spatial | L::Normalize)
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    Setting(Value),
    // The switch and the preset are independent edits in the EQ editor.
    Equalizer {
        enabled: Option<bool>,
        preset: Option<bands::Bank>,
    },
}
impl Target {
    fn resolve(self, control: Control, current: Value) -> Result<Value> {
        match self {
            Self::Setting(value) => Ok(value),
            Self::Equalizer { enabled, preset } => {
                let (Control::PlaybackEq, Value::BandEq(live)) = (control, current) else {
                    anyhow::bail!("Unexpected headset equalizer");
                };
                let mut bank = preset.unwrap_or(live);
                // Older 0555 profiles may contain the receiver's status bit.
                // A route with no audible switch must never write that bit.
                bank.enabled = live.enabled.map(|state| enabled.unwrap_or(state));
                Ok(Value::BandEq(bank))
            }
        }
    }
}

#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub paused: bool,
    pub values: BTreeMap<String, Target>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub pid: u16,
    pub profiles: BTreeMap<String, Saved>,
}

pub type Book = BTreeMap<String, Device>;

pub struct Edit {
    pub unit: Unit,
    pub profile: String,
    change: Change,
}
impl Edit {
    pub fn new(unit: Unit, profile: String, change: Change) -> Option<Self> {
        (unit.pid == change.pid && supported(unit.pid) && eligible(change.control)).then_some(
            Self {
                unit,
                profile,
                change,
            },
        )
    }

    pub fn confirm(self, rows: &Readings, book: &mut Book) {
        let control = self.change.control;
        let Some(actual) = reading(rows, control) else {
            return;
        };
        // A selector is distinct from a preset upload. Never recreate a
        // firmware bank, replay an ordering command or replace an unedited curve.
        let target = match (self.change.next, actual) {
            (Value::StoreEq(bands::order::Edit::Activate(id)), Value::StoredEq(board))
                if board.active == id =>
            {
                self.change.next
            }
            (Value::BandEq(v), Value::BandEq(bank))
                if v.gains.is_none() && bank.selection() == v =>
            {
                self.change.next
            }
            (Value::HeadphoneEq(v), Value::HeadphoneEq(bank))
                if v.gains.is_none() && bank.selection() == v =>
            {
                self.change.next
            }
            (Value::MicEq(v), Value::MicEq(bank)) if v.gains.is_none() && bank.selection() == v => {
                self.change.next
            }
            (desired, value) if value == desired => value,
            _ => return,
        };
        let saved = book
            .entry(self.unit.folder())
            .or_insert_with(|| Device {
                pid: self.unit.pid,
                profiles: Default::default(),
            })
            .profiles
            .entry(self.profile)
            .or_default();
        let key = setting_key(control);
        let confirmed =
            if let (Value::BandEq(old), Value::BandEq(bank)) = (self.change.previous, target) {
                let (enabled, preset) = match saved.values.get(&key) {
                    Some(Target::Equalizer { enabled, preset }) => (*enabled, *preset),
                    _ => (None, None),
                };
                let switched = old.enabled != bank.enabled;
                let edited = old.index != bank.index || old.gains != bank.gains;
                Target::Equalizer {
                    enabled: if switched { bank.enabled } else { enabled },
                    preset: if edited || !switched {
                        Some(bank)
                    } else {
                        preset
                    },
                }
            } else {
                Target::Setting(target)
            };
        saved.values.insert(key, confirmed);
    }
}

fn reading(rows: &Readings, control: Control) -> Option<Value> {
    rows.iter()
        .find(|(c, _)| *c == control)?
        .1
        .as_ref()
        .ok()
        .copied()
}

pub struct Request {
    pub unit: Unit,
    fields: Vec<(Control, Target)>,
}
impl Request {
    pub fn new(
        unit: Unit,
        saved: &Saved,
        settings: Option<&BTreeMap<String, Value>>,
    ) -> Option<Self> {
        if saved.paused || !supported(unit.pid) {
            return None;
        }
        let fields: Vec<_> = PRODUCTS[&unit.pid]
            .controls
            .iter()
            .copied()
            .filter(|c| eligible(*c))
            .filter_map(|c| {
                let key = setting_key(c);
                let value = *saved.values.get(&key)?;
                // The equalizer has its own preset editor. Ordinary settings
                // must also still match the local copy for this connection.
                (matches!(c, Control::PlaybackEq | Control::MicEq)
                    || settings
                        .and_then(|s| s.get(&key))
                        .copied()
                        .map(Target::Setting)
                        == Some(value))
                .then_some((c, value))
            })
            .collect();
        (!fields.is_empty()).then_some(Self { unit, fields })
    }

    pub fn restore(self, busy: impl Fn(Control) -> bool) -> Result<usize> {
        let unit = self.unit;
        Scope::Device(unit).run(|| {
            // Never consume another editor's connection or its read baseline.
            let mut session = Session::default();
            let p = &PRODUCTS[&unit.pid];
            let selected = self.fields.iter().map(|&(c, _)| c).collect::<Vec<_>>();
            self.run(busy, |edit| {
                if let Some(change) = edit {
                    session.apply(change)?;
                }
                // Avnera needs two feature transactions per field. Do not
                // query unrelated lights or timers on every gain change.
                if matches!(p.controls.first(), Some(Control::Sound(_))) {
                    let (device, rows) = sound::open_selected(p, |c| selected.contains(&c))?;
                    session.1 = Some(super::SpecialSession::Sound(device));
                    return Ok(rows);
                }
                session.read(unit.pid)
            })
        })
    }

    fn run(
        self,
        busy: impl Fn(Control) -> bool,
        mut exchange: impl FnMut(Option<Change>) -> Result<Readings>,
    ) -> Result<usize> {
        let pid = self.unit.pid;
        let mut fields = self
            .fields
            .into_iter()
            .filter(|(c, _)| !busy(*c))
            .peekable();
        if fields.peek().is_none() {
            return Ok(0);
        }
        let mut rows = exchange(None)?;
        let mut writes = 0;
        for (control, target) in fields {
            // Re-read after each write. Several headsets pack related settings
            // into one report, and a stale flag can undo the previous field.
            let mut previous = reading(&rows, control)
                .with_context(|| format!("Cannot read {}", control.label()))?;
            let target = target.resolve(control, previous)?;
            for _ in 0..2 {
                let Some(next) = difference(pid, control, previous, target)? else {
                    break;
                };
                rows = exchange(Some(Change {
                    pid,
                    control,
                    previous,
                    next,
                }))
                .with_context(|| format!("Could not restore {}", control.label()))?;
                writes += 1;
                let actual = reading(&rows, control)
                    .with_context(|| format!("Cannot verify {}", control.label()))?;
                ensure!(
                    difference(pid, control, actual, next)?.is_none(),
                    "{} was not confirmed",
                    control.label()
                );
                previous = actual;
            }
            ensure!(
                difference(pid, control, previous, target)?.is_none(),
                "{} was not restored",
                control.label()
            );
        }
        Ok(writes)
    }
}

fn difference(pid: u16, control: Control, live: Value, target: Value) -> Result<Option<Value>> {
    if live == target {
        return Ok(None);
    }
    match (control, live, target) {
        (
            Control::PlaybackEq,
            Value::StoredEq(bank),
            Value::StoreEq(bands::order::Edit::Activate(id)),
        ) => {
            ensure!(
                bank.is_enabled(id),
                "The saved EQ preset is no longer enabled"
            );
            return Ok((id != bank.active).then_some(target));
        }
        (Control::PlaybackEq, Value::BandEq(mut a), Value::BandEq(b)) => {
            if a.enabled != b.enabled {
                ensure!(
                    a.enabled.is_some() && b.enabled.is_some(),
                    "Unexpected EQ switch"
                );
                // Let bands::change validate the entire target before enabling
                // the DSP and restore the switch if the curve cannot be applied.
                if bands::audible_switch(pid) && b.enabled == Some(true) {
                    return Ok(Some(target));
                }
                a.enabled = b.enabled;
                return Ok(Some(Value::BandEq(a)));
            }
            if a.selection() == b {
                return Ok(None);
            }
        }
        (Control::PlaybackEq, Value::HeadphoneEq(a), Value::HeadphoneEq(b))
            if a.selection() == b =>
        {
            return Ok(None);
        }
        (Control::MicEq, Value::MicEq(a), Value::MicEq(b)) if a.selection() == b => {
            return Ok(None);
        }
        _ => {}
    }
    ensure!(
        compatible(pid, target, live, control),
        "Incompatible saved {}",
        control.label()
    );
    Ok(Some(target))
}

#[cfg(test)]
mod tests {
    use super::*;
    const HAPTIC: Control = Control::Sound(sound::Setting::Haptic);
    fn nari() -> Unit {
        Unit::new(0x51a, b"headset", 1)
    }
    fn intensity(level: u8) -> Value {
        Value::Haptics {
            enabled: true,
            level,
        }
    }
    fn haptics(level: u8) -> Readings {
        vec![(HAPTIC, Ok(intensity(level)))]
    }
    fn edit() -> Edit {
        Edit::new(
            nari(),
            "Gaming".into(),
            Change {
                pid: 0x51a,
                control: HAPTIC,
                previous: intensity(100),
                next: intensity(40),
            },
        )
        .unwrap()
    }
    #[test]
    fn nari_confirmed_intensity_survives_restart_and_only_writes_the_difference() -> Result<()> {
        let mut book = Book::new();
        edit().confirm(&haptics(100), &mut book);
        assert!(book.is_empty());
        edit().confirm(&haptics(40), &mut book);
        let restored: Book = serde_json::from_slice(&serde_json::to_vec(&book)?)?;
        let unit = Unit::new(nari().pid, b"headset", 2);
        let saved = &restored[&unit.folder()].profiles["Gaming"];
        assert!(!restored.contains_key(&Unit::new(nari().pid, b"other", 1).folder()));
        let fields = BTreeMap::from([(setting_key(HAPTIC), intensity(40))]);
        let request = || Request::new(unit, saved, Some(&fields)).unwrap();
        let written = request().run(
            |_| false,
            |change| {
                if let Some(c) = change {
                    assert_eq!(
                        (c.pid, c.control, c.previous, c.next),
                        (unit.pid, HAPTIC, intensity(100), intensity(40))
                    );
                    return Ok(haptics(40));
                }
                Ok(haptics(100))
            },
        )?;
        assert_eq!(written, 1);
        assert_eq!(
            request().run(
                |_| false,
                |change| {
                    assert!(change.is_none());
                    Ok(haptics(40))
                }
            )?,
            0
        );
        assert_eq!(
            request().run(|_| true, |_| panic!("game owns this control"))?,
            0
        );
        Ok(())
    }
    #[test]
    fn local_only_edits_missing_reads_and_failed_confirmations_do_not_start_or_repeat_writes() {
        let mut book = Book::new();
        edit().confirm(&haptics(40), &mut book);
        let mut s = book[&nari().folder()].profiles["Gaming"].clone();
        assert!(Request::new(nari(), &s, None).is_none());
        let mut fields = BTreeMap::from([(setting_key(HAPTIC), intensity(30))]);
        assert!(Request::new(nari(), &s, Some(&fields)).is_none());
        fields.insert(setting_key(HAPTIC), intensity(40));
        s.paused = true;
        assert!(Request::new(nari(), &s, Some(&fields)).is_none());
        s.paused = false;
        let request = || Request::new(nari(), &s, Some(&fields)).unwrap();
        assert!(
            request()
                .run(
                    |_| false,
                    |c| {
                        assert!(c.is_none());
                        Ok(vec![(HAPTIC, Err("offline".into()))])
                    }
                )
                .is_err()
        );
        let mut count = 0;
        assert!(
            request()
                .run(
                    |_| false,
                    |c| {
                        count += usize::from(c.is_some());
                        Ok(haptics(100))
                    }
                )
                .is_err()
        );
        assert_eq!(count, 1);
    }
    #[test]
    fn eq_switch_and_preset_are_remembered_independently() -> Result<()> {
        let unit = Unit::new(0x567, b"receiver", 1);
        let control = Control::PlaybackEq;
        let bank = |index, gain, on| {
            Value::BandEq(bands::Bank {
                index,
                gains: Some([gain; 10]),
                enabled: Some(on),
            })
        };
        let mut book = Book::new();
        let confirm = |book: &mut Book, previous, next| {
            Edit::new(
                unit,
                "Gaming".into(),
                Change {
                    pid: unit.pid,
                    control,
                    previous,
                    next,
                },
            )
            .unwrap()
            .confirm(&vec![(control, Ok(next))], book);
        };
        let resolve = |book: &Book, live| {
            let saved = &book[&unit.folder()].profiles["Gaming"];
            Request::new(unit, saved, None).unwrap().fields[0]
                .1
                .resolve(control, live)
        };
        confirm(&mut book, bank(7, 1, true), bank(7, 1, false));
        assert_eq!(resolve(&book, bank(8, 2, true))?, bank(8, 2, false));
        book.clear();
        confirm(&mut book, bank(7, 1, true), bank(8, 2, true));
        assert_eq!(resolve(&book, bank(9, 3, false))?, bank(8, 2, false));
        confirm(&mut book, bank(9, 3, true), bank(9, 3, false));
        assert_eq!(resolve(&book, bank(7, 1, true))?, bank(8, 2, false));
        confirm(&mut book, bank(9, 3, false), bank(255, 5, true));
        assert_eq!(resolve(&book, bank(7, 1, false))?, bank(255, 5, true));
        let saved = &book[&unit.folder()].profiles["Gaming"];
        let request = Request::new(unit, saved, None).unwrap();
        let writes = request.run(
            |_| false,
            |change| {
                let value = if let Some(c) = change {
                    assert_eq!(c.next, bank(255, 5, true));
                    c.next
                } else {
                    bank(255, 1, false)
                };
                Ok(vec![(control, Ok(value))])
            },
        )?;
        assert_eq!(writes, 1);
        let current = Value::BandEq(bands::Bank {
            enabled: None,
            index: 7,
            gains: None,
        });
        let obsolete = Target::Equalizer {
            enabled: Some(false),
            preset: None,
        };
        assert_eq!(obsolete.resolve(control, current)?, current);
        Ok(())
    }
    #[test]
    fn catalog_restores_only_headset_controls_and_keys_each_one_independently() {
        let mut haptic = vec![];
        for p in PRODUCTS.values().filter(|p| supported(p.pid)) {
            let mut keys = std::collections::BTreeSet::new();
            for c in p.controls.iter().copied().filter(|c| eligible(*c)) {
                assert!(!c.live_only() && !c.read_only());
                assert!(!c.device_lighting(), "{:04X} {c:?}", p.pid);
                assert!(keys.insert(setting_key(c)), "{:04X} {c:?}", p.pid);
                assert!(!matches!(
                    c,
                    Control::MicMute
                        | Control::MicrophoneMute
                        | Control::MicrophoneVolume
                        | Control::Brightness { .. }
                ));
                if matches!(c, Control::Haptics | HAPTIC) {
                    haptic.push(p.pid);
                }
            }
        }
        haptic.sort_unstable();
        assert_eq!(haptic, [0x51a, 0x52c, 0x52d, 0x533, 0x567, 0x568, 0x59f]);
    }
    #[test]
    fn switching_eq_presets_does_not_authorize_writing_a_curve() {
        let live = super::super::bands::Bank {
            enabled: Some(true),
            index: 1,
            gains: Some([3; 10]),
        };
        let stored = Value::BandEq(live.selection());
        assert_eq!(
            difference(0x555, Control::PlaybackEq, Value::BandEq(live), stored).unwrap(),
            None
        );
    }
}
