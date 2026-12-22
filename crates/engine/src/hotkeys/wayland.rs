//! Device shortcuts need only the GlobalShortcuts portal. A separately
//! approved RemoteDesktop session is restricted to macro playback.
use super::*;
mod keymap;
use anyhow::{Context as _, Result, bail, ensure};
use futures_lite::{StreamExt, future};
use keymap::Keymap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use zbus::{
    Connection, MatchRule, Message, MessageStream,
    message::Type,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

const SERVICE: &str = "org.freedesktop.portal.Desktop";
const DBUS: &str = "org.freedesktop.DBus";
pub const NOTICE: &str = "On Wayland, approve the suggested profile, lighting or macro shortcuts. Only macros need keyboard and pointer control. Playback follows focus, even if you switch windows.";
pub const PENDING: &str = "Waiting for Wayland shortcut approval.";
pub(crate) const REQUIREMENTS: &str = "Wayland supports profile, lighting and brightness shortcuts. Macros require an unmodified function key.";
const ROOT: &str = "/org/freedesktop/portal/desktop";
const GLOBAL: &str = "org.freedesktop.portal.GlobalShortcuts";
const REMOTE: &str = "org.freedesktop.portal.RemoteDesktop";
const SESSION: &str = "org.freedesktop.portal.Session";
const REQUEST: &str = "org.freedesktop.portal.Request";
type Options<'a> = std::collections::HashMap<&'a str, Value<'a>>;
type Fields = std::collections::HashMap<String, OwnedValue>;
type Path = OwnedObjectPath;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Kind {
    Macro,
    Profile,
    Lighting,
}
impl Kind {
    pub fn accepts(self, key: Chord) -> bool {
        key.valid() && (self != Self::Macro || key.mods == 0)
    }
    fn id(self, key: Chord) -> String {
        match self {
            Self::Macro => key.label(),
            Self::Profile => format!("profile_{}_{}", key.mods, key.usage),
            Self::Lighting => format!("lighting_{}_{}", key.mods, key.usage),
        }
    }
    fn description(self) -> &'static str {
        match self {
            Self::Macro => "macro",
            Self::Profile => "profile shortcut",
            Self::Lighting => "lighting shortcut",
        }
    }
}
type Routes = BTreeMap<Chord, Kind>;

