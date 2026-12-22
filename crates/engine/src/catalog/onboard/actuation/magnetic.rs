//! Physical Hall-effect switch calibration. The older boards test one
//! switch at a time. Reclusa stages a group in firmware until Stop or Abort.
//! The only accepted event stream is the switch calibration notification.
use super::super::local::MagneticInput;
use super::{Input, Link, PRODUCTS, Product, Snapshot, buttons, tx};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};
mod records;
#[cfg(test)]
mod tests;
use records::Records;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Single,
    Group,
}
pub fn kind(pid: u16) -> Option<Kind> {
    match pid {
        740 | 746 => Some(Kind::Single),
        756 | 757 => Some(Kind::Group),
        _ => None,
    }
}
pub fn address(p: &Product, b: &Input) -> Option<u8> {
    if kind(p.pid).is_none() || !b.input.starts_with("KEY_") {
        return None;
    }
    // These two switches are sensor inputs despite being locked for
    // reassignment. Fn has a dedicated ID in the calibration protocol.
    if b.input == "KEY_FN" {
        return Some(59);
    }
    buttons::keyboard_switch(p.model, &b.input).filter(|n| (1..=254).contains(n))
}
fn key_ids(p: &Product) -> Result<BTreeSet<u8>> {
    let mut ids = BTreeSet::new();
    for b in &p.layout().buttons {
        if let Some(id) = address(p, b) {
            ensure!(ids.insert(id), "Ambiguous switch ID");
        }
    }
    ensure!(!ids.is_empty(), "Missing switch table");
    Ok(ids)
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Switch {
    #[default]
    Razer,
    Generic(u8),
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Table {
    unit: [u8; 22],
    pub types: BTreeMap<u8, Switch>,
    pub calibrated: BTreeSet<u8>,
}
impl Table {
    pub fn fingerprint(&self) -> String {
        let id = ring::digest::digest(&ring::digest::SHA256, &self.unit);
        id.as_ref()[..12]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

pub struct Request {
    pub pid: u16,
    operation: Operation,
}
enum Operation {
    Inspect,
    Reset(Table),
    Switches(Table, BTreeSet<u8>, Switch),
    Session(Table, BTreeSet<u8>, Option<Switch>, Channel),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Update {
    Bottom,
    Top,
    Ready,
    Key(u8, Mark),
    Time(u8),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Down,
    Good,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Next,
    Save,
    Cancel,
    Alive,
}
pub struct Guide {
    canceled: Arc<AtomicBool>,
    to_worker: Sender<Step>,
    status: Receiver<Update>,
}
impl Guide {
    pub fn send(&self, s: Step) {
        if s == Step::Cancel {
            self.canceled.store(true, Ordering::Release);
        }
        let _ = self.to_worker.send(s);
    }
    pub fn drain(&self) -> impl Iterator<Item = Update> + '_ {
        self.status.try_iter()
    }
}
impl Drop for Guide {
    fn drop(&mut self) {
        self.send(Step::Cancel)
    }
}
struct Channel {
    canceled: Arc<AtomicBool>,
    steps: Receiver<Step>,
    notify: Sender<Update>,
}
impl Channel {
    fn canceled(&self) -> bool {
        self.canceled.load(Ordering::Acquire)
    }
    fn show(&self, u: Update) -> Result<()> {
        self.notify
            .send(u)
            .map_err(|_| anyhow::anyhow!("Calibration closed"))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Read,
    Reset,
    Changed,
    Stopped,
    TimedOut,
    Saved,
}
pub struct Reply {
    pub table: Table,
    pub outcome: Outcome,
}
impl Request {
    pub fn inspect(pid: u16) -> Self {
        Self {
            pid,
            operation: Operation::Inspect,
        }
    }
    pub fn reset(pid: u16, t: Table) -> Self {
        Self {
            pid,
            operation: Operation::Reset(t),
        }
    }
    pub fn switches(pid: u16, t: Table, ids: BTreeSet<u8>, switch: Switch) -> Self {
        Self {
            pid,
            operation: Operation::Switches(t, ids, switch),
        }
    }
    pub fn start(pid: u16, t: Table, ids: BTreeSet<u8>, switch: Option<Switch>) -> (Self, Guide) {
        let (to_worker, steps) = mpsc::channel();
        let (notify, status) = mpsc::channel();
        let canceled = Arc::new(AtomicBool::new(false));
        (
            Self {
                pid,
                operation: Operation::Session(
                    t,
                    ids,
                    switch,
                    Channel {
                        canceled: canceled.clone(),
                        steps,
                        notify,
                    },
                ),
            },
            Guide {
                canceled,
                to_worker,
                status,
            },
        )
    }
    pub fn reads_only(&self) -> bool {
        matches!(self.operation, Operation::Inspect)
    }
    pub fn run(self, session: &mut crate::catalog::Session) -> Result<Reply> {
        let (link, _) = session
            .0
            .as_mut()
            .filter(|(l, _)| l.pid == self.pid)
            .context("Read this keyboard again")?;
        let p = PRODUCTS.get(&self.pid).context("Unknown keyboard")?;
        let kind = kind(self.pid).context("No switch calibration for this connection")?;
        let mut board = Records::new(link, kind, key_ids(p)?)?;
        match self.operation {
            Operation::Inspect => Ok(Reply {
                table: board.snapshot()?,
                outcome: Outcome::Read,
            }),
            Operation::Reset(table) => board.reset(&table),
            Operation::Switches(table, ids, types) => board.switch_types(&table, &ids, types),
            Operation::Session(table, ids, types, ch) => {
                board.check(&table, &ids)?;
                match kind {
                    Kind::Single => {
                        ensure!(ids.len() == 1 && types.is_none(), "Choose one key");
                        let id = ids.first().copied().unwrap();
                        let outcome = board.single(id, &ch)?;
                        let mut table = board.snapshot()?;
                        ensure!(
                            table.unit == board.unit,
                            "Keyboard changed during calibration"
                        );
                        if outcome == Outcome::Saved {
                            table.calibrated.insert(id);
                        }
                        Ok(Reply { table, outcome })
                    }
                    Kind::Group => {
                        let input = MagneticInput::open(self.pid)?;
                        board.group(&table, &ids, types, &ch, || input.read())
                    }
                }
            }
        }
    }
}

struct Clock {
    limit: Duration,
    last: Instant,
    heartbeat: Instant,
    shown: Option<u8>,
}
impl Clock {
    fn new(seconds: u64) -> Self {
        let now = Instant::now();
        Self {
            limit: Duration::from_secs(seconds),
            last: now,
            heartbeat: now,
            shown: None,
        }
    }
    fn tick(&mut self, ch: &Channel) -> Result<Option<Step>> {
        if ch.canceled() {
            return Ok(Some(Step::Cancel));
        }
        let left = self
            .limit
            .saturating_sub(self.last.elapsed())
            .as_secs_f32()
            .ceil() as u8;
        if left == 0 || self.heartbeat.elapsed() > Duration::from_secs(2) {
            return Ok(None);
        }
        if self.shown != Some(left) {
            ch.show(Update::Time(left))?;
            self.shown = Some(left);
        }
        match ch.steps.recv_timeout(Duration::from_millis(10)) {
            Ok(step) => {
                self.heartbeat = Instant::now();
                Ok(Some(step))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(Some(Step::Cancel)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(Some(Step::Alive)),
        }
    }
}
impl Records<'_> {
    fn single(&mut self, id: u8, ch: &Channel) -> Result<Outcome> {
        let mode = self.normal()?;
        if ch.canceled() {
            return Ok(Outcome::Stopped);
        }
        let result = (|| {
            self.request(0, 4, 2, &[2, 0])?;
            self.require_mode(2)?;
            self.request(254, 46, 1, &[id])?;
            ch.show(Update::Bottom)?;
            let mut first = true;
            let mut clock = Clock::new(15);
            loop {
                match clock.tick(ch)? {
                    None => return Ok(Outcome::TimedOut),
                    Some(Step::Cancel) => return Ok(Outcome::Stopped),
                    Some(Step::Alive) => continue,
                    Some(Step::Next) if first => {
                        self.verify(id, 0xae)
                            .context("Hold the key fully down until prompted")?;
                        first = false;
                        ch.show(Update::Top)?;
                        clock.last = Instant::now();
                    }
                    Some(Step::Save) if !first => {
                        self.require_mode(2)?;
                        if ch.canceled() {
                            return Ok(Outcome::Stopped);
                        }
                        self.request(254, 45, 1, &[id])?;
                        self.verify(id, 0xad)
                            .context("Release the key fully before continuing")?;
                        return Ok(Outcome::Saved);
                    }
                    _ => bail!("Calibration step changed"),
                }
            }
        })();
        self.restore_mode(mode).context(
            "Could not confirm normal keyboard operation. Reconnect the keyboard before using it.",
        )?;
        result
    }
    fn verify(&mut self, id: u8, op: u8) -> Result<()> {
        for _ in 0..15 {
            let r = self.request(254, op, 2, &[id])?;
            match r[..] {
                [switch, 0] if switch == id => return Ok(()),
                [switch, 2] if switch == id => std::thread::sleep(Duration::from_millis(50)),
                _ => bail!("Switch measurement failed"),
            }
        }
        bail!("The switch did not finish measuring")
    }

    fn group(
        &mut self,
        old: &Table,
        ids: &BTreeSet<u8>,
        switch: Option<Switch>,
        ch: &Channel,
        mut events: impl FnMut() -> Result<Option<(u8, Mark)>>,
    ) -> Result<Reply> {
        self.normal()?;
        if ch.canceled() {
            return Ok(Reply {
                table: old.clone(),
                outcome: Outcome::Stopped,
            });
        }
        let staged = if let Some(switch) = switch {
            self.switch_types(old, ids, switch)?.table
        } else {
            old.clone()
        };
        let mut good = BTreeSet::new();
        let mut down = BTreeSet::new();
        let mut commit_sent = false;
        if ch.canceled() {
            if switch.is_some() {
                self.restore_switches(old, &staged, ids)?;
            }
            return Ok(Reply {
                table: old.clone(),
                outcome: Outcome::Stopped,
            });
        }
        let result = (|| {
            self.request(2, 0x40, 1, &[1])?;
            ch.show(Update::Ready)?;
            let mut clock = Clock::new(60);
            loop {
                let step = clock.tick(ch)?;
                if step.is_none() {
                    return Ok(Outcome::TimedOut);
                }
                if step == Some(Step::Cancel) {
                    return Ok(Outcome::Stopped);
                }
                let mut drained = false;
                for _ in 0..128 {
                    let Some((id, mark)) = events()? else {
                        drained = true;
                        break;
                    };
                    ensure!(
                        ids.contains(&id),
                        "An unselected switch was pressed. Calibration canceled."
                    );
                    match mark {
                        Mark::Good => {
                            down.remove(&id);
                            good.insert(id);
                        }
                        Mark::Down => {
                            down.insert(id);
                        }
                        Mark::Failed => {
                            down.remove(&id);
                            good.remove(&id);
                        }
                    }
                    clock.last = Instant::now();
                    ch.show(Update::Key(id, mark))?;
                }
                if step == Some(Step::Save) {
                    ensure!(
                        drained && down.is_empty() && !good.is_empty(),
                        "Complete at least one reading and release all keys first"
                    );
                    ensure!(
                        switch.is_none() || good == *ids,
                        "Calibrate all changed switches before saving"
                    );
                    self.verify_identity()?;
                    // A timeout after Exit can mean the keyboard has already
                    // committed. Do not undo switch types after that point.
                    if ch.canceled() {
                        return Ok(Outcome::Stopped);
                    }
                    commit_sent = true;
                    self.request(2, 0x40, 1, &[0]).context(
                        "Could not confirm Stop. Reconnect and read calibration status.",
                    )?;
                    return Ok(Outcome::Saved);
                }
            }
        })();
        // If Stop was lost, Discard exits a session still in progress. Never
        // retry Stop or revert switch types after an ambiguous commit.
        if !matches!(result, Ok(Outcome::Saved)) {
            self.request(2, 0x40, 1, &[2])
                .context("Could not confirm cancellation. Reconnect and check the keyboard.")?;
            if !commit_sent && switch.is_some() {
                self.restore_switches(old, &staged, ids)?;
            }
        }
        let outcome = result?;
        let table = self.snapshot()?;
        if outcome == Outcome::Saved {
            ensure!(
                good.is_subset(&table.calibrated) && table.types == staged.types,
                "The keyboard did not confirm each calibrated switch. Read status again."
            );
        } else {
            ensure!(
                table == *old,
                "The keyboard changed during cancellation. Read status again."
            );
        }
        Ok(Reply { table, outcome })
    }
}
