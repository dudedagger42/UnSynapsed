//! Calibration belongs to a physical controller, independent of its profile.
//! A running capture lives alongside the verified link. A refresh, unplug or
//! replacement of that link invalidates the capture before any flash write.
mod measure;
mod protocol;
pub(super) use protocol::allowed;
pub mod bumper;
#[cfg(test)]
mod tests;
use super::{Layout, layout, wire};
use crate::catalog::{Session, SpecialSession};
use crate::link::Link;
use anyhow::{Context, Result, ensure};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Part {
    Left = 1,
    Right = 2,
    LeftTrigger = 4,
    RightTrigger = 8,
}
impl Part {
    pub const STICKS: [Self; 2] = [Self::Left, Self::Right];
    pub const TRIGGERS: [Self; 2] = [Self::LeftTrigger, Self::RightTrigger];
    pub fn trigger(self) -> bool {
        matches!(self, Self::LeftTrigger | Self::RightTrigger)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "Left Thumbstick",
            Self::Right => "Right Thumbstick",
            Self::LeftTrigger => "Left Trigger",
            Self::RightTrigger => "Right Trigger",
        }
    }
    fn axis(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Right => 2,
            Self::LeftTrigger => 4,
            Self::RightTrigger => 5,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Spec {
    full: u16,
    model: u16,
}
pub fn spec(pid: u16) -> Option<Spec> {
    let route = layout(pid)?;
    (route.variant != "Receiver")
        .then(|| Spec::new(route.model))
        .flatten()
}
impl Spec {
    fn new(model: u16) -> Option<Self> {
        let full = match model {
            0xa45 => 1024,
            0xa4c | 0xa57 | 0xa5a | 0x1025 | 0x1030 => 4096,
            0xa74 | 0xa7c => 8192,
            _ => return None,
        };
        Some(Self { full, model })
    }
    pub fn triggers(self) -> bool {
        self.full == 8192
    }
    fn validate(self, part: Part) -> Result<()> {
        ensure!(
            !part.trigger() || self.triggers(),
            "No trigger calibration on this controller"
        );
        Ok(())
    }
    fn limits(self, part: Part) -> (u16, u16) {
        match (self.model, part) {
            (0xa74, Part::LeftTrigger) => (500, 1490),
            (0xa74, Part::RightTrigger) => (600, 1600),
            (0xa7c, Part::LeftTrigger) => (400, 1400),
            (0xa7c, Part::RightTrigger) => (500, 1500),
            _ => (0, u16::MAX),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Raw([u16; 6]);
impl Raw {
    fn points(self, spec: Spec) -> [[f32; 2]; 2] {
        let mid = f32::from(spec.full) / 2.;
        Part::STICKS.map(|part| {
            let i = part.axis();
            [
                f32::from(self.0[i]) / mid - 1.,
                1. - f32::from(self.0[i + 1]) / mid,
            ]
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Test,
    Begin(Part),
    Read(u64),
    Next(u64),
    Save(u64),
}
#[derive(Clone, Copy, Debug)]
pub struct State {
    pub token: u64,
    pub part: Option<Part>,
    pub sticks: [[f32; 2]; 2],
    pub step: usize,
    pub ready: bool,
    pub saved: bool,
    pub pressure: f32,
    pub progress: f32,
}
impl State {
    fn live(spec: Spec, raw: Raw) -> Self {
        Self {
            token: 0,
            part: None,
            sticks: raw.points(spec),
            step: 0,
            ready: false,
            saved: false,
            pressure: 0.,
            progress: 0.,
        }
    }
}
pub(in crate::catalog) struct Capture {
    pub(in crate::catalog) pid: u16,
    token: u64,
    part: Part,
    previous: protocol::Values,
    last: Instant,
    progress: measure::Progress,
    state: State,
}
fn next_token() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
fn check_transport(link: &mut Link, spec: Spec) -> Result<()> {
    if spec.model == 0xa4c {
        wire::require_wired_v3_pro(link.io.as_mut())?;
    }
    Ok(())
}

impl Session {
    pub fn calibrate_controller(&mut self, pid: u16, action: Action) -> Result<State> {
        let spec = spec(pid).context("Connect a supported controller by USB")?;
        let (link, _) = self
            .0
            .as_mut()
            .filter(|(l, _)| l.pid == pid)
            .context("Read this controller first")?;
        let old = self
            .1
            .take_if(|s| matches!(s, SpecialSession::Controller(_)));
        ensure!(self.1.is_none(), "Read this controller again");
        let run = match action {
            Action::Test => return Ok(State::live(spec, protocol::raw(link, spec)?)),
            Action::Begin(part) => {
                spec.validate(part)?;
                check_transport(link, spec)?;
                let previous = protocol::read(link, spec, part)?;
                let raw = protocol::raw(link, spec)?;
                let token = next_token();
                let state = State {
                    token,
                    part: Some(part),
                    ..State::live(spec, raw)
                };
                Box::new(Capture {
                    pid,
                    token,
                    part,
                    previous,
                    last: Instant::now(),
                    state,
                    progress: measure::Progress::begin(spec, part, raw)?,
                })
            }
            Action::Read(id) | Action::Next(id) | Action::Save(id) => {
                let Some(SpecialSession::Controller(mut run)) = old else {
                    anyhow::bail!("Calibration expired. Start again.")
                };
                ensure!(
                    run.pid == pid
                        && id == run.token
                        && run.last.elapsed() < Duration::from_secs(30),
                    "The controller changed or calibration expired. Start again."
                );
                let progress = &mut run.progress;
                if matches!(action, Action::Save(_)) {
                    let next = progress
                        .result()
                        .context("Complete the calibration steps first")?;
                    check_transport(link, spec)?;
                    protocol::commit(link, spec, run.part, run.previous, next)?;
                    run.state.saved = true;
                    return Ok(run.state);
                }
                let raw = protocol::raw(link, spec)?;
                let now = Instant::now();
                run.state.sticks = raw.points(spec);
                if progress.observe(
                    spec,
                    run.part,
                    raw,
                    now,
                    matches!(action, Action::Next(_)),
                    &mut run.state,
                )? {
                    // Average five fresh readings after the hold, at least
                    // 10 ms apart on both the Sage and SagePC transports.
                    let mut values = [0; 5];
                    for slot in &mut values {
                        *slot = protocol::raw(link, spec)?.0[run.part.axis()];
                    }
                    progress.trigger_mean(spec, run.part, values, &mut run.state)?;
                }
                run.last = Instant::now();
                run
            }
        };
        let result = run.state;
        self.1 = Some(SpecialSession::Controller(run));
        Ok(result)
    }
}
