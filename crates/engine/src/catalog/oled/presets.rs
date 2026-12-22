//! Built-in choices. Keep the two animation rates distinct and share
//! identical artwork. The archive contains pictures only.
use super::{Kind, Picture, RECEIVER, supported};
use anyhow::{Result, ensure};
use std::sync::LazyLock;

#[derive(Clone, Copy)]
pub struct Preset {
    pub name: &'static str,
    family: u8,
    kind: u8,
    bytes: &'static [u8],
}
fn catalog(mut bytes: &'static [u8]) -> Option<Vec<Preset>> {
    bytes = bytes.strip_prefix(b"OLED1")?;
    let mut choices = Vec::new();
    while !bytes.is_empty() {
        let (head, more) = bytes.split_at_checked(7)?;
        let len = u32::from_le_bytes(head[3..].try_into().ok()?) as usize;
        let (name, more) = more.split_at_checked(usize::from(head[2]))?;
        let (data, next) = more.split_at_checked(len)?;
        choices.push(Preset {
            name: std::str::from_utf8(name).ok()?,
            family: head[0],
            kind: head[1],
            bytes: data,
        });
        bytes = next;
    }
    Some(choices)
}
const ART: &[u8] = include_bytes!("../../../../../assets/devices/oled/presets.art");
static CHOICES: LazyLock<Vec<Preset>> = LazyLock::new(|| catalog(ART).unwrap_or_default());

impl Preset {
    fn matches(self, pid: u16, kind: Kind) -> bool {
        let family = if pid == RECEIVER { 2 } else { 1 };
        supported(pid) && (self.family == 0 || self.family == family) && self.kind == kind.active()
    }
    pub fn list(pid: u16, kind: Kind) -> impl Iterator<Item = Self> {
        CHOICES
            .iter()
            .copied()
            .filter(move |e| e.matches(pid, kind))
    }
    pub fn cover(self) -> Result<image::RgbaImage> {
        Ok(image::load_from_memory(self.bytes)?.into_rgba8())
    }
    pub fn load(self, pid: u16, kind: Kind) -> Result<Picture> {
        ensure!(self.matches(pid, kind), "Choose a preset for this display.");
        Picture::decode(pid, kind, self.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_artwork_is_complete_and_playable() -> Result<()> {
        for pid in [691, RECEIVER] {
            for (kind, count) in [(Kind::Image, 10), (Kind::Animation, 6), (Kind::Emote, 104)] {
                let list = Preset::list(pid, kind).collect::<Vec<_>>();
                assert_eq!(list.len(), count);
                let mut names = std::collections::HashSet::new();
                for item in list {
                    assert!(names.insert(item.name));
                    assert_eq!(item.cover()?.dimensions(), (232, 64));
                    let picture = item.load(pid, kind)?;
                    if kind == Kind::Animation {
                        assert!(picture.frames() > 1);
                    }
                    assert!(!picture.pixels.is_empty());
                }
            }
        }
        let a = Preset::list(692, Kind::Animation).next().unwrap();
        assert!(a.load(RECEIVER, Kind::Animation).is_err());
        assert!(a.load(691, Kind::Image).is_err());
        assert_eq!(Preset::list(1383, Kind::Animation).count(), 0);
        assert!(catalog(&ART[..23]).is_none());
        Ok(())
    }
}
