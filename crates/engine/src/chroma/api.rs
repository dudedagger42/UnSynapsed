//! One REST instance per SDK registration. Effects are local to a session,
//! not global presets. Only PUT can publish pixels to a worker.
use super::{Address, Feed, Frame, Kind};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) const EXPIRY: Duration = Duration::from_secs(15);
const MAX_EFFECTS: usize = 4096;
const MAX_GROUP: usize = 256;
const BAD_PARAMETER: i32 = 87;
const NOT_FOUND: i32 = 1168;

pub(super) struct Session {
    feed: Feed,
    pub id: u64,
    kinds: BTreeSet<Kind>,
    effects: BTreeMap<String, (Address, Arc<Frame>)>,
    pub last: Instant,
    tick: u64,
    closed: bool,
}

fn guid() -> Option<String> {
    let mut bytes = [0u8; 16];
    SystemRandom::new().fill(&mut bytes).ok()?;
    bytes[6] = bytes[6] & 15 | 0x40;
    bytes[8] = bytes[8] & 63 | 0x80;
    let id = format!("{:032X}", u128::from_be_bytes(bytes));
    Some(format!(
        "{}-{}-{}-{}-{}",
        &id[..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..]
    ))
}

fn result(code: i32) -> Value {
    json!({"result":code})
}
fn text(s: &str, max: usize) -> bool {
    s.chars().count() <= max && !s.chars().any(char::is_control)
}

impl Session {
    pub fn open(feed: &Feed, info: &Value) -> Option<Self> {
        let title = info["title"].as_str()?.trim();
        if title.is_empty() || !text(title, 64) {
            return None;
        }
        let game = match info["category"].as_str()? {
            "game" => true,
            "application" => false,
            _ => return None,
        };
        let devices = info["device_supported"]
            .as_array()
            .filter(|d| !d.is_empty() && d.len() <= 6)?;
        let kinds = devices
            .iter()
            .map(|name| Kind::parse(name.as_str()?))
            .collect::<Option<BTreeSet<_>>>()?;
        let id = feed.state().register(title.into(), game);
        Some(Self {
            feed: feed.clone(),
            id,
            kinds,
            effects: BTreeMap::new(),
            last: Instant::now(),
            tick: 0,
            closed: false,
        })
    }

    pub fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            self.feed.state().clients.remove(&self.id);
            self.effects.clear();
        }
    }

    pub fn expired(&self, now: Instant) -> bool {
        self.closed || now.saturating_duration_since(self.last) >= EXPIRY
    }

    pub fn command(&mut self, method: &str, path: &str, body: &Value) -> Value {
        let now = Instant::now();
        if self.expired(now) {
            self.close();
            return result(NOT_FOUND);
        }
        let Some(suffix) = path.strip_prefix("/chromasdk") else {
            return result(BAD_PARAMETER);
        };
        let response = match (method, suffix) {
            ("DELETE", "" | "/") => {
                self.close();
                Some(result(0))
            }
            ("PUT", "/heartbeat") => {
                self.tick += 1;
                Some(json!({"tick":self.tick}))
            }
            ("PUT" | "DELETE", "/effect") => self.stored(body, method == "DELETE"),
            ("PUT", "/effect/remove") => self.stored(body, true),
            ("POST" | "PUT", endpoint) => endpoint
                .strip_prefix('/')
                .and_then(|path| self.draw(path, body, method == "POST")),
            _ => None,
        };
        if let Some(v) = response {
            self.last = now;
            v
        } else {
            result(BAD_PARAMETER)
        }
    }

    fn draw(&mut self, path: &str, body: &Value, store: bool) -> Option<Value> {
        // Unity's older /keyboard/custom etc. only apply to device classes.
        // Both request formats share the registration and session limits.
        let (address, operation) = match path.split_once('/') {
            Some((name, op)) => (Address(Kind::parse(name)?, None), Some(op)),
            None => (Address::parse(path)?, None),
        };
        let kind = address.0;
        if !self.kinds.contains(&kind) {
            return None;
        }
        let parse = |v: &Value| match operation {
            Some(op) => Frame::unity(kind, op, v),
            None => Frame::parse(kind, v),
        };
        if !store {
            let frame = Arc::new(parse(body)?);
            address.publish(
                &mut self.feed.state().clients.get_mut(&self.id)?.frames,
                frame,
            );
            return Some(result(0));
        }
        let group = body.get("effects").filter(|_| operation.is_none());
        let defs = match group {
            Some(group) => group.as_array()?.as_slice(),
            None => std::slice::from_ref(body),
        };
        if defs.is_empty()
            || defs.len() > MAX_GROUP
            || self.effects.len() + defs.len() > MAX_EFFECTS
        {
            return None;
        }
        // Validate the whole group before allocating a single effect ID.
        let frames = defs
            .iter()
            .map(|v| Some((guid()?, Arc::new(parse(v)?))))
            .collect::<Option<Vec<_>>>()?;
        let mut results = Vec::with_capacity(defs.len());
        for (id, frame) in frames {
            results.push(json!({"id":&id,"result":0}));
            self.effects.insert(id, (address, frame));
        }
        if group.is_some() {
            Some(json!({"results":results}))
        } else {
            results.pop()
        }
    }

    fn stored(&mut self, body: &Value, delete: bool) -> Option<Value> {
        // Unity's EffectIdentifierInput serializes the unused field as null.
        let group = body.get("ids").filter(|v| !v.is_null());
        let single = body.get("id").filter(|v| !v.is_null());
        let ids = match (group, single) {
            (Some(v), None) => v.as_array()?.as_slice(),
            (None, Some(id)) => std::slice::from_ref(id),
            _ => return None,
        };
        if ids.is_empty() || ids.len() > MAX_GROUP {
            return None;
        }
        let keys = ids
            .iter()
            .map(|v| Some(v.as_str().filter(|s| s.len() == 36)?.to_ascii_uppercase()))
            .collect::<Option<Vec<_>>>()?;
        let mut feed = self.feed.state();
        let client = feed.clients.get_mut(&self.id)?;
        let mut results = Vec::with_capacity(keys.len());
        for id in keys {
            let known = if delete {
                self.effects.remove(&id).is_some()
            } else if let Some((address, frame)) = self.effects.get(&id) {
                address.publish(&mut client.frames, frame.clone());
                true
            } else {
                false
            };
            results.push(result(if known { 0 } else { NOT_FOUND }));
        }
        if group.is_some() {
            Some(json!({"results":results}))
        } else {
            results.pop()
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}
