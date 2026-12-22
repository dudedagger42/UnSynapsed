//! Client for the optional UnSynapsed per-collection Windows driver.
//! Check every channel before starting any, and validate a whole poll
//! before releasing a single transition to the local playback engine.
use super::protocol::*;
use super::{Plan, keypad};
use anyhow::{Result, ensure};

pub(super) fn wheel_selection(plan: Plan) -> u32 {
    if plan.media {
        // The temporary firmware mode turns both directions into scrolling.
        ROTATION
    } else {
        (u32::from(plan.takes(1)) << UP) | (u32::from(plan.takes(-1)) << DOWN)
    }
}

pub(super) fn keypad_selection(plan: keypad::Plan) -> u32 {
    plan.buttons | if plan.stick.is_some() { STICK } else { 0 }
}

pub(super) trait Transport {
    fn exchange(&mut self, request: &Request, reply: &mut Reply) -> Result<()>;
}

struct Channel<T> {
    port: T,
    source: Source,
    selected: u32,
    sequence: u32,
    last: u64,
    down: u32,
}

impl<T: Transport> Channel<T> {
    fn request(&mut self, action: u32, reply: &mut Reply) -> Result<()> {
        let request = Request {
            version: VERSION,
            source: self.source,
            action,
            mask: if action == PROBE { 0 } else { self.selected },
            sequence: self.sequence,
        };
        self.port.exchange(&request, reply)?;
        let active = matches!(action, BEGIN | POLL);
        let next = if active {
            self.sequence.wrapping_add(1)
        } else {
            0
        };
        ensure!(
            reply.version == VERSION
                && reply.source == self.source
                && reply.sequence == next
                && reply.mask == if active { self.selected } else { 0 }
                && reply.reserved == 0
                && reply.count as usize <= CAPACITY
                && (action == POLL || reply.count == 0),
            "Unexpected response from UnSynapsed Controls. Playback stopped."
        );
        self.sequence = next;
        Ok(())
    }

    fn validate(&mut self, event: Event) -> Result<()> {
        ensure!(
            event.position < 32
                && (1 << event.position) & self.selected != 0
                && event.tick >= self.last
                && match event.position {
                    UP | DOWN => (1..=MAX_STEPS as u32).contains(&event.value),
                    _ => event.value <= 1,
                },
            "Unexpected accessory input. Playback stopped."
        );
        self.last = event.tick;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum Input {
    Rotation(i8),
    Button(u8, bool),
    Directions(u8),
}

pub(super) struct Session<T> {
    channels: Vec<Channel<T>>,
    queue: Vec<(usize, Event)>,
}

impl<T: Transport> Session<T> {
    pub(super) fn start(pid: u16, mask: u32, ports: Vec<(Source, T)>) -> Result<Self> {
        let mut channels = Vec::new();
        let mut seen = 0u32;
        let mut primary = 0;
        for (source, port) in ports {
            let selected = mask & source.allowed();
            ensure!(
                source.pid() == pid && source.accepts(selected) && seen & (1 << source.port()) == 0,
                "The input interfaces do not match this device"
            );
            seen |= 1 << source.port();
            if source.port() != 1 {
                primary |= selected;
            }
            channels.push(Channel {
                port,
                source,
                selected,
                sequence: 0,
                last: 0,
                down: 0,
            });
        }
        ensure!(
            mask != 0 && primary == mask,
            "Missing the primary input interface"
        );
        let mut reply = Reply::EMPTY;
        for channel in &mut channels {
            channel.request(PROBE, &mut reply)?;
        }
        for i in 0..channels.len() {
            if let Err(e) = channels[i].request(BEGIN, &mut reply) {
                for old in &mut channels[..i] {
                    let _ = old.request(END, &mut reply);
                }
                // Closing the file also disarms a BEGIN whose reply was lost.
                return Err(e.context("Release the controls and retry the replacement test"));
            }
        }
        Ok(Self {
            channels,
            queue: Vec::new(),
        })
    }

    pub(super) fn finish(mut self) -> Result<()> {
        let mut reply = Reply::EMPTY;
        let mut status = Ok(());
        for channel in &mut self.channels {
            status = status.and(channel.request(END, &mut reply));
        }
        status
    }

    pub(super) fn drain(&mut self, mut send: impl FnMut(Input) -> Result<()>) -> Result<()> {
        let mut reply = Reply::EMPTY;
        self.queue.clear();
        for (i, channel) in self.channels.iter_mut().enumerate() {
            channel.request(POLL, &mut reply)?;
            for &event in &reply.events[..reply.count as usize] {
                channel.validate(event)?;
                self.queue.push((i, event));
            }
        }
        self.queue.sort_by_key(|(_, e)| e.tick);
        for &(index, e) in &self.queue {
            if matches!(e.position, UP | DOWN) {
                for _ in 0..e.value {
                    send(Input::Rotation(if e.position == UP { 1 } else { -1 }))?;
                }
                continue;
            }
            // A control may appear in both boot and extended reports.
            // Emit one press, then release only once both sources let go.
            let combined = |sources: &[Channel<T>]| sources.iter().fold(0, |mask, v| mask | v.down);
            let previous = combined(&self.channels);
            let bit = 1 << e.position;
            if e.value == 1 {
                self.channels[index].down |= bit;
            } else {
                self.channels[index].down &= !bit;
            }
            let held = combined(&self.channels);
            if previous == held {
                continue;
            }
            if e.position >= DIRECTIONS {
                send(Input::Directions(((held & STICK) >> DIRECTIONS) as u8))?;
            } else {
                send(Input::Button(e.position as u8, held & bit != 0))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
