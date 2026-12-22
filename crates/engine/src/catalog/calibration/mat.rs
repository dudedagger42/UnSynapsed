//! PixArt 3349 uses the surface calibration class. The first parameter is
//! a 1–10 lift-off level. This is not the class-zero lift mode selector.
use super::PROXIMITY;
use crate::link::Link;
use anyhow::{Context, Result, bail, ensure};

const TARGET: [u8; 2] = [1, 4];
const TX: u8 = 31;

fn enabled(l: &mut Link) -> Result<bool> {
    ensure!(
        l.pid == 0xb9 && l.request(TX, PROXIMITY, 0x80, 2, &[])? == [1, 4],
        "Unexpected calibration sensor"
    );
    match l.request(TX, PROXIMITY, 0x83, 3, &TARGET)?.as_slice() {
        [1, 4, n @ 0..=1] => Ok(*n == 1),
        _ => bail!("Unknown surface calibration state"),
    }
}

fn level(l: &mut Link) -> Result<u8> {
    match l.request(TX, PROXIMITY, 0x85, 10, &TARGET)?.as_slice() {
        [1, 4, n @ 0..=10, 0, 0, 0, 0, 0, 0, 0] => Ok(*n),
        _ => bail!("Unrecognized mouse mat data. The calibration is unchanged."),
    }
}

pub fn read(l: &mut Link) -> Result<Option<u8>> {
    if !enabled(l)? {
        return Ok(None);
    }
    let n = level(l)?;
    ensure!(n != 0, "No manual lift-off value available");
    Ok(Some(n))
}

fn activate(l: &mut Link, on: bool) -> Result<()> {
    l.request(TX, PROXIMITY, 3, 3, &[1, 4, u8::from(on)])?;
    ensure!(
        enabled(l)? == on,
        "The mouse did not change calibration mode"
    );
    Ok(())
}
pub fn change(l: &mut Link, old: Option<u8>, new: Option<u8>) -> Result<()> {
    ensure!(
        new != old && new.is_none_or(|n| (1..=10).contains(&n)),
        "Choose a lift-off value between 1 and 10"
    );
    ensure!(
        read(l)? == old,
        "Surface settings changed. Read controls again"
    );
    let Some(n) = new else {
        return activate(l, false);
    };
    // Validate all eight parameters before replacing them, even when the
    // stored configuration is currently inactive.
    let stored = level(l)?;
    ensure!(
        old.is_none_or(|before| before == stored),
        "Lift-off changed. Read controls again"
    );
    if old.is_none() {
        activate(l, true)?;
    }
    let apply = (|| -> Result<()> {
        ensure!(
            level(l)? == stored,
            "Surface data changed while enabling calibration"
        );
        if stored != n {
            l.request(TX, PROXIMITY, 5, 10, &[1, 4, n])?;
        }
        ensure!(read(l)? == new, "Lift-off readback mismatch");
        Ok(())
    })();
    if apply.is_err()
        && old.is_none()
        && matches!(enabled(l), Ok(true))
        && level(l).is_ok_and(|v| v == n || v == stored)
    {
        activate(l, false)
            .context("Unable to restore automatic calibration. Read controls again")?;
    }
    apply.context("Check the mouse mat settings before retrying")
}
