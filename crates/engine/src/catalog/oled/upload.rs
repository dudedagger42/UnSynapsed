//! Display-only storage protocol. The only permitted block write is one
//! of the model's embedded menu bitmap sheets. Never relay imported bytes
//! as commands, memory addresses, file headers or length fields.
use super::{Kind, Picture, RECEIVER, Slot, supported};
use anyhow::{Context, Result, ensure};
use flate2::read::ZlibDecoder;
use std::io::Read;

pub const LANGUAGES: [&str; 2] = ["English", "Simplified Chinese"];

fn menu(pid: u16, lang: u8) -> Result<Vec<u8>> {
    let (pages, data): (usize, &[u8]) = match (pid, lang) {
        (0x2b3 | 0x2b4, 0) => (
            155,
            include_bytes!("../../../../../assets/devices/oled/691-en.art"),
        ),
        (0x2b3 | 0x2b4, 1) => (
            155,
            include_bytes!("../../../../../assets/devices/oled/691-zh.art"),
        ),
        (RECEIVER, 0) => (
            212,
            include_bytes!("../../../../../assets/devices/oled/1383-en.art"),
        ),
        (RECEIVER, 1) => (
            212,
            include_bytes!("../../../../../assets/devices/oled/1383-zh.art"),
        ),
        _ => anyhow::bail!("No OLED menu for this device and language"),
    };
    let count = pages * 256 * 64 / 2;
    let mut pixels = Vec::with_capacity(count);
    ZlibDecoder::new(data)
        .take(count as u64 + 1)
        .read_to_end(&mut pixels)?;
    ensure!(pixels.len() == count, "Incomplete OLED language graphics");
    Ok(pixels)
}

pub(super) struct Upload {
    header: [u8; 64],
    data: Vec<u8>,
    pid: u16,
}

