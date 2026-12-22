use super::super::{
    Sample, Signal, keypad,
    pad::{Native, hid},
};
use crate::mac::LocalInput;
use anyhow::Result;

pub(in crate::catalog::onboard::local::replacement) struct Pad {
    board: Native,
    pid: u16,
    inputs: Vec<(usize, usize, LocalInput)>,
}
impl Pad {
    pub(in crate::catalog::onboard::local::replacement) fn open(
        pid: u16,
        plan: keypad::Plan,
    ) -> Result<Self> {
        let board = Native::open(plan)?;
        let inputs = LocalInput::seize_keypad(pid, plan.keys(), plan.wheel(), hid::packet_len)?;
        Ok(Self { board, pid, inputs })
    }
    pub(in crate::catalog::onboard::local::replacement) fn drain(
        &mut self,
        mut send: impl FnMut(Signal, Sample<'static>) -> Result<()>,
    ) -> Result<()> {
        let mut buf = [0; 256];
        for (source, len, device) in &self.inputs {
            for _ in 0..32 {
                let n = device.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                anyhow::ensure!(n == *len, "Keypad report does not match its USB descriptor");
                let state = hid::decode(self.pid, *source, &buf[..n])?;
                self.board.update(*source, state, &mut send)?;
            }
        }
        Ok(())
    }
}
