//! Run the already-reviewed programs outside the native input callback.
//! The channel carries a program index and a press/release bit only.
use super::*;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Actions(Vec<Program>);
impl Actions {
    pub fn insert(&mut self, a: &Assignment, library: &[Sequence]) -> Result<usize> {
        let index = self.0.len();
        self.0.push(Program::compile(a, library)?);
        Ok(index)
    }
    pub fn append(&mut self, mut other: Self) -> usize {
        let index = self.0.len();
        self.0.append(&mut other.0);
        index
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
pub struct OutputBank {
    worker: Option<JoinHandle<Result<()>>>,
    done: Arc<AtomicBool>,
    channel: mpsc::SyncSender<(usize, bool)>,
    stalled: bool,
}
impl OutputBank {
    pub fn start(table: Actions, target: foreground::Target, muted: Vec<u8>) -> Result<Self> {
        let (channel, input) = mpsc::sync_channel(128);
        let done = Arc::new(AtomicBool::new(false));
        let stop = done.clone();
        let (ready, opened) = mpsc::sync_channel(1);
        let worker = thread::Builder::new().name("assigned-keys".into()).spawn(
            crate::catalog::units::scoped(move || {
                let first = table.0.first().context("Choose an assignment")?;
                let _ = &muted;
                let output = desktop_output(first)?;
                #[cfg(target_os = "linux")]
                let output = output.game(target.window, &muted)?;
                let mut player = Player::new(output, table.0.len());
                if ready.send(()).is_err() {
                    return Ok(());
                }
                loop {
                    let delay =
                        if !player.queue.is_empty() || player.voices.iter().any(|v| v.running) {
                            1
                        } else {
                            20
                        };
                    let recv = input.recv_timeout(Duration::from_millis(delay));
                    if stop.load(Ordering::Acquire) || !target.focused() {
                        return Ok(());
                    }
                    match recv {
                        Ok((i, down)) => {
                            let program = table.0.get(i).context("Unknown assignment")?;
                            player.event(i, program, down)?;
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => (),
                        Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                    }
                    let now = Instant::now();
                    for (i, program) in table.0.iter().enumerate() {
                        if player.voices[i].running || player.queue.front() == Some(&i) {
                            if stop.load(Ordering::Acquire) || !target.focused() {
                                return Ok(());
                            }
                            player.tick(i, program, now)?;
                        }
                    }
                }
            }),
        )?;
        if opened.recv().is_err() {
            worker
                .join()
                .map_err(|_| anyhow::anyhow!("Playback thread stopped"))??;
            bail!("Could not open key playback")
        }
        Ok(Self {
            worker: Some(worker),
            done,
            channel,
            stalled: false,
        })
    }
    pub fn send(&mut self, index: usize, down: bool) -> bool {
        if self.stalled || self.channel.try_send((index, down)).is_err() {
            self.stalled = true;
            self.done.store(true, Ordering::Release);
            return false;
        }
        true
    }
    pub fn healthy(&self) -> bool {
        !self.stalled && self.worker.as_ref().is_some_and(|w| !w.is_finished())
    }
    pub fn finish(&mut self) -> Result<()> {
        self.done.store(true, Ordering::Release);
        if let Some(t) = self.worker.take() {
            t.join()
                .map_err(|_| anyhow::anyhow!("Assignment playback stopped"))??;
        }
        ensure!(!self.stalled, "Key output fell behind. Playback stopped.");
        Ok(())
    }
}
impl Drop for OutputBank {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}
