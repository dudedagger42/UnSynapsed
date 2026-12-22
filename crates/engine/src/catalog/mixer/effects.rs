//! Mixer DSP switches. This is a numbered HID output and input protocol,
//! independent of report 7 (lighting) and of the virtual audio endpoints.
//! We use only the register pairs behind the five physical DSP toggles.
use super::{Feature, Link, PID, Value};
use anyhow::{Result, bail, ensure};

const OUT: usize = 66;
const IN: usize = 16;
const REPLY: u8 = 0x12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Gate,
    Compressor,
    Voice,
    Reverb,
    Fade,
}

impl Effect {
    pub(super) const ALL: [Self; 5] = [
        Self::Gate,
        Self::Compressor,
        Self::Voice,
        Self::Reverb,
        Self::Fade,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Gate => "Noise Gate",
            Self::Compressor => "Compressor",
            Self::Voice => "Voice Changer",
            Self::Reverb => "Echo & Reverb",
            Self::Fade => "Vocal Fading",
        }
    }
    pub(super) fn register(self) -> (u8, u8, u8) {
        // address, write selector, mask. The selectors for voice and reverb
        // differ even though they share a status word.
        match self {
            Self::Gate => (0x30, 0, 1),
            Self::Compressor => (0x30, 0, 2),
            Self::Voice => (0x34, 0xc0, 2),
            Self::Reverb => (0x34, 0x80, 12),
            Self::Fade => (0x14, 0, 8),
        }
    }
    pub(in crate::catalog) fn read(self, l: &mut Link) -> Result<Value> {
        ensure!(l.pid == PID, "Wrong mixer route");
        Ok(Value::Toggle(l.io.mixer_effect(self, None)?))
    }
    pub(in crate::catalog) fn change(self, l: &mut Link, old: Value, new: Value) -> Result<()> {
        ensure!(l.pid == PID, "Wrong mixer route");
        let (Value::Toggle(a), Value::Toggle(b)) = (old, new) else {
            bail!("Expected a mixer switch")
        };
        ensure!(
            a != b && l.io.mixer_effect(self, Some((a, b)))? == b,
            "Mixer switch did not change"
        );
        Ok(())
    }

    fn query(self, device: &mut impl Reports) -> Result<[u8; 3]> {
        let mut report = [0; OUT];
        report[..5].copy_from_slice(&[4, 0x5f, 0xfc, 0, self.register().0]);
        device.output(&report)?;
        let reply = device.input()?;
        ensure!(reply[0] == REPLY, "Unexpected mixer DSP reply");
        Ok([reply[1], reply[2], reply[3]])
    }
    fn stable(self, device: &mut impl Reports) -> Result<[u8; 3]> {
        // The reply doesn't echo the address. Require two fresh matching
        // reads, including the neighboring parameters, before patching it.
        let v = self.query(device)?;
        ensure!(
            self.query(device)? == v,
            "Mixer DSP changed. Refresh controls"
        );
        Ok(v)
    }
    pub(super) fn apply(
        self,
        device: &mut impl Reports,
        edit: Option<(bool, bool)>,
    ) -> Result<bool> {
        let (address, selector, mask) = self.register();
        let mut bytes = self.stable(device)?;
        let enabled = bytes[0] & mask;
        ensure!(
            enabled == 0 || enabled == mask,
            "Mixer effect has an unrecognized state"
        );
        let Some((old, new)) = edit else {
            return Ok(enabled == mask);
        };
        ensure!(
            old != new && old == (enabled == mask),
            "Mixer effect changed. Refresh controls"
        );
        bytes[0] = if new {
            bytes[0] | mask
        } else {
            bytes[0] & !mask
        };
        let mut report = [0; OUT];
        report[..9].copy_from_slice(&[
            0x13, 0x5f, 0xfc, 0, address, selector, bytes[2], bytes[1], bytes[0],
        ]);
        device.output(&report)?;
        ensure!(
            self.stable(device)? == bytes,
            "Mixer DSP did not confirm the change"
        );
        Ok(new)
    }
}

