//! Opt-in local sensor sampling for the system information display. It
//! never queries a fan controller or uses an input device.
use super::{Field, Layout};
use crate::catalog::system::cooling::{profile::Sensor, sensors::Reader};
use anyhow::{Context, Result, ensure};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as platform;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Values {
    pub cpu: Option<u8>,
    pub gpu: Option<u8>,
    pub memory: Option<u8>,
    pub cpu_temp: Option<u16>,
    pub gpu_temp: Option<u16>,
    pub battery: Option<u8>,
}

#[derive(Clone, Copy)]
struct Ticks {
    all: u64,
    idle: u64,
}
fn load(used: u64, total: u64) -> Option<u8> {
    if total == 0 || used > total {
        return None;
    }
    Some(((u128::from(used) * 100 + u128::from(total) / 2) / u128::from(total)) as u8)
}
impl Ticks {
    fn since(self, prev: Self) -> Option<u8> {
        let delta = self.all.checked_sub(prev.all)?;
        load(delta.checked_sub(self.idle.checked_sub(prev.idle)?)?, delta)
    }
}

struct Monitor {
    prev: Option<Ticks>,
    heat: Option<Reader>,
    gpu: Option<platform::Gpu>,
    memory: bool,
    battery: bool,
}
impl Monitor {
    fn new(layout: &Layout) -> Self {
        let need = |key| layout.contains(key);
        let temperature = match (need(Field::Temperature), need(Field::GraphicsTemperature)) {
            (true, true) => Some(Sensor::Both),
            (false, true) => Some(Sensor::Gpu),
            (true, false) => Some(Sensor::Cpu),
            _ => None,
        };
        Self {
            prev: if need(Field::Cpu) {
                platform::ticks()
            } else {
                None
            },
            heat: temperature.and_then(|s| Reader::new(s).ok()),
            gpu: if need(Field::Gpu) {
                platform::Gpu::open()
            } else {
                None
            },
            memory: need(Field::Memory),
            battery: need(Field::Battery),
        }
    }
    fn read(&mut self) -> Values {
        let mut v = Values::default();
        if let Some(old) = self.prev
            && let Some(next) = platform::ticks()
        {
            v.cpu = next.since(old);
            self.prev = Some(next);
        }
        if self.memory {
            v.memory = platform::memory();
        }
        if self.battery {
            v.battery = crate::catalog::system::banks::Supply::sample().percent;
        }
        v.gpu = self.gpu.as_mut().and_then(|g| g.utilization());
        if let Some(reader) = &mut self.heat
            && let Ok(temps) = reader.read()
        {
            v.cpu_temp = temps.cpu;
            v.gpu_temp = temps.gpu;
        }
        v
    }
}

/// Dropping the last handle stops sampling, including a preview that was
/// cancelled before the first result. A blocked provider cannot stall USB.
#[derive(Clone)]
pub struct Source {
    _stop: mpsc::Sender<()>,
    last: Arc<Mutex<Option<(Instant, Values)>>>,
    pub(super) layout: Layout,
}
impl Source {
    pub fn new(layout: Layout) -> Result<Self> {
        let (_stop, stop) = mpsc::channel();
        let last = Arc::new(Mutex::new(None));
        let dest = last.clone();
        thread::Builder::new()
            .name("oled-meters".into())
            .spawn(move || {
                let mut meter = Monitor::new(&layout);
                let mut delay = Duration::from_millis(300);
                while matches!(
                    stop.recv_timeout(delay),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    let when = Instant::now();
                    let values = meter.read();
                    let Ok(mut slot) = dest.lock() else { break };
                    *slot = Some((Instant::now(), values));
                    delay = Duration::from_secs(1)
                        .saturating_sub(when.elapsed())
                        .max(Duration::from_millis(180));
                }
            })?;
        Ok(Self {
            _stop,
            last,
            layout,
        })
    }
    pub fn read(&self) -> Result<Values> {
        let (when, data) = self
            .last
            .lock()
            .ok()
            .and_then(|s| *s)
            .context("Reading local sensors…")?;
        ensure!(
            when.elapsed() < Duration::from_secs(5),
            "The local sensor readings have expired."
        );
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn meter_is_a_delta_and_rejects_invalid_ticks() {
        let a = Ticks { all: 40, idle: 10 };
        let b = Ticks { all: 80, idle: 40 };
        assert_eq!(b.since(a), Some(25));
        assert_eq!(a.since(b), None);
        assert_eq!(b.since(b), None);
        assert_eq!(load(10, 9), None);
        assert_eq!(load(u64::MAX, u64::MAX), Some(100));
    }
}
