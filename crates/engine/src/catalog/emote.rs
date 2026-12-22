//! Local frames for the microphone display. The effect is volatile, has
//! no read-back and must never be treated as a saved onboard profile.
mod files;
use crate::link::{Link, open_interface};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

pub const PID: u16 = 0xf1b;
pub const KEY: &str = "Lighting\u{1f}Emote\u{1f}Frames";
pub const MAX: usize = 96;
pub type Color = [u8; 3];
pub type Picture = [[Color; 8]; 8];

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub struct Frame {
    pub pixels: Picture,
    pub ms: u16,
}
impl Default for Frame {
    fn default() -> Self {
        Self {
            pixels: [[[0; 3]; 8]; 8],
            ms: 200,
        }
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub struct Animation {
    pub frames: Vec<Frame>,
    pub brightness: u8,
}
impl Default for Animation {
    fn default() -> Self {
        Self {
            frames: vec![Frame::default()],
            brightness: 100,
        }
    }
}
impl Animation {
    pub fn validate(&self, model: u16) -> Result<()> {
        ensure!(
            model == PID
                && (1..=MAX).contains(&self.frames.len())
                && self.brightness <= 100
                && self.frames.iter().all(|f| (50..=10000).contains(&f.ms)),
            "Invalid microphone display animation"
        );
        Ok(())
    }
    pub fn still(&self, i: usize) -> Self {
        Self {
            frames: vec![self.frames[i].clone()],
            brightness: self.brightness,
        }
    }
    fn show(&self, i: usize, link: &mut Link) -> Result<()> {
        let pixels = self.frames[i].pixels.map(|r| {
            r.map(|c| c.map(|v| ((u16::from(v) * u16::from(self.brightness) + 50) / 100) as u8))
        });
        link.emote_pixels(&pixels)
    }
}
struct Playback {
    link: Link,
    clip: Animation,
    index: usize,
    due: Instant,
}
#[derive(Default)]
pub struct Display(Option<Playback>);
impl Display {
    pub fn deadline(&self) -> Option<Instant> {
        self.0.as_ref().map(|s| s.due)
    }
    /// A new push always replaces playback. Avoid opening the same device a
    /// second time. A failed frame stops the session, even on a reconnect.
    pub fn set(&mut self, clip: Option<Animation>) -> Result<bool> {
        let prior = self.0.take();
        let Some(clip) = clip else { return Ok(false) };
        clip.validate(PID)?;
        let link = match prior {
            Some(s) => s.link,
            None => Link {
                pid: PID,
                io: open_interface(PID, 5, Some((12, 1)))?,
            },
        };
        self.start(clip, link)
    }
    fn start(&mut self, clip: Animation, mut link: Link) -> Result<bool> {
        let due = Instant::now() + Duration::from_millis(clip.frames[0].ms.into());
        clip.show(0, &mut link)?;
        if clip.frames.len() > 1 {
            self.0 = Some(Playback {
                link,
                clip,
                index: 0,
                due: due.max(Instant::now() + Duration::from_millis(5)),
            });
        }
        Ok(self.0.is_some())
    }
    pub fn tick(&mut self, now: Instant) -> Result<()> {
        if self.deadline().is_some_and(|due| now >= due)
            && let Some(mut s) = self.0.take()
        {
            s.index = (s.index + 1) % s.clip.frames.len();
            s.clip.show(s.index, &mut s.link)?;
            s.due = (now + Duration::from_millis(s.clip.frames[s.index].ms.into()))
                .max(Instant::now() + Duration::from_millis(5));
            self.0 = Some(s);
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests;