pub(super) trait Reports {
    fn output(&mut self, data: &[u8; OUT]) -> Result<()>;
    fn input(&mut self) -> Result<[u8; IN]>;
}

impl Reports for Feature {
    fn output(&mut self, data: &[u8; OUT]) -> Result<()> {
        #[cfg(target_os = "macos")]
        self.device.mixer_output(data)?;
        #[cfg(not(target_os = "macos"))]
        ensure!(self.device.write(data)? == OUT, "Incomplete DSP request");
        std::thread::sleep(std::time::Duration::from_millis(10));
        Ok(())
    }
    fn input(&mut self) -> Result<[u8; IN]> {
        let mut data = [0; IN];
        data[0] = REPLY;
        #[cfg(target_os = "macos")]
        self.device.mixer_input(&mut data)?;
        #[cfg(not(target_os = "macos"))]
        ensure!(
            self.device.get_input_report(&mut data)? == IN,
            "Incomplete DSP reply"
        );
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mock {
        remaining: Vec<[u8; IN]>,
        writes: Vec<[u8; OUT]>,
    }
    fn report(n: u8) -> [u8; IN] {
        let mut buf = [0; IN];
        buf[..4].copy_from_slice(&[REPLY, n, 0x36, 0xa1]);
        buf
    }
    impl Reports for Mock {
        fn output(&mut self, data: &[u8; OUT]) -> Result<()> {
            self.writes.push(*data);
            Ok(())
        }
        fn input(&mut self) -> Result<[u8; IN]> {
            self.remaining
                .pop()
                .ok_or_else(|| anyhow::anyhow!("Missing reply"))
        }
    }
    #[test]
    fn all_dsp_switches_preserve_adjacent_bits_and_confirm_the_same_register() -> Result<()> {
        for (effect, addr, sel, mask) in [
            (Effect::Gate, 48, 0, 1),
            (Effect::Compressor, 48, 0, 2),
            (Effect::Voice, 52, 192, 2),
            (Effect::Reverb, 52, 128, 12),
            (Effect::Fade, 20, 0, 8),
        ] {
            for enabled in [true, false] {
                let a = if enabled { 0xff ^ mask } else { 0xff };
                let b = a ^ mask;
                let mut io = Mock {
                    remaining: vec![report(b), report(b), report(a), report(a)],
                    writes: vec![],
                };
                assert_eq!(effect.apply(&mut io, Some((!enabled, enabled)))?, enabled);
                assert_eq!(io.writes.len(), 5);
                for (i, frame) in io.writes.iter().enumerate() {
                    let mut expected = [0; OUT];
                    if i == 2 {
                        expected[..9].copy_from_slice(&[19, 95, 252, 0, addr, sel, 161, 54, b]);
                    } else {
                        expected[..5].copy_from_slice(&[4, 95, 252, 0, addr]);
                    }
                    assert_eq!(frame, &expected);
                }
            }
        }
        Ok(())
    }
    #[test]
    fn no_patch_for_mismatched_partial_or_stale_words_and_no_write_retry() {
        for responses in [
            vec![],
            vec![[0; IN]],
            vec![report(8); 2],
            vec![report(12); 2],
            vec![report(16), report(0)],
        ] {
            let mut io = Mock {
                remaining: responses,
                writes: vec![],
            };
            assert!(Effect::Reverb.apply(&mut io, Some((false, true))).is_err());
            assert!(io.writes.iter().all(|frame| frame[0] == 4));
        }
        let mut io = Mock {
            remaining: vec![report(0); 4],
            writes: vec![],
        };
        assert!(Effect::Gate.apply(&mut io, Some((false, true))).is_err());
        assert_eq!(io.writes.iter().filter(|r| r[0] == 19).count(), 1);
    }
}
