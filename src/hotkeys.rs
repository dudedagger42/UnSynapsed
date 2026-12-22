//! Register only the user's explicit shortcuts with the desktop. A listener
//! receives shortcut IDs, never a stream of keystrokes or typed characters.
use crate::{
    bindings::{ActionKind, Binding, key_name},
    wake::Wake,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::mpsc,
    time::{Duration, Instant},
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
pub(crate) mod wayland;
#[cfg(target_os = "macos")]
use macos as platform;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Chord {
    pub usage: u8,
    /// USB modifiers Ctrl, Shift, Alt, Super.
    pub mods: u8,
}
impl Chord {
    pub fn valid(self) -> bool {
        self.mods < 16
            && matches!(self.usage,4..=39|58..=68|104..=115)
            && (self.usage >= 58 || self.mods & 0b1101 != 0)
    }
    pub fn binding(self) -> Binding {
        Binding {
            kind: ActionKind::Shortcut,
            value: self.usage.into(),
            mods: self.mods,
            ..Default::default()
        }
    }
    pub fn label(self) -> String {
        let mut parts: Vec<_> = crate::bindings::MODS
            .iter()
            .take(4)
            .enumerate()
            .filter_map(|(i, &s)| (self.mods & (1 << i) != 0).then_some(s))
            .collect();
        parts.push(key_name(self.usage));
        parts.join(" + ")
    }
}

struct Events {
    wake: Wake,
    tx: mpsc::SyncSender<(Chord, Instant)>,
}
impl Events {
    fn notify(&self, key: Chord) {
        if self.tx.try_send((key, Instant::now())).is_ok() {
            self.wake.now();
        }
    }
}
type Errors = BTreeMap<Chord, String>;

// A reviewed desktop mouse action needs all modifier combinations of exactly
// one extended function key. Other shortcuts always match their exact chord.
fn base_chord(key: Chord, mouse: &BTreeSet<Chord>) -> Chord {
    let plain = Chord { mods: 0, ..key };
    if mouse.contains(&plain) { plain } else { key }
}

fn registrations(keys: &BTreeSet<Chord>, mouse: &BTreeSet<Chord>, failed: &Errors) -> Vec<Chord> {
    keys.iter()
        .copied()
        .filter(|c| c.valid() && !failed.contains_key(c))
        .flat_map(|c| {
            let count = if mouse.contains(&c) { 16 } else { 1 };
            (0..count).map(move |m| Chord {
                mods: c.mods | m,
                ..c
            })
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct Registry {
    #[cfg(target_os = "linux")]
    portal: Option<wayland::Listener>,
    owner: Option<platform::Owner>,
    requested: BTreeSet<Chord>,
    mouse: BTreeSet<Chord>,
    input: Option<mpsc::Receiver<(Chord, Instant)>>,
    pub errors: Errors,
}
pub(crate) const TRIGGER_LIFETIME: Duration = Duration::from_millis(250);
impl Registry {
    #[cfg(target_os = "linux")]
    pub fn prepare_portal(&mut self, wake: &Wake, routes: BTreeSet<(Chord, wayland::Kind)>) {
        let keys = routes
            .into_iter()
            .filter(|(key, kind)| kind.accepts(*key))
            .collect::<BTreeMap<_, _>>();
        if self.portal.as_ref().is_some_and(|p| p.keys == keys) {
            return;
        }
        self.portal = None;
        self.input = None;
        if !keys.is_empty() {
            let (tx, rx) = mpsc::sync_channel(16);
            self.portal = Some(wayland::Listener::start(
                keys,
                Events {
                    wake: wake.clone(),
                    tx,
                },
            ));
            self.input = Some(rx);
        }
    }
    #[cfg(target_os = "linux")]
    pub fn portal(&self, chord: Chord) -> Option<wayland::Access> {
        self.portal.as_ref()?.access(chord)
    }
    #[cfg(target_os = "linux")]
    pub fn approved(&self, chord: Chord, kind: wayland::Kind) -> bool {
        self.portal.as_ref().is_some_and(|listener| {
            listener.keys.get(&chord) == Some(&kind)
                && listener.error(chord).is_none()
                && (kind != wayland::Kind::Macro || listener.access(chord).is_some())
        })
    }
    pub fn set(&mut self, wake: &Wake, keys: BTreeSet<Chord>) {
        self.set_with_mouse(wake, keys, BTreeSet::new());
    }
    pub fn set_with_mouse(
        &mut self,
        wake: &Wake,
        keys: BTreeSet<Chord>,
        mut mouse: BTreeSet<Chord>,
    ) {
        mouse.retain(|c| c.mods == 0 && (104..=115).contains(&c.usage) && keys.contains(c));
        #[cfg(target_os = "linux")]
        if wayland::session() {
            self.errors = keys
                .iter()
                .filter_map(|&c| {
                    if let Some(p) = &self.portal
                        && p.keys.contains_key(&c)
                    {
                        return p.error(c).map(|e| (c, e));
                    }
                    Some((c, wayland::REQUIREMENTS.to_owned()))
                })
                .collect();
            self.requested = keys;
            return;
        }
        if self.requested == keys && self.mouse == mouse {
            return;
        }
        self.owner = None;
        self.input = None;
        self.errors.clear();
        self.requested = keys;
        self.mouse = mouse;
        loop {
            let keys = registrations(&self.requested, &self.mouse, &self.errors);
            if keys.is_empty() {
                return;
            }
            let (tx, rx) = mpsc::sync_channel(16);
            let (owner, errors) = match platform::Owner::new(
                keys,
                Events {
                    wake: wake.clone(),
                    tx,
                },
            ) {
                Ok(r) => r,
                Err(e) => {
                    self.errors = self.requested.iter().map(|k| (*k, e.to_string())).collect();
                    return;
                }
            };
            // Never swallow the remaining combinations when one is taken.
            // Drop the partially registered group before restoring other keys.
            let mut retry = false;
            for (key, error) in errors {
                let base = base_chord(key, &self.mouse);
                if self.mouse.contains(&base) {
                    retry = true;
                    self.errors
                        .entry(base)
                        .or_insert_with(|| format!("{} · {error}", key.label()));
                } else {
                    self.errors.insert(key, error);
                }
            }
            if !retry {
                self.owner = Some(owner);
                self.input = Some(rx);
                return;
            }
        }
    }
    pub fn poll(&mut self) -> Option<Chord> {
        self.poll_timed().map(|(key, _)| key)
    }
    pub fn registered(&self, key: Chord) -> bool {
        self.requested.contains(&key) && !self.errors.contains_key(&key)
    }
    pub fn poll_timed(&mut self) -> Option<(Chord, Instant)> {
        // Key-repeat suppression belongs to the desktop listener, where
        // releases and repeats can be distinguished. Never replay a backlog
        // into a new foreground application after a suspended UI.
        let rx = self.input.as_ref()?;
        while let Ok((key, at)) = rx.try_recv() {
            if at.elapsed() < TRIGGER_LIFETIME {
                // Keep the registered modifier bits through dispatch. A user
                // can release Shift before the desktop click worker starts.
                return Some((key, at));
            }
        }
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modifier_variants_only_cover_the_reserved_mouse_key() {
        let base = Chord {
            usage: 104,
            mods: 0,
        };
        let other = Chord {
            usage: 105,
            mods: 3,
        };
        let keys = BTreeSet::from([base, other]);
        let mouse = BTreeSet::from([base]);
        let expanded = registrations(&keys, &mouse, &Errors::new());
        assert_eq!(expanded.len(), 17);
        assert_eq!(base_chord(other, &mouse), other);
        for mods in 0..16 {
            let key = Chord { mods, ..base };
            assert!(expanded.contains(&key));
            assert_eq!(base_chord(key, &mouse), base);
            assert_eq!(base_chord(key, &BTreeSet::new()), key);
        }
        let failed = Errors::from([(base, "Shift + F13 is already in use".into())]);
        assert_eq!(registrations(&keys, &mouse, &failed), [other]);
        let (tx, rx) = mpsc::sync_channel(1);
        let mut registry = Registry {
            input: Some(rx),
            mouse,
            ..Default::default()
        };
        let held = Chord { mods: 3, ..base };
        tx.send((held, Instant::now())).unwrap();
        assert_eq!(registry.poll(), Some(held));
    }
    #[test]
    fn separate_taps_survive_but_old_notifications_expire() {
        let (tx, rx) = mpsc::sync_channel(4);
        let mut registry = Registry {
            input: Some(rx),
            ..Default::default()
        };
        let key = Chord { usage: 62, mods: 0 };
        assert!(!registry.registered(key));
        registry.requested.insert(key);
        assert!(registry.registered(key));
        registry.errors.insert(key, "No longer approved".into());
        assert!(!registry.registered(key));
        registry.errors.clear();
        for t in [
            Instant::now() - Duration::from_secs(1),
            Instant::now(),
            Instant::now(),
        ] {
            tx.send((key, t)).unwrap();
        }
        assert_eq!(registry.poll(), Some(key));
        assert_eq!(registry.poll(), Some(key));
        assert_eq!(registry.poll(), None);
    }
    #[test]
    fn printable_keys_need_a_modifier_and_debugger_key_is_reserved() {
        for (usage, mods, allowed) in [
            (4, 0, false),
            (4, 2, false),
            (30, 4, true),
            (69, 1, false),
            (104, 0, true),
            (104, 16, false),
        ] {
            assert_eq!(Chord { usage, mods }.valid(), allowed);
        }
        let key = Chord {
            usage: 104,
            mods: 3,
        };
        assert_eq!(key.label(), "Ctrl + Shift + F13");
        assert_eq!(&key.binding().encode().unwrap()[..4], &[2, 2, 3, 104]);
    }
}
