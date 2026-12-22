//! The indicator and keyboard shortcut policy are separate. The USB report
//! is a binary value. Only the local process monitor has a third mode.
use super::{Change, Control, Product, Readings, Session, Value, onboard};
use crate::product::{Preference, Preferences, preference_key};
use anyhow::{Context, Result, bail, ensure};
pub const CHOICES: [Value; 3] = [Value::Toggle(false), Value::Toggle(true), Value::GameOnly];
pub const ONLY: &str = "Apply In-Game Only";
pub const TITLE: &str = "Gaming Mode";
pub fn control(p: &Product) -> Option<Control> {
    p.controls
        .iter()
        .copied()
        .find(|c| matches!(c, Control::BladeGame | Control::GameMode { .. }))
}
pub fn desired(value: Value, game: bool) -> Option<bool> {
    match value {
        Value::Toggle(on) => Some(on),
        Value::GameOnly => Some(game),
        _ => None,
    }
}
pub fn local(prefs: &Preferences) -> Option<Value> {
    let flag = |label| {
        [TITLE, "Gaming mode"].into_iter().find_map(|name| {
            match prefs.get(&preference_key("Customize", name, label)) {
                Some(Preference::Toggle(on)) => Some(*on),
                _ => None,
            }
        })
    };
    Some(match (flag("Enabled")?, flag(ONLY)) {
        (true, Some(true)) => Value::GameOnly,
        (on, _) => Value::Toggle(on),
    })
}
#[derive(Debug, Clone, Copy)]
pub struct Rule {
    pub pid: u16,
    control: Control,
    slot: Option<u8>,
    initial: bool,
    current: bool,
}
impl Rule {
    pub fn select(
        s: &mut Session,
        prior: Option<Self>,
        change: Change,
        game: bool,
    ) -> Result<Option<Self>> {
        let pid = change.pid;
        let c = change.control;
        ensure!(
            matches!(c, Control::BladeGame | Control::GameMode { .. })
                && change.previous != change.next,
            "Invalid Gaming Mode change"
        );
        if prior.is_none() {
            ensure!(
                s.0.as_ref()
                    .is_some_and(|(_, allowed)| allowed.contains(&(c, change.previous))),
                "Read Gaming Mode first."
            );
        }
        let mut r = match (change.previous, prior) {
            (Value::GameOnly, Some(rule)) if rule.pid == pid && rule.control == c => rule,
            (Value::Toggle(initial), None) => Self {
                pid,
                control: c,
                slot: s.2,
                initial,
                current: initial,
            },
            _ => bail!("Gaming Mode changed. Read controls again."),
        };
        let target = desired(change.next, game).context("Choose a Gaming Mode")?;
        r.set(s, target)?;
        Ok((change.next == Value::GameOnly).then_some(r))
    }
    fn set(&mut self, s: &mut Session, on: bool) -> Result<()> {
        let (link, allowed) = s.0.as_mut().context("Read Gaming Mode again")?;
        ensure!(
            link.pid == self.pid && s.2 == self.slot,
            "The keyboard or active profile changed."
        );
        onboard::guard(link, self.slot)?;
        let old = Value::Toggle(self.current);
        // Inspecting onboard memory replaces the connection and clears
        // allowed readings. An existing rule may resume on a fresh matching
        // read, but that read never grants permission to an unrelated edit.
        let saved = allowed
            .iter()
            .position(|(c, v)| *c == self.control && *v == old);
        ensure!(
            saved.is_some() || allowed.is_empty(),
            "Read Gaming Mode again"
        );
        if self.current == on || saved.is_none() {
            ensure!(
                self.control.read(link)? == old,
                "Gaming Mode changed outside UnSynapsed."
            );
        }
        if self.current != on {
            let next = Value::Toggle(on);
            self.control.change(link, old, next)?;
            self.current = on;
            if let Some(i) = saved {
                allowed[i].1 = next;
            }
        }
        Ok(())
    }
    pub fn transition(&mut self, s: &mut Session, game: bool) -> Result<()> {
        self.set(s, game)
    }
    pub fn overlay(self, s: &Session, rows: &mut Readings) -> bool {
        if self.slot == s.2
            && let Some((_, Ok(v))) = rows.iter_mut().find(|(c, _)| *c == self.control)
            && *v == Value::Toggle(self.current)
        {
            *v = Value::GameOnly;
            return true;
        }
        false
    }
    pub fn follows(&self, id: u8) -> bool {
        self.slot == Some(id)
    }
    pub fn finish(mut self, s: &mut Session) -> Result<()> {
        if self.current != self.initial {
            self.set(s, self.initial)?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inspecting_memory_rechecks_only_the_existing_rule() -> Result<()> {
        let pid = 515;
        let c = control(&crate::catalog::PRODUCTS[&pid]).unwrap();
        let mut s = Session(Some((crate::catalog::tests::fake(pid), vec![])), None, None);
        let old = Value::Toggle(false);
        let change = Change {
            pid,
            control: c,
            previous: old,
            next: Value::GameOnly,
        };
        assert!(Rule::select(&mut s, None, change, false).is_err());
        s.0.as_mut().unwrap().1.push((c, old));
        let mut r = Rule::select(&mut s, None, change, true)?.unwrap();
        s.0.as_mut().unwrap().1.clear();
        r.transition(&mut s, false)?;
        assert!(s.0.as_ref().unwrap().1.is_empty());
        r.transition(&mut s, true)?;
        r.finish(&mut s)?;
        assert_eq!(c.read(&mut s.0.as_mut().unwrap().0)?, old);
        let mut r = Rule {
            current: false,
            ..r
        };
        c.change(&mut s.0.as_mut().unwrap().0, old, Value::Toggle(true))?;
        assert!(r.transition(&mut s, false).is_err());
        assert_eq!(c.read(&mut s.0.as_mut().unwrap().0)?, Value::Toggle(true));
        Ok(())
    }
    #[test]
    fn only_a_running_game_enables_an_in_game_rule() {
        assert_eq!(desired(Value::GameOnly, false), Some(false));
        assert_eq!(desired(Value::GameOnly, true), Some(true));
        for game in [false, true] {
            for on in [false, true] {
                assert_eq!(desired(Value::Toggle(on), game), Some(on));
            }
        }
    }
    #[test]
    fn led_does_not_prove_ownership_after_a_physical_toggle_or_slot_change() {
        let control = Control::GameMode { live: true };
        let mut session = Session::default();
        let r = Rule {
            pid: 721,
            control,
            slot: None,
            initial: false,
            current: true,
        };
        let mut rows = vec![(control, Ok(Value::Toggle(true)))];
        assert!(r.overlay(&session, &mut rows));
        assert_eq!(rows[0].1, Ok(Value::GameOnly));
        rows[0].1 = Ok(Value::Toggle(false));
        assert!(!r.overlay(&session, &mut rows));
        assert_eq!(rows[0].1, Ok(Value::Toggle(false)));
        session.2 = Some(3);
        rows[0].1 = Ok(Value::Toggle(true));
        assert!(!r.overlay(&session, &mut rows));
    }
}