impl Upload {
    pub(super) fn language(pid: u16, lang: u8) -> Result<Self> {
        let data = menu(pid, lang)?;
        let mut header = [0u8; 64];
        header[0] = 2;
        header[2] = 1; // Menu graphics only.
        header[5..9].copy_from_slice(&u32::try_from(data.len())?.to_be_bytes());
        let mut upload = Self { header, data, pid };
        upload.header[3..5].copy_from_slice(&upload_count(pid, upload.data.len())?.to_be_bytes());
        Ok(upload)
    }
    pub(super) fn title(pid: u16, height: usize, art: &Picture) -> Result<Self> {
        // A track title uses a 20-pixel strip when sharing the screen
        // with the visualizer, or the full screen otherwise.
        art.check_title(pid, height)?;
        Ok(Self::still(pid, 14, 0, art))
    }
    fn still(pid: u16, cmd: u8, index: u8, art: &Picture) -> Self {
        let mut header = [0u8; 64];
        header[0] = cmd;
        header[2] = index;
        header[4..6].copy_from_slice(&(art.width as u16).to_be_bytes());
        header[6..8].copy_from_slice(&(art.height as u16).to_be_bytes());
        let mut data = vec![0u8; 64];
        data[0..4].copy_from_slice(&header[4..8]);
        data[4..24].copy_from_slice(&art.identifier());
        data[60..64].copy_from_slice(&art.sum());
        data.extend_from_slice(&art.pixels);
        Self { header, data, pid }
    }
    pub(super) fn slide(pid: u16, index: u8, art: &Picture) -> Result<Self> {
        ensure!(index < 3, "Unknown slide");
        let mut upload = Self::picture(
            pid,
            Slot {
                kind: Kind::Image,
                index,
            },
            art,
        )?;
        upload.header[0] = 16;
        Ok(upload)
    }
    pub(super) fn picture(pid: u16, slot: Slot, art: &Picture) -> Result<Self> {
        slot.check()?;
        art.check(pid, slot.kind)?;
        if !slot.kind.animated() {
            let cmd = if slot.kind == Kind::Banner { 12 } else { 18 };
            return Ok(Self::still(pid, cmd, slot.index, art));
        }
        let mut header = [0u8; 64];
        let mut data = vec![0u8; 512];
        data[4..24].copy_from_slice(&art.identifier());
        let sum_at = if pid == RECEIVER { 508 } else { 24 };
        data[sum_at..sum_at + 4].copy_from_slice(&art.sum());
        let frames = art.frames() as u8;
        header[0] = 4;
        header[2] = if slot.kind == Kind::Emote {
            1
        } else {
            slot.index + 2
        };
        header[3] = frames;
        header[4..6]
            .copy_from_slice(&upload_count(pid, data.len() + art.pixels.len())?.to_be_bytes());
        data[0] = frames;
        data[2..4].copy_from_slice(&art.interval.to_be_bytes());
        data.extend_from_slice(&art.pixels);
        Ok(Self { header, data, pid })
    }
    pub(super) fn send(
        &self,
        mut transmit: impl FnMut(&[u8; 64]) -> Result<()>,
        mut progress: impl FnMut(u16),
    ) -> Result<()> {
        let count = upload_count(self.pid, self.data.len())?;
        transmit(&self.header).context("The display did not confirm the upload header")?;
        for (index, chunk) in self.data.chunks(capacity(self.pid)).enumerate() {
            let mut frame = [0u8; 64];
            frame[0] = self.header[0] + 1;
            frame[1] = chunk.len() as u8;
            frame[2..4].copy_from_slice(&(index as u16).to_be_bytes());
            frame[4..4 + chunk.len()].copy_from_slice(chunk);
            transmit(&frame).with_context(||format!("OLED transfer interrupted at {}/{count}. Keep the display connected and retry this item.",index+1))?;
            progress(((index + 1) * 1000 / usize::from(count)) as u16);
        }
        Ok(())
    }
}
fn upload_count(pid: u16, len: usize) -> Result<u16> {
    ensure!(supported(pid) && len > 0, "Invalid OLED payload");
    Ok(u16::try_from(len.div_ceil(capacity(pid)))?)
}
fn capacity(pid: u16) -> usize {
    if pid == RECEIVER { 59 } else { 60 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::oled::{HEIGHT, WIDTH};
    #[test]
    fn menu_stream_is_bounded_to_the_embedded_graphics() -> Result<()> {
        assert!(Upload::language(0x567, 0).is_err());
        assert!(Upload::language(RECEIVER, 2).is_err());
        for pid in [0x2b3, 0x2b4, RECEIVER] {
            for lang in [0, 1] {
                let upload = Upload::language(pid, lang)?;
                let mut bytes = 0;
                let mut next = None;
                let mut fraction = 0;
                upload.send(
                    |p| {
                        if let Some(n) = next {
                            assert_eq!(p[0], 3);
                            assert_eq!(n, u16::from_be_bytes([p[2], p[3]]));
                            bytes += usize::from(p[1]);
                            next = Some(n + 1);
                        } else {
                            assert_eq!(p[..3], [2, 0, 1]);
                            next = Some(0);
                        }
                        if pid == RECEIVER {
                            assert_eq!(p[63], 0);
                        }
                        Ok(())
                    },
                    |done| fraction = done,
                )?;
                assert_eq!(bytes, if pid == RECEIVER { 212 } else { 155 } * 8192);
                assert_eq!(
                    next.unwrap(),
                    u16::from_be_bytes(upload.header[3..5].try_into()?)
                );
                assert_eq!(fraction, 1000);
            }
        }
        Ok(())
    }
    #[test]
    fn content_addresses_and_packet_parts_are_per_device() -> Result<()> {
        let pixels = vec![255; WIDTH * HEIGHT];
        for pid in [0x2b3, RECEIVER] {
            let frame = Picture::banner(pid, WIDTH, &pixels)?;
            for (kind, slot, command, index) in [
                (Kind::Image, 9, 18, 9),
                (Kind::Animation, 5, 4, 7),
                (Kind::Emote, 0, 4, 1),
                (Kind::Banner, 0, 12, 0),
            ] {
                let upload = Upload::picture(pid, Slot { kind, index: slot }, &frame)?;
                assert_eq!(upload.header[..3], [command, 0, index]);
                assert!(
                    Upload::picture(
                        pid,
                        Slot {
                            kind,
                            index: slot + 1
                        },
                        &frame
                    )
                    .is_err()
                );
                let sum_at = if command != 4 {
                    60
                } else if pid == RECEIVER {
                    508
                } else {
                    24
                };
                assert_eq!(
                    upload.data[sum_at..sum_at + 4],
                    (7424u32 * 255).to_be_bytes()
                );
                assert_eq!(upload.data[4..24], frame.identifier());
                let mut packets = vec![];
                upload.send(
                    |p| {
                        packets.push(*p);
                        Ok(())
                    },
                    |_| {},
                )?;
                let data = packets[1..]
                    .iter()
                    .flat_map(|p| {
                        assert_eq!(p[0], command + 1);
                        &p[4..4 + usize::from(p[1])]
                    })
                    .copied()
                    .collect::<Vec<_>>();
                assert_eq!(data, upload.data);
            }
        }
        Ok(())
    }
}
