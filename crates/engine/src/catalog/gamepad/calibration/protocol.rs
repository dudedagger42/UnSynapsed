use super::*;

/// Only the selected segment is sent. Firmware returns compact 33 byte
/// tables, or the full 51 byte request width on second generation pads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Values(pub(super) [u16; 6]);
impl Part {
    fn offset(self) -> usize {
        match self {
            Self::Left => 1,
            Self::Right => 13,
            Self::LeftTrigger => 25,
            Self::RightTrigger => 29,
        }
    }
    fn words(self) -> usize {
        if self.trigger() { 2 } else { 6 }
    }
}
fn words(bytes: &[u8], slot: usize, len: usize) -> [u16; 6] {
    let mut result = [0; 6];
    for (entry, src) in result
        .iter_mut()
        .zip(bytes[slot..].chunks_exact(2))
        .take(len)
    {
        *entry = u16::from_be_bytes([src[0], src[1]]);
    }
    result
}
impl Values {
    fn encode(self, part: Part) -> [u8; 51] {
        let mut data = [0; 51];
        data[0] = part as u8;
        for (slot, value) in data[part.offset()..]
            .chunks_exact_mut(2)
            .zip(self.0)
            .take(part.words())
        {
            slot.copy_from_slice(&value.to_be_bytes());
        }
        data
    }
    pub(super) fn valid(self, spec: Spec, part: Part) -> bool {
        let full = spec.full;
        if part.trigger() {
            let (low, high) = spec.limits(part);
            let [min, max, ..] = self.0;
            min > 0 && min < low && max > high && max < full && max.saturating_sub(min) > 300
        } else {
            self.0.chunks_exact(3).all(|v| {
                let (mid, min, max) = (v[0], v[1], v[2]);
                mid.abs_diff(full / 2) <= (u32::from(full) * 9 / 100) as u16
                    && min <= full * 2 / 5
                    && max >= full * 3 / 5
                    && max <= full
                    && min < mid
                    && mid < max
            })
        }
    }
}

const RAW: [u8; 3] = [80, 12, 0x98];
pub(in crate::catalog::gamepad) fn allowed(route: Layout, p: &[u8; 90]) -> bool {
    let Some(spec) = Spec::new(route.model) else {
        return false;
    };
    if route.variant == "Receiver" {
        return false;
    }
    if p[5..8] == RAW {
        return p[8..11] == RAW && p[11..88].iter().all(|&v| v == 0);
    }
    if !matches!(p[5..8], [51, 12, 0x19 | 0x99]) || p[59..88].iter().any(|&v| v != 0) {
        return false;
    }
    let part = match p[8] {
        1 => Part::Left,
        2 => Part::Right,
        4 => Part::LeftTrigger,
        8 => Part::RightTrigger,
        _ => return false,
    };
    if spec.validate(part).is_err() {
        return false;
    }
    let values = Values(words(&p[8..59], part.offset(), part.words()));
    p[8..59] == values.encode(part)
        && if p[7] == 0x99 {
            values.0 == [0; 6]
        } else {
            values.valid(spec, part)
        }
}

pub(super) fn raw(link: &mut Link, spec: Spec) -> Result<Raw> {
    let reply = link.request(0, 12, 0x98, 80, &RAW)?;
    ensure!(reply.len() >= 12, "Incomplete stick readings");
    let values = words(&reply, 0, 6);
    ensure!(
        values[..4].iter().all(|&v| v <= spec.full),
        "Invalid thumbstick reading"
    );
    Ok(Raw(values))
}
pub(super) fn read(link: &mut Link, spec: Spec, part: Part) -> Result<Values> {
    let data = link.request(0, 12, 0x99, 51, &[part as u8])?;
    ensure!(
        (data.len() == 33 || (!spec.triggers() && data.len() == 51)) && data[0] == part as u8,
        "Unexpected calibration table"
    );
    Ok(Values(words(&data, part.offset(), part.words())))
}
pub(super) fn commit(
    link: &mut Link,
    spec: Spec,
    part: Part,
    old: Values,
    next: Values,
) -> Result<()> {
    spec.validate(part)?;
    ensure!(next.valid(spec, part), "Calibration is out of range");
    ensure!(
        read(link, spec, part)? == old,
        "Controller calibration changed. Start again."
    );
    if old == next {
        return Ok(());
    }
    let sent = link.request(0, 12, 0x19, 51, &next.encode(part));
    let actual = read(link, spec, part).context(
        "Cannot verify this calibration. Reconnect the controller and test it before retrying.",
    )?;
    if actual == next {
        return Ok(());
    }
    sent.context("The controller did not confirm calibration")?;
    anyhow::bail!(
        "Calibration did not match the controller. Reconnect and test it before retrying."
    )
}
