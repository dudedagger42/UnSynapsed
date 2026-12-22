//! Session-only audio routing. Mic preview and the stream mixer open only
//! selected inputs. No default-device changes, file recording or virtual drivers.
use super::{
    backend,
    outputs::{self, Key, List},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
pub mod broadcast;
mod dsp;
trait Render: Send + 'static {
    fn render(&mut self, samples: usize, n: usize, set: impl FnMut(usize, f32));
}
#[cfg(any(windows, target_os = "macos"))]
mod native;
#[cfg(target_os = "linux")]
mod pulse;
#[cfg(any(windows, target_os = "macos"))]
use native::play;
#[cfg(target_os = "linux")]
use pulse::play;
pub mod spatial;
pub mod spectrum;
#[cfg(test)]
mod tests;
pub mod voice;
pub const SPEAKERS: &str = "Speaker Configurations";
pub const HEADPHONES: &str = "Spatial Audio";
pub fn demo(pid: u16) -> Option<&'static str> {
    if supported(pid) {
        Some(SPEAKERS)
    } else if spatial::supported(pid) {
        Some(HEADPHONES)
    } else {
        None
    }
}
pub fn supported(pid: u16) -> bool {
    matches!(pid, 1392 | 1442 | 3942)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub pid: u16,
    pub front: Option<Key>,
    pub rear: Option<Key>,
    /// None mirrors the front playback endpoint. A third, independent source
    /// lets this app process both speakers without hearing its own output.
    pub source: Option<Key>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Test,
    Align,
    /// Plays a user-selected channel or all speakers in clockwise order.
    Audition {
        height: bool,
        channel: Option<u8>,
    },
    Live,
    Mic,
}
impl Mode {
    pub fn duration(self) -> Option<Duration> {
        match self {
            Self::Test => Some(Duration::from_secs(8)),
            Self::Align => Some(Duration::from_secs(12)),
            Self::Audition { height, channel } => Some(Duration::from_secs(if channel.is_some() {
                1
            } else if height {
                11
            } else {
                7
            })),
            Self::Live => None,
            Self::Mic => Some(Duration::from_secs(60)),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mix {
    pub master: u8,
    pub front: u8,
    pub rear: u8,
    pub mute: bool,
    pub delay: i16,
    pub duplicate: bool,
    pub eq: [[i8; 3]; 2],
    pub headphones: Option<spatial::Plan>,
    pub mic: Option<voice::Plan>,
}
impl Default for Mix {
    fn default() -> Self {
        Self {
            master: 100,
            front: 100,
            rear: 80,
            mute: false,
            delay: 0,
            duplicate: false,
            eq: [[0; 3]; 2],
            headphones: None,
            mic: None,
        }
    }
}
impl Mix {
    pub fn valid(&self) -> bool {
        self.headphones.is_none_or(|p| p.valid())
            && self
                .mic
                .is_none_or(|p| self.headphones.is_none() && p.valid())
            && self.master <= 100
            && self.front <= 100
            && self.rear <= 100
            && (-100..=100).contains(&self.delay)
            && self.eq.iter().flatten().all(|g| (-6..=6).contains(g))
    }
}
#[derive(Debug, PartialEq)]
enum Source {
    Monitor(String),
    SelectedInput(String),
    Microphone(voice::Input),
}
#[derive(Debug)]
struct Endpoints {
    front: Option<String>,
    rear: String,
    source: Option<Source>,
}
impl Route {
    pub fn render_product(&self, pid: Option<u16>) -> bool {
        if crate::catalog::PRODUCTS
            .get(&self.pid)
            .is_some_and(|p| p.family == "Laptop")
        {
            pid.is_none()
        } else {
            pid == Some(self.pid)
        }
    }
    pub fn ready(self, list: &List) -> bool {
        if self.front.is_none() {
            return (spatial::supported(self.pid)
                || crate::catalog::game_audio::Output.available(self.pid))
                && self.rear.is_some()
                && self.rear != self.source
                && list
                    .available
                    .iter()
                    .any(|o| self.render_product(o.pid) && self.rear == Some(o.key))
                && self.source.is_none_or(|id| {
                    list.available
                        .iter()
                        .any(|o| o.pid != Some(self.pid) && o.key == id)
                });
        }
        let (Some(front), Some(rear)) = (self.front, self.rear) else {
            return false;
        };
        supported(self.pid)
            && front != rear
            && list
                .available
                .iter()
                .any(|e| e.key == front && e.pid != Some(self.pid))
            && list
                .available
                .iter()
                .any(|e| e.key == rear && e.pid == Some(self.pid))
            && self.source.is_none_or(|s| {
                s != rear
                    && s != front
                    && list
                        .available
                        .iter()
                        .any(|e| e.key == s && e.pid != Some(self.pid))
            })
    }
    fn resolve(self, devices: &outputs::Endpoints, mode: Mode) -> Result<Endpoints> {
        let list = outputs::describe(devices)?;
        let name = |id| {
            devices
                .1
                .iter()
                .find(|(n, _, _)| Some(outputs::key(n)) == id)
                .map(|(s, _, _)| s.clone())
                .context("Speaker disconnected")
        };
        if mode == Mode::Mic {
            ensure!(
                voice::ready(self, &list),
                "Select the headset and its microphone."
            );
            return Ok(Endpoints {
                front: None,
                rear: name(self.rear)?,
                source: Some(Source::Microphone(voice::resolve(self)?)),
            });
        }
        ensure!(
            self.ready(&list),
            "Confirm the front, rear and source devices."
        );
        let live = mode == Mode::Live;
        Ok(Endpoints {
            front: (self.front.is_some() && (!live || self.source.is_some()))
                .then(|| name(self.front))
                .transpose()?,
            rear: name(self.rear)?,
            source: live
                .then(|| name(self.source.or(self.front)))
                .transpose()?
                .map(Source::Monitor),
        })
    }
}

#[derive(Clone)]
struct Shared {
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    mix: Arc<Mutex<Mix>>,
    opened: Arc<AtomicBool>,
    peak: Arc<std::sync::atomic::AtomicU8>,
    playing: Arc<std::sync::atomic::AtomicU8>,
}
impl Shared {
    fn new(mix: Mix) -> Self {
        Self {
            stop: Default::default(),
            failed: Default::default(),
            mix: Arc::new(Mutex::new(mix)),
            opened: Default::default(),
            playing: Default::default(),
            peak: Default::default(),
        }
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.failed.load(Ordering::Acquire)
    }
    fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
    fn fail(&self) {
        self.failed.store(true, Ordering::Release);
    }
    #[cfg(any(windows, target_os = "macos"))]
    fn follow(&self, mode: Mode) -> Result<()> {
        let start = Instant::now();
        self.opened.store(true, Ordering::Release);
        while !self.stopped() && mode.duration().is_none_or(|end| start.elapsed() < end) {
            thread::park_timeout(Duration::from_millis(20));
        }
        ensure!(
            !self.failed.load(Ordering::Acquire),
            "Playback stopped. Check the selected audio devices."
        );
        Ok(())
    }
}
pub struct Session {
    pub route: Route,
    pub mode: Mode,
    pub profile: String,
    handle: Option<JoinHandle<Result<()>>>,
    shared: Shared,
}
impl Session {
    pub fn start(route: Route, profile: String, mix: Mix, mode: Mode) -> Result<Self> {
        ensure!(
            ((mode == Mode::Mic
                && voice::supported(route.pid)
                && route.front.is_none()
                && route.source.is_some()
                && mix.mic.is_some())
                || (supported(route.pid)
                    && route.front.is_some()
                    && mix.headphones.is_none()
                    && mix.mic.is_none()
                    && matches!(mode, Mode::Live | Mode::Test | Mode::Align))
                || ((spatial::supported(route.pid)
                    || mode == Mode::Live
                        && crate::catalog::game_audio::Output.available(route.pid))
                    && route.front.is_none()
                    && mix.headphones.is_some()
                    && match mode {
                        Mode::Live => route.source.is_some(),
                        Mode::Audition { height, channel } =>
                            (!height || spatial::height(route.pid))
                                && channel.is_none_or(|n| n < if height { 11 } else { 7 }),
                        _ => false,
                    }))
                && mix.valid()
                && !mix.mute,
            "Check the speaker volumes and the selected outputs."
        );
        ensure!(
            mode != Mode::Live || route.source.is_some() || mix.delay >= 0,
            "A negative offset needs an independent source for the front speakers."
        );
        Self::spawn(route, profile, mix, mode, move |bus| {
            let devices = route.resolve(&backend::endpoints(super::Flow::Playback)?, mode)?;
            if bus.stopped() {
                return Ok(());
            }
            play(devices, bus, mode)
        })
    }
    fn spawn(
        route: Route,
        profile: String,
        mix: Mix,
        mode: Mode,
        run: impl FnOnce(Shared) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let shared = Shared::new(mix);
        let bus = shared.clone();
        let handle = thread::Builder::new()
            .name("audio-processing".into())
            .spawn(crate::catalog::units::scoped(move || run(bus)))?;
        Ok(Self {
            route,
            mode,
            profile,
            shared,
            handle: Some(handle),
        })
    }
    pub fn peak(&self) -> u8 {
        self.shared.peak.swap(0, Ordering::Relaxed)
    }
    pub fn channel(&self) -> Option<u8> {
        self.shared.playing.load(Ordering::Relaxed).checked_sub(1)
    }
    pub fn opened(&self) -> bool {
        self.shared.opened.load(Ordering::Acquire)
    }
    pub fn update(&self, mix: Mix) {
        if mix.valid()
            && (self.mode != Mode::Live || self.route.source.is_some() || mix.delay >= 0)
            && (self.mode == Mode::Mic) == mix.mic.is_some()
            && (self.route.front.is_none() == (mix.headphones.is_some() || mix.mic.is_some()))
            && let Ok(mut current) = self.shared.mix.lock()
        {
            *current = mix
        }
    }
    pub fn stop(&self) {
        self.shared.stop();
        if let Some(h) = &self.handle {
            h.thread().unpark();
        }
    }
    pub fn poll(&mut self) -> Option<Result<()>> {
        if self.handle.as_ref()?.is_finished() {
            return Some(
                self.handle.take()?.join().unwrap_or_else(|_| {
                    Err(anyhow::anyhow!("Speaker playback ended unexpectedly."))
                }),
            );
        }
        None
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}
