//! Only start a temperature reader on an explicit request for a fan curve.
//! Keep OS calls off the HID worker and expire the sample on an unresponsive provider.
use super::profile::{Sensor, Temperatures};
use anyhow::{Context, Result, ensure};
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

pub(in crate::catalog) struct Reader {
    tx: mpsc::SyncSender<mpsc::Sender<Temperatures>>,
    last: Option<(Temperatures, Instant)>,
}
impl Reader {
    pub fn new(sensor: Sensor) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<mpsc::Sender<Temperatures>>(1);
        thread::Builder::new()
            .name("fan-sensors".into())
            .spawn(move || {
                while let Ok(send) = rx.recv() {
                    if send.send(observe(sensor)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { tx, last: None })
    }
    pub fn read(&mut self) -> Result<Temperatures> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .try_send(tx)
            .map_err(|_| anyhow::anyhow!("Temperature reader unavailable"))?;
        let v = rx
            .recv_timeout(Duration::from_millis(1200))
            .context("Temperature request timed out")?;
        // An external monitor can freeze on the last number without
        // disconnecting. A stationary reading eventually yields to Auto.
        if let Some((last, when)) = self.last
            && last == v
        {
            ensure!(
                when.elapsed() < Duration::from_secs(90),
                "Temperature readings stopped changing"
            );
        } else {
            self.last = Some((v, Instant::now()));
        }
        Ok(v)
    }
}
fn observe(sensor: Sensor) -> Temperatures {
    #[cfg(windows)]
    return windows::sample(sensor);
    #[cfg(target_os = "linux")]
    return linux::sample(sensor, std::path::Path::new("/sys/class/hwmon"));
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = sensor;
        Temperatures::default()
    }
}
#[cfg(any(windows, target_os = "linux"))]
fn deci(n: f64) -> Option<u16> {
    ((1.0..=125.).contains(&n)).then(|| (n * 10.).round() as u16)
}
