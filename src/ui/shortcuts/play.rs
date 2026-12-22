//! Sequential playback for explicitly reviewed desktop shortcuts. Keep
//! small references in the queue, never copies of an expanded timeline.
use super::*;
use playback::Target;
use std::{collections::VecDeque, time::Instant};

#[derive(Clone, Debug)]
pub(super) struct Request {
    pub key: Chord,
    pub name: String,
    pub revision: [u8; 32],
    pub method: Playback,
}
impl Request {
    fn armed(&self, links: &[Link]) -> bool {
        links.iter().any(|l|l.enabled && l.chord==self.key &&
            matches!(&l.action,Destination::Macro{name,revision,method} if name==&self.name && revision==&self.revision && method==&self.method))
    }
}

#[derive(Default)]
pub(super) struct Queue(VecDeque<(Instant, Request)>);

impl Queue {
    fn push(&mut self, now: Instant, item: Request) -> bool {
        if self.0.len() >= 31 {
            return false;
        }
        self.0.push_back((now, item));
        true
    }
    fn pop(&mut self, now: Instant, links: &[Link]) -> Option<Request> {
        let (t, r) = self.0.pop_front()?;
        if now.saturating_duration_since(t) >= Duration::from_secs(120) || !r.armed(links) {
            self.0.clear();
            return None;
        }
        Some(r)
    }
}

impl State {
    pub(super) fn cancel_playback(&mut self) {
        self.device_step = None;
        self.playing = None;
        self.queue.0.clear();
    }
}

impl App {
    pub(super) fn play_link(&mut self, ctx: &Context, request: Request) {
        if let Some(active) = &self.shortcuts.playing {
            if request.method != Playback::Queue {
                self.shortcuts.cancel_playback();
                return;
            }
            if !active.target.active() {
                self.shortcuts.cancel_playback();
            } else if matches!(active.method, Playback::Held | Playback::Toggle)
                || active.combined.is_some()
            {
                self.msg = "Stop the current shortcut before starting a queue.".into();
                return;
            } else {
                if !self.shortcuts.queue.push(Instant::now(), request) {
                    self.shortcuts.cancel_playback();
                    self.info("Macro queue full. Playback stopped.");
                }
                return;
            }
        }
        self.start_item(ctx, request, None);
    }
    fn start_item(&mut self, ctx: &Context, r: Request, target: Option<&Target>) {
        let next = self
            .shortcuts
            .sequences
            .get(&r.key)
            .filter(|s| s.0 == r.revision)
            .map_or(0, |s| s.1);
        let triggers = self
            .global_links()
            .iter()
            .filter(|l| l.enabled)
            .map(|l| l.chord)
            .collect::<Vec<_>>();
        match playback::Session::start(
            r.key,
            &self.shortcuts.registry,
            playback::Shortcut {
                name: &r.name,
                library: &self.library.macros,
                approved: r.revision,
                triggers: &triggers,
                method: r.method,
                target,
            },
            &self.shortcuts.writer,
            next,
            &wake(ctx),
        ) {
            Ok(session) => self.shortcuts.playing = Some(session),
            Err(e) => {
                self.shortcuts.cancel_playback();
                self.info(e.to_string());
            }
        }
    }
    pub(super) fn poll_button6(&mut self, ctx: &Context) {
        let Some(mut session) = self.shortcuts.button6.take() else {
            return;
        };
        // Dropping the session cancels playback, joins the worker and
        // releases the button even if its physical source has disappeared.
        if self.editor.game_take.is_some() || !self.global_links().iter().any(|l| {
            l.enabled
                && matches!(l.action, Destination::MouseButton6 { model } if self.button6_available(model))
                && session.trigger.is_some_and(|key| l.conflicts(key, false))
        }) {
            return;
        }
        match session.tick() {
            Ok(playback::Progress::Playing) => {
                self.shortcuts.button6 = Some(session);
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Ok(playback::Progress::Done | playback::Progress::Interrupted) => {}
            Err(e) => self.info(e.to_string()),
        }
    }
    pub(super) fn poll_shortcut_playback(&mut self, ctx: &Context) {
        let Some(mut s) = self.shortcuts.playing.take() else {
            return;
        };
        let links = self.global_links();
        let armed = (s.trigger.is_none()
            && self
                .active_stand_id()
                .is_some_and(|v| self.shortcuts.stand.is_active(v)))
            || links.iter().any(|l| {
                l.enabled
                    && Some(l.chord) == s.trigger
                    && match &l.action {
                        Destination::Macro {
                            revision, method, ..
                        } => s.combined.is_none() && *revision == s.revision && *method == s.method,
                        Destination::Combined(c) => Some(c) == s.combined.as_ref(),
                        _ => false,
                    }
            });
        if !armed || self.shortcuts.queue.0.iter().any(|(_, q)| !q.armed(links)) {
            self.shortcuts.cancel_playback();
            return;
        }
        if let Some(r) = s.request() {
            self.perform_macro_control(r, s.target.active());
            self.shortcuts.playing = Some(s);
            return;
        }
        match s.tick() {
            Ok(playback::Progress::Playing) => {
                self.shortcuts.playing = Some(s);
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Ok(playback::Progress::Done) => {
                // Starting a worker doesn't mean it delivered the step. An
                // interruption must leave the sequence on the unfinished part.
                if s.combined.is_none()
                    && let Some(key) = s.trigger
                {
                    self.shortcuts
                        .sequences
                        .insert(key, (s.revision, s.next_command()));
                }
                if !self.shortcuts.queue.0.is_empty() {
                    let links = self.global_links().to_vec();
                    if let Some(r) = self.shortcuts.queue.pop(Instant::now(), &links) {
                        self.start_item(ctx, r, Some(&s.target));
                    }
                }
            }
            Ok(playback::Progress::Interrupted) => self.shortcuts.cancel_playback(),
            Err(e) => {
                self.shortcuts.cancel_playback();
                self.info(e.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn order_repeated_taps_and_cancel_on_edit_or_expiry() {
        let mut q = Queue::default();
        let now = Instant::now();
        let links = [104, 105].map(|usage| Link {
            chord: Chord { usage, mods: 0 },
            enabled: true,
            action: Destination::Macro {
                name: usage.to_string(),
                revision: [usage; 32],
                method: Playback::Queue,
            },
        });
        let entry = |usage: u8| Request {
            key: Chord { usage, mods: 0 },
            name: usage.to_string(),
            revision: [usage; 32],
            method: Playback::Queue,
        };
        for i in [105, 105, 104, 105] {
            assert!(q.push(now, entry(i)));
        }
        for i in [105, 105] {
            assert_eq!(q.pop(now, &links).unwrap().key.usage, i);
        }
        let mut stale = links.clone();
        stale[0].enabled = false;
        assert!(q.pop(now, &stale).is_none() && q.0.is_empty());
        for _ in 0..31 {
            assert!(q.push(now, entry(105)));
        }
        assert!(!q.push(now, entry(105)));
        assert!(q.pop(now + Duration::from_secs(120), &links).is_none() && q.0.is_empty());
    }
    #[test]
    fn previous_saved_desktop_links_still_play_once() {
        let mut old = serde_json::json!({"Macro":{"name":"sample","revision":vec![1;32]}});
        let d = serde_json::from_value::<Destination>(old.take()).unwrap();
        assert!(matches!(
            d,
            Destination::Macro {
                method: Playback::Once,
                ..
            }
        ));
    }
}