pub fn session() -> bool {
    crate::foreground::LINUX_SESSION.wayland
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activation_is_edge_triggered_and_release_is_independent() {
        let state = State::default();
        for usage in (58..=68).chain(104..=115) {
            let key = Chord { usage, mods: 0 };
            assert!(state.update(key, true));
            assert!(!state.update(key, true));
            assert!(state.update(Chord { mods: 1, ..key }, true));
        }
        assert_eq!(state.held.lock().unwrap().len(), 46);
        let key = Chord {
            usage: 104,
            mods: 0,
        };
        assert!(!state.update(key, false));
        assert_eq!(state.held.lock().unwrap().len(), 45);
        assert!(state.update(key, true));
    }
    #[test]
    fn require_the_approved_function_key_and_the_requested_id() {
        let keys = BTreeMap::from([(
            Chord {
                usage: 104,
                mods: 0,
            },
            Kind::Macro,
        )]);
        for (id, description, accepted) in [
            ("F13", "F13", true),
            ("F14", "F13", false),
            ("F13", "Ctrl+F13", false),
            ("F13", "", false),
        ] {
            let values = Fields::from([(
                "trigger_description".into(),
                Value::from(description).try_to_owned().unwrap(),
            )]);
            assert_eq!(
                matching(&Keymap::default(), &keys, vec![(id.into(), values)]).len() == 1,
                accepted
            );
        }
        assert!(matching(&Keymap::default(), &keys, vec![]).is_empty());
        assert!(matches_trigger("XF86Tools", "Tools"));
        assert!(matches_trigger("XF86Launch5", "Launch (5)"));
        assert!(!matches_trigger("XF86Tools", "Ctrl+Tools"));
    }

    #[test]
    fn modified_shortcuts_match_exactly_across_desktop_formats() {
        let map = Keymap::default();
        let f10 = Chord { usage: 67, mods: 3 };
        let key = trigger(&map, f10);
        assert_eq!(key, "CTRL+SHIFT+F10");
        assert!(Kind::Profile.accepts(f10) && Kind::Lighting.accepts(f10));
        assert!(!Kind::Macro.accepts(f10));
        for accepted in [
            "Ctrl+Shift+F10",
            "Shift + Control + F10",
            "<Control><Shift>F10",
        ] {
            assert!(matches_trigger(&key, accepted));
        }
        for rejected in [
            "F10",
            "Ctrl+F10",
            "Ctrl+Shift+Alt+F10",
            "Ctrl+Shift+F11",
            "Ctrl+Ctrl+Shift+F10",
            "Ctrl+Shift+Caps+F10",
        ] {
            assert!(!matches_trigger(&key, rejected));
        }
        let letter = trigger(&map, Chord { usage: 4, mods: 12 });
        assert_eq!(letter, "ALT+LOGO+a");
        assert!(matches_trigger(&letter, "Super+Alt+A"));
    }

    #[test]
    fn approving_a_device_shortcut_never_grants_macro_playback() {
        let profile = Chord { usage: 67, mods: 3 };
        let lighting = Chord {
            usage: 104,
            mods: 0,
        };
        let macro_key = Chord {
            usage: 105,
            mods: 0,
        };
        let keys = Routes::from([
            (profile, Kind::Profile),
            (lighting, Kind::Lighting),
            (macro_key, Kind::Macro),
        ]);
        let map = Keymap::default();
        let entry = |kind: Kind, key| {
            (
                kind.id(key),
                Fields::from([(
                    "trigger_description".into(),
                    Value::from(trigger(&map, key)).try_to_owned().unwrap(),
                )]),
            )
        };
        let bound = matching(
            &map,
            &keys,
            vec![
                entry(Kind::Profile, profile),
                entry(Kind::Lighting, lighting),
                entry(Kind::Lighting, macro_key),
            ],
        );
        assert_eq!(bound, BTreeSet::from([profile, lighting]));
        assert!(!needs_playback(&keys, &bound));
        assert!(needs_playback(&keys, &BTreeSet::from([macro_key])));

        let state = Arc::new(State::default());
        let (cancel, _stop) = tokio::sync::oneshot::channel();
        let registry = Registry {
            portal: Some(Listener {
                keys,
                state: state.clone(),
                _cancel: cancel,
            }),
            ..Default::default()
        };
        assert!(!registry.approved(profile, Kind::Profile));
        *state.status.lock().unwrap() = Some(Ok(Grant {
            bound: BTreeSet::from([profile, lighting, macro_key]),
            playback: Err("Permission denied".into()),
        }));
        assert!(registry.approved(profile, Kind::Profile));
        assert!(registry.approved(lighting, Kind::Lighting));
        assert!(!registry.approved(profile, Kind::Lighting));
        assert!(!registry.approved(macro_key, Kind::Macro));
        assert!(registry.portal(lighting).is_none());
        state.closed.store(true, Ordering::SeqCst);
        assert!(!registry.approved(profile, Kind::Profile));
    }

    #[test]
    fn portal_grants_do_not_survive_an_exit_or_restart() -> Result<()> {
        let changed = |sender: &str, name: &str, old: &str, new: &str| {
            Message::signal("/org/freedesktop/DBus", DBUS, "NameOwnerChanged")?
                .sender(sender)?
                .build(&(name, old, new))
        };
        let owner = ":1.2";
        for (sender, name, old, new, lost) in [
            (DBUS, SERVICE, "", owner, false),
            (DBUS, SERVICE, ":1.1", owner, false),
            (DBUS, SERVICE, owner, "", true),
            (DBUS, SERVICE, owner, ":1.3", true),
            (DBUS, "org.example.Other", owner, "", false),
            (":1.9", SERVICE, owner, "", false),
        ] {
            assert_eq!(owner_lost(&changed(sender, name, old, new)?, owner)?, lost);
        }
        Ok(())
    }

    #[test]
    fn shortcut_revocation_during_macro_approval_is_not_a_remote_only_denial() -> Result<()> {
        let key = Chord {
            usage: 104,
            mods: 0,
        };
        let review = Review {
            session: Path::try_from("/shortcuts")?,
            keys: Routes::from([(key, Kind::Profile)]),
            map: Keymap::default(),
            bound: BTreeSet::from([key]),
        };
        let closed = |path: &'static str| Message::signal(path, SESSION, "Closed")?.build(&());
        assert!(review.check(&closed("/remote")?).is_ok());
        assert!(review.check(&closed("/shortcuts")?).is_err());
        for (trigger, accepted) in [("F13", true), ("F14", false)] {
            let props = Fields::from([(
                "trigger_description".into(),
                Value::from(trigger).try_to_owned()?,
            )]);
            let changed = Message::signal(ROOT, GLOBAL, "ShortcutsChanged")?
                .build(&(&review.session, vec![(Kind::Profile.id(key), props)]))?;
            assert_eq!(review.check(&changed).is_ok(), accepted);
        }
        Ok(())
    }
}

