//! Persistent lighting for use without a PC. The older audio interface
//! stores a preset with its save flag. The numbered interface uses bank 2.
use super::super::{
    Link, Value,
    presets::{self, Palette, Preset},
};
use super::{Reports, idle};
use anyhow::{Result, ensure};
use std::{thread, time::Duration};

pub const MASK: u16 = (1 << 1) | (1 << 2) | (1 << 3);
pub fn valid(v: Value) -> bool {
    matches!(
        v,
        Value::Effect(1 | 2, _)
            | Value::Effect(3, [0, 0, 0])
            | Value::Preset(Preset::Breathing(Palette::Random | Palette::Pair(..)))
    )
}
pub(super) fn read(io: &mut dyn Reports) -> Result<Value> {
    idle(io)?;
    let mut data = [0u8; 37];
    // AudioKrakenBase queries the first region even for an all-region effect.
    data[..4].copy_from_slice(&[64, 129, 0, 1]);
    io.output(&data)?;
    let b = io.input(150)?;
    ensure!(
        (b.len() == 33 || (cfg!(windows) && b.len() > 33 && b[33..].iter().all(|v| *v == 0)))
            && b[0..2] == [65, 129]
            && b[2] <= 1
            && b[3] == 1,
        "Unexpected headset lighting reply"
    );
    let flag = if b[4] == 2 { b[5] } else { 0 };
    let mut data = [0; 12];
    data[0..6].copy_from_slice(&[2, 0, b[4], flag, 0, b[5]]);
    data[6..12].copy_from_slice(&b[6..12]);
    presets::decode(&data, MASK, 2, 0)
}
pub(super) fn write(io: &mut dyn Reports, value: Value) -> Result<()> {
    ensure!(valid(value), "Unsupported Cosplay Mode effect");
    let p = presets::data(2, 0, value)?;
    let mut out = [0u8; 37];
    out[..6].copy_from_slice(&[64, 1, 1, 15, p[2], p[5]]);
    out[6..p.len()].copy_from_slice(&p[6..]);
    idle(io)?;
    io.output(&out)?;
    thread::sleep(Duration::from_millis(30));
    Ok(())
}

pub fn numbered_read(l: &mut Link) -> Result<Value> {
    ensure!(l.pid == 0x5b6, "Unexpected lighting interface");
    let reply = l.request(31, 15, 0x82, 80, &[2, 0])?;
    let v = presets::decode(&reply, MASK, 2, 0)?;
    ensure!(valid(v), "Unsupported stored effect");
    Ok(v)
}
pub fn numbered_write(l: &mut Link, v: Value) -> Result<()> {
    ensure!(
        l.pid == 0x5b6 && valid(v),
        "Unsupported headset lighting setting"
    );
    let p = presets::data(2, 0, v)?;
    l.request(31, 15, 2, p.len() as u8, &p)?;
    Ok(())
}

pub fn allowed(p: &[u8; 90]) -> bool {
    if p[6] != 15 || p[8..10] != [2, 0] {
        return false;
    }
    match (p[7], p[5]) {
        (0x82, 80) => p[10..88].iter().all(|&x| x == 0),
        (2, n @ (6 | 9 | 12)) => {
            let end = 8 + usize::from(n);
            let data = &p[8..end];
            p[end..88].iter().all(|&x| x == 0)
                && presets::decode(data, MASK, 2, 0)
                    .and_then(|v| presets::data(2, 0, v))
                    .is_ok_and(|raw| raw == data && raw[4] == 0)
        }
        _ => false,
    }
}