#[derive(Default)]
struct State {
    held: Mutex<BTreeSet<Chord>>,
    closed: AtomicBool,
    status: Mutex<Option<Result<Grant, String>>>,
}
impl State {
    fn update(&self, key: Chord, down: bool) -> bool {
        let mut held = self.held.lock().unwrap();
        if down {
            held.insert(key)
        } else {
            held.remove(&key);
            false
        }
    }
}

struct Grant {
    bound: BTreeSet<Chord>,
    playback: Result<Option<Access>, String>,
}

pub(super) struct Listener {
    pub(super) keys: Routes,
    state: Arc<State>,
    _cancel: tokio::sync::oneshot::Sender<()>,
}
impl Listener {
    pub(super) fn start(keys: Routes, events: Events) -> Self {
        let (send, stop) = tokio::sync::oneshot::channel();
        let state = Arc::new(State::default());
        let listener = Self {
            keys: keys.clone(),
            state: state.clone(),
            _cancel: send,
        };
        let started = std::thread::Builder::new()
            .name("Wayland shortcuts".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(anyhow::Error::from)
                    .and_then(|rt| {
                        rt.block_on(future::race(
                            async {
                                let _ = stop.await;
                                Ok(())
                            },
                            listen(&keys, &events, &state),
                        ))
                    });
                state.closed.store(true, Ordering::SeqCst);
                if let Err(e) = result {
                    *state.status.lock().unwrap() =
                        Some(Err(format!("Wayland shortcut access failed. {e:#}")));
                    events.wake.now();
                }
            });
        if let Err(e) = started {
            *listener.state.status.lock().unwrap() = Some(Err(e.to_string()));
        }
        listener
    }
    pub(super) fn error(&self, chord: Chord) -> Option<String> {
        match &*self.state.status.lock().unwrap() {
            Some(Ok(a))
                if a.bound.contains(&chord) && !self.state.closed.load(Ordering::SeqCst) =>
            {
                if self.keys.get(&chord) == Some(&Kind::Macro) {
                    a.playback.as_ref().err().cloned()
                } else {
                    None
                }
            }
            Some(Ok(_)) => Some(format!(
                "Assign {} in the desktop shortcut prompt.",
                chord.label()
            )),
            Some(Err(e)) => Some(e.clone()),
            None => Some(PENDING.into()),
        }
    }
    pub(super) fn access(&self, chord: Chord) -> Option<Access> {
        let status = self.state.status.lock().ok()?;
        let grant = status.as_ref()?.as_ref().ok()?;
        let access = grant.playback.as_ref().ok()?.as_ref()?;
        (access.active()
            && grant.bound.contains(&chord)
            && self.keys.get(&chord) == Some(&Kind::Macro))
        .then(|| access.clone())
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.state.closed.store(true, Ordering::SeqCst);
    }
}

#[derive(Clone)]
pub struct Access {
    state: std::sync::Weak<State>,
    bus: Connection,
    owner: String,
    remote: Path,
}
impl Access {
    pub fn active(&self) -> bool {
        self.state
            .upgrade()
            .is_some_and(|s| !s.closed.load(Ordering::SeqCst))
    }
    pub fn same(&self, other: &Self) -> bool {
        self.state.ptr_eq(&other.state)
    }
    pub fn pressed(&self, chord: Chord) -> bool {
        self.state
            .upgrade()
            .is_some_and(|s| s.held.lock().unwrap().contains(&chord))
    }
    // Called on the playback worker, never on the UI or D-Bus thread.
    fn notify(&self, method: &str, body: &(Path, Options<'_>, i32, u32)) -> Result<()> {
        let bus = zbus::blocking::Connection::from(self.bus.clone());
        bus.call_method(Some(self.owner.as_str()), ROOT, Some(REMOTE), method, body)?;
        Ok(())
    }
    pub fn key(&self, code: u16, down: bool) -> Result<()> {
        self.notify(
            "NotifyKeyboardKeycode",
            &(
                self.remote.clone(),
                Options::new(),
                i32::from(code),
                u32::from(down),
            ),
        )
    }
    pub fn mouse(&self, id: u8, down: bool) -> Result<()> {
        let code = match id {
            1..=5 => 0x110 + i32::from(id - 1),
            9 | 10 | 104 | 105 => {
                if down {
                    let axis = u32::from(id >= 104);
                    let steps: i32 = if matches!(id, 9 | 104) { -1 } else { 1 };
                    let bus = zbus::blocking::Connection::from(self.bus.clone());
                    bus.call_method(
                        Some(self.owner.as_str()),
                        ROOT,
                        Some(REMOTE),
                        "NotifyPointerAxisDiscrete",
                        &(&self.remote, Options::new(), axis, steps),
                    )?;
                }
                return Ok(());
            }
            _ => bail!("Unsupported mouse button"),
        };
        self.notify(
            "NotifyPointerButton",
            &(self.remote.clone(), Options::new(), code, u32::from(down)),
        )
    }
}

// The same connection carries the shortcut session and the optional
// RemoteDesktop prompt. Check shortcut changes even while waiting for a
// response to that second prompt.
struct Review {
    session: Path,
    keys: Routes,
    map: Keymap,
    bound: BTreeSet<Chord>,
}
impl Review {
    fn check(&self, msg: &Message) -> Result<()> {
        let hdr = msg.header();
        let member = hdr.member().map(|m| m.as_str());
        if hdr.interface().is_some_and(|i| i == SESSION)
            && hdr.path().is_some_and(|p| p == &*self.session)
            && member == Some("Closed")
        {
            bail!("Desktop shortcut access ended. Enable the shortcut again to reconnect.");
        }
        if hdr.interface().is_some_and(|i| i == GLOBAL)
            && hdr.path().is_some_and(|p| p == ROOT)
            && member == Some("ShortcutsChanged")
        {
            let (path, list): (Path, Vec<(String, Fields)>) = msg.body().deserialize()?;
            ensure!(
                path != self.session || matching(&self.map, &self.keys, list) == self.bound,
                "The desktop shortcuts changed. Review the key combinations."
            );
        }
        Ok(())
    }
}

fn owner_lost(msg: &Message, owner: &str) -> Result<bool> {
    if msg.header().sender().is_none_or(|s| s.as_str() != DBUS) {
        return Ok(false);
    }
    let body = msg.body();
    let (name, old, new): (&str, &str, &str) = body.deserialize()?;
    Ok(name == SERVICE && old == owner && new != owner)
}

struct Portal {
    bus: Connection,
    owner: String,
    owners: MessageStream,
    stream: MessageStream,
    review: Option<Review>,
}
impl Portal {
    async fn open() -> Result<Self> {
        ensure!(
            std::env::var("DBUS_SESSION_BUS_ADDRESS")
                .is_ok_and(|s| s.starts_with("unix:") && !s.contains(';')),
            "A local session bus is required."
        );
        // Playback can still be releasing keys after the listener stops. Keep
        // the connection's I/O on the same runtime as blocking Access calls.
        let bus = tokio::task::spawn_blocking(|| {
            zbus::blocking::connection::Builder::session()?
                .method_timeout(Duration::from_secs(3))
                .build()
        })
        .await??
        .into_inner();
        // A restarted portal can disappear without closing either session.
        // Subscribe before activation so an early owner change cannot be lost.
        let changes = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(DBUS)?
            .interface(DBUS)?
            .path("/org/freedesktop/DBus")?
            .member("NameOwnerChanged")?
            .add_arg(SERVICE)?
            .build();
        let owners = MessageStream::for_match_rule(changes, &bus, Some(8)).await?;
        let version = bus
            .call_method(
                Some(SERVICE),
                ROOT,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(GLOBAL, "version"),
            )
            .await
            .context("This desktop needs the GlobalShortcuts portal")?;
        let owner = version
            .header()
            .sender()
            .context("Missing portal sender")?
            .to_string();
        // Subscribe before any requests. A portal can respond before the method returns.
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(owner.as_str())?
            .path_namespace(ROOT)?
            .build();
        let stream = MessageStream::for_match_rule(rule, &bus, Some(64)).await?;
        Ok(Self {
            bus,
            owner,
            owners,
            stream,
            review: None,
        })
    }
    async fn signal(&mut self) -> Result<Message> {
        loop {
            let msg = tokio::select! {
                biased;
                event = self.owners.next() => {
                    let change = event.context("Desktop portal disconnected")??;
                    if owner_lost(&change, &self.owner)? {
                        self.review = None;
                        bail!("The desktop portal exited. Enable the shortcut again to reconnect.");
                    }
                    continue;
                }
                msg = self.stream.next() => msg.context("Desktop portal disconnected")??,
            };
            let hdr = msg.header();
            if hdr.sender().is_some_and(|s| s.as_str() == self.owner) {
                if let Some(review) = &self.review
                    && let Err(e) = review.check(&msg)
                {
                    self.review = None;
                    return Err(e);
                }
                return Ok(msg);
            }
        }
    }
    async fn response(&mut self, request: Path) -> Result<Fields> {
        loop {
            let msg = self.signal().await?;
            let hdr = msg.header();
            if hdr.interface().is_some_and(|v| v == SESSION)
                && hdr.member().is_some_and(|v| v == "Closed")
            {
                bail!("The desktop closed the session.");
            }
            if hdr.path().is_some_and(|p| p == &*request)
                && hdr.interface().is_some_and(|i| i == REQUEST)
                && hdr.member().is_some_and(|m| m == "Response")
            {
                let (result, values): (u32, Fields) = msg.body().deserialize()?;
                ensure!(result == 0, "Desktop permission denied or cancelled.");
                return Ok(values);
            }
        }
    }
    async fn request<B: serde::Serialize + zbus::zvariant::DynamicType>(
        &mut self,
        interface: &str,
        method: &str,
        args: &B,
    ) -> Result<Fields> {
        let reply = self
            .bus
            .call_method(
                Some(self.owner.as_str()),
                ROOT,
                Some(interface),
                method,
                args,
            )
            .await
            .with_context(|| format!("This desktop could not start {interface}.{method}"))?;
        let path = reply.body().deserialize::<Path>()?;
        tokio::time::timeout(Duration::from_secs(120), self.response(path)).await?
    }
    async fn create(&mut self, interface: &str, token: &str) -> Result<Path> {
        let options = Options::from([("session_handle_token", Value::from(token))]);
        let mut fields = self
            .request(interface, "CreateSession", &(options,))
            .await?;
        let value = fields
            .remove("session_handle")
            .context("Missing desktop session handle")?;
        let handle = match &*value {
            Value::Str(s) => s.to_string(),
            Value::ObjectPath(p) => p.to_string(),
            _ => bail!("Invalid desktop session handle"),
        };
        Ok(Path::try_from(handle)?)
    }
}

// XDG Shortcuts uses XKB modifier names. A desktop may display these in
// a different order, with localized or toolkit-specific labels.
fn trigger(map: &Keymap, key: Chord) -> String {
    let mut result = String::new();
    for (i, name) in ["CTRL+", "SHIFT+", "ALT+", "LOGO+"].iter().enumerate() {
        if key.mods & (1 << i) != 0 {
            result.push_str(name);
        }
    }
    let symbol = map.trigger(Chord { mods: 0, ..key });
    if (4..=29).contains(&key.usage) {
        result.push_str(&symbol.to_ascii_lowercase());
    } else {
        result.push_str(&symbol);
    }
    result
}

fn split_trigger(mut value: &str) -> Option<(u8, &str)> {
    let mut modifiers = 0;
    loop {
        let (name, rest) = if let Some(gtk) = value.trim().strip_prefix('<') {
            gtk.split_once('>')?
        } else if let Some(pair) = value.split_once('+') {
            pair
        } else {
            return Some((modifiers, value.trim()));
        };
        let bit = match name.trim().to_ascii_uppercase().as_str() {
            "CTRL" | "CONTROL" | "PRIMARY" => 1,
            "SHIFT" => 2,
            "ALT" => 4,
            "LOGO" | "META" | "SUPER" | "WIN" => 8,
            _ => return None,
        };
        if modifiers & bit != 0 {
            return None;
        }
        modifiers |= bit;
        value = rest;
    }
}

fn matches_trigger(expected: &str, approved: &str) -> bool {
    let (Some((requested, symbol)), Some((actual, display))) =
        (split_trigger(expected), split_trigger(approved))
    else {
        return false;
    };
    if requested != actual || display.is_empty() {
        return false;
    }
    let short = symbol.strip_prefix("XF86").unwrap_or(symbol);
    display.eq_ignore_ascii_case(symbol)
        || display.eq_ignore_ascii_case(short)
        || short
            .strip_prefix("Launch")
            .is_some_and(|n| display == format!("Launch ({n})"))
}
fn matching(map: &Keymap, keys: &Routes, entries: Vec<(String, Fields)>) -> BTreeSet<Chord> {
    keys.keys()
        .copied()
        .filter(|c| {
            entries.iter().any(|(id, props)| {
                id == &keys[c].id(*c)
                    && props
                        .get("trigger_description")
                        .and_then(|v| <&str>::try_from(v).ok())
                        .is_some_and(|s| matches_trigger(&trigger(map, *c), s))
            })
        })
        .collect()
}

async fn playback(portal: &mut Portal, state: &Arc<State>) -> Result<Access> {
    let remote = portal.create(REMOTE, "playback").await?;
    // Keyboard and pointer only. Never request a screen stream or persistent token.
    let options = Options::from([("types", Value::from(3u32))]);
    portal
        .request(REMOTE, "SelectDevices", &(&remote, options))
        .await?;
    let fields = portal
        .request(REMOTE, "Start", &(&remote, "", Options::new()))
        .await?;
    let devices = fields
        .get("devices")
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or_default();
    ensure!(
        devices & 3 == 3,
        "Approve keyboard and pointer input for macro playback."
    );
    Ok(Access {
        state: Arc::downgrade(state),
        bus: portal.bus.clone(),
        owner: portal.owner.clone(),
        remote,
    })
}

fn needs_playback(keys: &Routes, bound: &BTreeSet<Chord>) -> bool {
    bound.iter().any(|c| keys.get(c) == Some(&Kind::Macro))
}

async fn listen(keys: &Routes, events: &Events, state: &Arc<State>) -> Result<()> {
    ensure!(keys.iter().all(|(&c, kind)| kind.accepts(c)), REQUIREMENTS);
    let map = Keymap::current();
    let mut portal = Portal::open().await?;
    let session = portal.create(GLOBAL, "shortcuts").await?;
    let labels = keys
        .iter()
        .map(|(c, kind)| {
            (
                kind.id(*c),
                format!("UnSynapsed {} · {}", kind.description(), c.label()),
                trigger(&map, *c),
            )
        })
        .collect::<Vec<_>>();
    let shortcuts = labels
        .iter()
        .map(|(key, label, symbol)| {
            (
                key.as_str(),
                Options::from([
                    ("description", Value::from(label.as_str())),
                    ("preferred_trigger", Value::from(symbol.as_str())),
                ]),
            )
        })
        .collect::<Vec<_>>();
    let mut fields = portal
        .request(
            GLOBAL,
            "BindShortcuts",
            &(&session, shortcuts, "", Options::new()),
        )
        .await?;
    let list = fields
        .remove("shortcuts")
        .context("Missing approved shortcuts")?;
    let bound = matching(&map, keys, Vec::<(String, Fields)>::try_from(list)?);
    ensure!(
        !bound.is_empty(),
        "Approve the requested shortcuts unchanged in the desktop shortcut prompt."
    );
    let needs_remote = needs_playback(keys, &bound);
    portal.review = Some(Review {
        session,
        map,
        keys: keys.clone(),
        bound,
    });
    let playback = if needs_remote {
        playback(&mut portal, state)
            .await
            .map(Some)
            .map_err(|e| format!("Wayland macro access failed. {e:#}"))
    } else {
        Ok(None)
    };
    // RemoteDesktop denial alone leaves device shortcuts usable. A
    // revoked or changed GlobalShortcuts grant invalidates all triggers.
    let review = portal
        .review
        .as_ref()
        .context("Desktop shortcuts changed during approval. Review the key combinations.")?;
    let remote = playback
        .as_ref()
        .ok()
        .and_then(|p| p.as_ref())
        .map(|a| a.remote.clone());
    let enabled: BTreeMap<_, _> = review
        .bound
        .iter()
        .filter(|&&c| keys[&c] != Kind::Macro || remote.is_some())
        .map(|&c| (keys[&c].id(c), c))
        .collect();
    *state.status.lock().unwrap() = Some(Ok(Grant {
        bound: review.bound.clone(),
        playback,
    }));
    events.wake.now();
    loop {
        let msg = portal.signal().await?;
        let hdr = msg.header();
        let member = hdr.member().map(|m| m.as_str());
        if hdr.interface().is_some_and(|i| i == SESSION)
            && hdr
                .path()
                .is_some_and(|p| remote.as_ref().is_some_and(|r| p == &**r))
            && member == Some("Closed")
        {
            bail!("Desktop access ended. Enable the shortcut again to reconnect.");
        }
        if hdr.interface().is_none_or(|i| i != GLOBAL) || hdr.path().is_none_or(|p| p != ROOT) {
            continue;
        }
        if matches!(member, Some("Activated" | "Deactivated")) {
            let (path, id, _, _): (Path, String, u64, Fields) = msg.body().deserialize()?;
            if portal.review.as_ref().is_some_and(|r| path == r.session)
                && let Some(&key) = enabled.get(&id)
                && state.update(key, member == Some("Activated"))
            {
                events.notify(key);
            }
        }
    }
}
