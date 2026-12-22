//! The system performance selector operates on the list returned by the EC.
//! Never switch modes to discover RPM ranges. Requests for the current mode
//! return the values actually supported by the installed cooling assembly.
use super::{
    Link, TX,
    banks::{Source, Supply},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::LazyLock};

pub mod profile;
pub(in crate::catalog) mod sensors;
pub mod session;
const THERMAL: u8 = 13;
const PROFILE: u8 = 1;
// The shared 07/8F power register also controls boost, one-time override
// and display dimming. Only bit 1 is the fan switch on these controllers.
const MAX_FAN: u8 = 1 << 1;

fn supports_max_fan(pid: u16) -> bool {
    matches!(pid, 0x029d..=0x02a0 | 0x02b6..=0x02b8)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub min: u8,
    pub default: u8,
    pub max: u8,
}

impl Limits {
    fn valid(self) -> bool {
        self.min > 0 && self.min <= self.default && self.default <= self.max && self.max < 255
    }
    pub fn allows(self, rpm: u8) -> bool {
        self.valid() && (self.min..=self.max).contains(&rpm)
    }
}
pub struct Mode {
    pub name: &'static str,
    code: u8,
    supply: &'static str,
    pub reference: Limits,
    pub levels: bool,
    pub fixed: bool,
    pub pad: bool,
    adapter: bool,
}
impl Mode {
    pub fn code(&self, battery: bool) -> u8 {
        if battery && self.supply == "DC6" {
            6
        } else {
            self.code
        }
    }
    pub fn shown(&self, battery: bool) -> bool {
        !matches!((self.supply, battery), ("DC", false) | ("AC", true))
    }
}
static MODES: LazyLock<BTreeMap<u16, Vec<Mode>>> = LazyLock::new(|| {
    let mut map = BTreeMap::<u16, Vec<Mode>>::new();
    for row in include_str!("../../../../../devices/cooling.tsv")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let words = row.split('\t').collect::<Vec<_>>();
        let &[id, name, code, source, min, default, max, flags] = words.as_slice() else {
            panic!("Invalid cooling table row")
        };
        let flag = |x: &str| flags.split(',').any(|f| f == x);
        let pid = u16::from_str_radix(id, 16).expect("Cooling PID");
        map.entry(pid).or_default().push(Mode {
            name: match name {
                "BatterySaver" => "Battery Saver",
                "LowPower" => "Low Power",
                "Hyperboost" => "HyperBoost",
                _ => name,
            },
            code: code.parse().expect("Cooling mode"),
            supply: source,
            reference: Limits {
                min: min.parse().unwrap(),
                default: default.parse().unwrap(),
                max: max.parse().unwrap(),
            },
            levels: flag("levels"),
            fixed: flag("fixed"),
            pad: flag("pad"),
            adapter: flag("adapter"),
        });
    }
    map
});
pub fn modes(pid: u16) -> &'static [Mode] {
    MODES.get(&pid).map_or(&[], Vec::as_slice)
}
fn mode(pid: u16, code: u8, battery: bool) -> Result<&'static Mode> {
    modes(pid).iter().find(|m|m.shown(battery)&&m.code(battery)==code)
        .context("Performance mode is unavailable on this power source. Refresh after connecting or disconnecting power.")
}
fn mode_name(pid: u16, code: u8) -> &'static str {
    modes(pid)
        .iter()
        .find(|m| m.code == code || m.code(true) == code)
        .map_or("Unknown", |m| m.name)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Fan {
    id: u8,
    target: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    pid: u16,
    pub battery: bool,
    pub adequate: bool,
    pub code: u8,
    fans: [Fan; 4],
    pub limits: Option<Limits>,
    pub levels: Option<[u8; 2]>,
    /// The firmware Max fan override, where it is known to be readable.
    #[serde(default)]
    max_fan: Option<bool>,
}
impl Setting {
    pub fn fixed(self) -> bool {
        self.fans[0].target != 0
    }
    pub fn target(self) -> Option<u8> {
        let value = self.fans[0].target;
        (value != 0 && self.fans.iter().all(|f| f.id == 0 || f.target == value)).then_some(value)
    }
    pub fn set_rpm(&mut self, target: u8) {
        for f in &mut self.fans {
            if f.id != 0 {
                f.target = target;
            }
        }
    }
    pub fn select(&mut self, code: u8) {
        if self.code != code {
            self.code = code;
            self.set_rpm(0);
            self.levels = None;
            self.limits = None;
        }
    }
    pub fn name(self) -> &'static str {
        mode_name(self.pid, self.code)
    }
    pub fn stop_max_fan(self) -> Option<Self> {
        (supports_max_fan(self.pid)
            && self.max_fan == Some(true)
            && !self.battery
            && self.adequate
            && self.code == 4
            && !self.fixed())
        .then_some(Self {
            max_fan: Some(false),
            ..self
        })
    }
    pub fn fan_warning(self) -> Option<&'static str> {
        match self.max_fan {
            None if supports_max_fan(self.pid) => Some(
                "Could not read Max fan status. Refresh fan settings before changing the mode or fan speed.",
            ),
            Some(true) if self.stop_max_fan().is_some() => Some(
                "Max fan is on. Turn it off in Performance Modes before changing the mode or fan speed.",
            ),
            Some(true) => Some(
                "Max fan is on. It can only be turned off in Custom mode on the recommended power adapter. Check power and refresh fan settings.",
            ),
            _ => None,
        }
    }
    pub fn display(self) -> String {
        let control = if self.max_fan == Some(true) {
            "Max fan".into()
        } else if self.max_fan.is_none() && supports_max_fan(self.pid) {
            "Max fan status unavailable".into()
        } else if self.fixed() {
            self.target().map_or_else(
                || "individual fan speeds".into(),
                |v| format!("{} RPM", u16::from(v) * 100),
            )
        } else {
            "Auto".into()
        };
        let levels = self.levels.map_or_else(String::new, |[a, b]| {
            format!(" · CPU {} / GPU {}", level_name(a), level_name(b))
        });
        let missing = mode(self.pid, self.code, self.battery)
            .ok()
            .filter(|_| !self.battery);
        let bounds = if missing.is_some_and(|m| m.fixed) && self.limits.is_none() {
            " · Fan limits unavailable"
        } else {
            ""
        };
        let presets = if missing.is_some_and(|m| m.levels) && self.levels.is_none() {
            " · CPU/GPU presets unavailable"
        } else {
            ""
        };
        format!("{} · {control}{levels}{bounds}{presets}", self.name())
    }
    pub fn validate_change(self, next: Self) -> Result<()> {
        ensure!(self != next, "No change");
        if self.max_fan != next.max_fan {
            ensure!(
                self.stop_max_fan() == Some(next),
                "Turn off Max fan separately while plugged in and in Custom mode."
            );
            return Ok(());
        }
        if (self.code != next.code || self.fans != next.fans)
            && let Some(reason) = self.fan_warning()
        {
            bail!("{reason}");
        }
        let m = mode(self.pid, next.code, self.battery)?;
        ensure!(
            !m.pad && self.code != 7,
            "HyperBoost requires a compatible cooling pad and its active power policy."
        );
        ensure!(
            self.adequate || (next.code == 0 && !next.fixed()),
            "Use the recommended power adapter for this performance mode."
        );
        let mut allowed = self;
        if self.code != next.code {
            allowed.select(next.code);
        } else if self.fans != next.fans {
            if next.fixed() {
                let v = next.target().context("Select one speed for all fans")?;
                ensure!(
                    !self.battery && m.fixed && self.limits.is_some_and(|l| l.allows(v)),
                    "Check the current fan limits before changing speed"
                );
                allowed.set_rpm(v);
            } else {
                allowed.set_rpm(0);
            }
        } else if self.levels != next.levels {
            let current = self
                .levels
                .context("Read the current CPU and GPU settings first")?;
            let pair = next.levels.context("Choose CPU and GPU settings")?;
            ensure!(
                !self.battery
                    && m.levels
                    && current.into_iter().chain(pair).all(|x| x <= 2)
                    && (current[0] == pair[0] || current[1] == pair[1]),
                "Change one standard CPU or GPU preset at a time"
            );
            allowed.levels = Some(pair);
        }
        ensure!(
            allowed == next,
            "Refresh the fan settings before making another change"
        );
        Ok(())
    }
}
pub fn level_name(v: u8) -> &'static str {
    match v {
        0 => "Low",
        1 => "Medium",
        2 => "High",
        3 => "Boost",
        _ => "Other",
    }
}
pub fn fan_name(id: u8) -> &'static str {
    match id {
        1 => "CPU",
        2 => "GPU",
        3 => "Battery 1",
        4 => "Battery 2",
        _ => "Fan",
    }
}

fn read_ids(link: &mut Link) -> Result<[u8; 4]> {
    ensure!(
        !modes(link.pid).is_empty(),
        "Unsupported cooling controller"
    );
    let list = link.request(TX, THERMAL, 0x80, 80, &[])?;
    let &[count, ref rest @ ..] = list.as_slice() else {
        bail!("Empty fan list")
    };
    ensure!(
        (1..=4).contains(&count) && rest.len() >= count as usize,
        "Invalid fan count"
    );
    let mut ids = [0; 4];
    for (i, &id) in rest.iter().take(count.into()).enumerate() {
        ensure!(
            (1..=4).contains(&id) && !ids.contains(&id),
            "Invalid or repeated fan address"
        );
        ids[i] = id;
    }
    Ok(ids)
}
fn read_byte(link: &mut Link, op: u8, id: u8) -> Result<u8> {
    let r = link.request(TX, THERMAL, op, 3, &[PROFILE, id])?;
    let &[PROFILE, returned, v] = r.as_slice() else {
        bail!("Unexpected fan response")
    };
    ensure!(
        returned == id && v != 255,
        "Invalid fan reading for {}",
        fan_name(id)
    );
    Ok(v)
}
fn read_mode(link: &mut Link, id: u8) -> Result<(u8, bool)> {
    let r = link.request(TX, THERMAL, 0x82, 4, &[PROFILE, id])?;
    let &[PROFILE, returned, v, manual] = r.as_slice() else {
        bail!("Unexpected fan mode reply")
    };
    ensure!(
        returned == id,
        "Unexpected fan mode selector for {}",
        fan_name(id)
    );
    ensure!(
        manual != 2,
        "The controller is forcing automatic cooling for {}. Check power and refresh.",
        fan_name(id)
    );
    ensure!(
        manual <= 1,
        "Unknown control value {manual} for {}",
        fan_name(id)
    );
    Ok((v, manual == 1))
}
fn limits(link: &mut Link) -> Result<Option<Limits>> {
    let r = link.request(TX, THERMAL, 0x83, 12, &[0])?;
    ensure!(r.len() == 12 && r[0] == 0, "Invalid thermal information");
    let a = Limits {
        min: r[6],
        default: r[8],
        max: r[10],
    };
    Ok(a.valid().then_some(a))
}
fn source() -> Result<bool> {
    match Supply::sample().source {
        Some(Source::Battery) => Ok(true),
        Some(Source::Plugged) => Ok(false),
        _ => bail!("Cannot determine the laptop power source"),
    }
}
fn adequate(link: &mut Link, battery: bool) -> Result<bool> {
    if battery || !modes(link.pid).iter().any(|m| m.adapter) {
        return Ok(true);
    }
    // The EC can report zero during adapter negotiation after reconnect.
    // Never substitute the catalog rating for an unknown power source.
    let mut v = link.request(TX, 7, 0x8c, 2, &[])?;
    for delay in [500, 1000] {
        if !matches!(v.as_slice(), [0, _] | [_, 0]) {
            break;
        }
        settle(delay);
        v = link.request(TX, 7, 0x8c, 2, &[])?;
    }
    let watts = |code: u8| -> Option<u16> {
        Some(
            *[
                0, 40, 45, 60, 65, 80, 90, 100, 120, 130, 150, 180, 200, 230, 250, 310, 0, 280,
                330, 400,
            ]
            .get(usize::from(code))?,
        )
        .filter(|v| *v > 0)
    };
    let &[a, b] = v.as_slice() else {
        bail!("Invalid adapter power response")
    };
    Ok(watts(a).zip(watts(b)).is_some_and(|(a, b)| a >= b))
}
pub fn current_rpm(l: &mut Link) -> Result<[u16; 4]> {
    let mut result = [u16::MAX; 4];
    for id in read_ids(l)?.into_iter().filter(|x| *x != 0) {
        result[id as usize - 1] = u16::from(read_byte(l, 0x88, id)?) * 100;
    }
    Ok(result)
}
pub fn rpms(rpm: [u16; 4]) -> String {
    rpm.into_iter()
        .enumerate()
        .filter(|(_, v)| *v != u16::MAX)
        .map(|(i, v)| format!("{}  {v} RPM", fan_name(i as u8 + 1)))
        .collect::<Vec<_>>()
        .join("   ·   ")
}

pub fn read(link: &mut Link) -> Result<Setting> {
    // Generic catalog fixtures simulate AC power. The EC tests supply both sources.
    read_with(
        link,
        if cfg!(any(test, feature = "test-support")) {
            || Ok(false)
        } else {
            source
        },
    )
}
type Power = fn() -> Result<bool>;
fn read_with(link: &mut Link, power: Power) -> Result<Setting> {
    let battery = power()?;
    let ids = read_ids(link)?;
    let adequate = adequate(link, battery)?;
    let mut fans = ids.map(|id| Fan { id, target: 0 });
    let (code, fixed) = read_mode(link, ids[0])?;
    // The EC may still be on an AC-only mode just after unplugging.
    // Read that state for comparison, but validate every target against
    // the actual source in validate_change.
    let m = mode(link.pid, code, battery).or_else(|_| mode(link.pid, code, !battery))?;
    for f in &mut fans {
        if f.id == 0 {
            break;
        }
        if f.id != ids[0] {
            ensure!(
                read_mode(link, f.id)? == (code, fixed),
                "Fan modes differ. Refresh once power settles."
            );
        }
        if fixed {
            f.target = read_byte(link, 0x81, f.id)?;
            ensure!(f.target > 0, "No fixed speed reported");
        }
    }
    // A missing mode-specific property must not strand a user in Custom
    // or prevent returning to automatic cooling. Reconfirm the controller
    // and current mode on a partial read. Never substitute catalog values
    // for the missing property during a write.
    let limits = if m.fixed && !battery {
        limits(link).ok().flatten()
    } else {
        None
    };
    let levels = if m.levels && !battery {
        read_byte(link, 0x87, 1)
            .ok()
            .zip(read_byte(link, 0x87, 2).ok())
            .map(Into::into)
    } else {
        None
    };
    if !battery && ((m.fixed && limits.is_none()) || (m.levels && levels.is_none())) {
        ensure!(read_ids(link)? == ids, "The cooling controller changed");
        for id in ids.into_iter().filter(|id| *id != 0) {
            ensure!(
                read_mode(link, id)? == (code, fixed),
                "Fan mode changed during the read"
            );
        }
    }
    // Keep the other readings available if this firmware does not expose
    // the optional register. Unknown is distinct from a confirmed Auto.
    let max_fan = if supports_max_fan(link.pid) {
        super::get_byte(link, 15).ok().map(|v| v & MAX_FAN != 0)
    } else {
        None
    };
    ensure!(power()? == battery, "Power changed. Refresh and try again.");
    Ok(Setting {
        pid: link.pid,
        code,
        battery,
        adequate,
        fans,
        limits,
        levels,
        max_fan,
    })
}

fn settle(ms: u64) {
    if !cfg!(any(test, feature = "test-support")) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}
fn set_mode(link: &mut Link, id: u8, code: u8, manual: bool) -> Result<()> {
    let r = link.request(TX, THERMAL, 2, 4, &[PROFILE, id, code, u8::from(manual)]);
    // The EC takes up to 200ms to commit the mode even if it replied immediately.
    settle(200);
    r?;
    ensure!(
        read_mode(link, id)? == (code, manual),
        "{} fan did not accept the mode",
        fan_name(id)
    );
    Ok(())
}
fn set_byte(link: &mut Link, op: u8, id: u8, value: u8) -> Result<()> {
    link.request(TX, THERMAL, op, 3, &[PROFILE, id, value])?;
    if read_byte(link, op | 0x80, id)? == value {
        return Ok(());
    }
    // Acknowledge once. Only repeat the read if the EC is still settling.
    settle(200);
    ensure!(
        read_byte(link, op | 0x80, id)? == value,
        "{} did not accept the new setting",
        fan_name(id)
    );
    Ok(())
}
fn ensure_power(link: &mut Link, power: Power, target: Setting) -> Result<()> {
    ensure!(power()? == target.battery, "Power source changed");
    ensure!(
        target.code == 0 && !target.fixed() || adequate(link, target.battery)?,
        "Check the power adapter"
    );
    ensure!(power()? == target.battery, "Power source changed");
    Ok(())
}

// A mode command can take effect for the whole cooling assembly. The
// complete baseline was checked before writing the first fan. A subsequent
// fan can be at that baseline or at the exact mode we just selected.
fn needs_mode(link: &mut Link, id: u8, from: Setting, to: Setting) -> Result<bool> {
    let before = (from.code, from.fixed());
    let after = (to.code, to.fixed());
    let current = read_mode(link, id)?;
    if id != from.fans[0].id && current == after {
        return Ok(false);
    }
    ensure!(current == before, "Fan mode changed externally");
    Ok(before != after)
}

// A mode edit selects firmware Auto first. A fixed speed is a separate
// operation using the newly read bounds, never a value from another mode.
fn set_fan(
    link: &mut Link,
    power: Power,
    from: Setting,
    to: Setting,
    fan: Fan,
    started: &mut bool,
) -> Result<()> {
    let id = fan.id;
    ensure_power(link, power, to)?;
    let switch = needs_mode(link, id, from, to)?;
    if from.fixed() && (switch || to.fixed()) {
        let current = read_byte(link, 0x81, id)?;
        if !switch && id != from.fans[0].id && Some(current) == to.target() {
            return Ok(());
        }
        ensure!(current == fan.target, "Fan speed changed externally");
    }
    if switch {
        *started = true;
        set_mode(link, id, to.code, to.fixed())?;
    }
    if let Some(v) = to.target() {
        ensure_power(link, power, to)?;
        ensure!(
            limits(link)? == from.limits,
            "Fan limits changed. Refresh to see the current range."
        );
        ensure!(
            read_mode(link, id)? == (to.code, true),
            "Fan mode changed before setting speed"
        );
        *started = true;
        set_byte(link, 1, id, v)?;
    }
    Ok(())
}

// A failed exchange might have taken effect. Restore only an attributable
// intermediate state on the same controller, source and physical fan.
fn restore(link: &mut Link, power: Power, from: Setting, to: Setting, fan: Fan) -> Result<()> {
    let id = fan.id;
    ensure_power(link, power, from)?;
    ensure!(
        read_ids(link)? == from.fans.map(|x| x.id),
        "Fan list changed"
    );
    let now = read_mode(link, id)?;
    if now == (from.code, from.fixed())
        && (!from.fixed() || read_byte(link, 0x81, id)? == fan.target)
    {
        return Ok(());
    }
    ensure!(now == (to.code, to.fixed()), "Another mode was selected");
    if from.fixed() && to.fixed() {
        ensure!(
            Some(read_byte(link, 0x81, id)?) == to.target(),
            "Fan speed changed"
        );
    }
    if from.fixed() {
        // Switching modes invalidates the previous RPM range. Return to
        // automatic control before considering any previous fixed speed.
        if now.0 != from.code {
            set_mode(link, id, from.code, false)?;
        }
        ensure!(
            limits(link)?.is_some_and(|v| v.allows(fan.target)),
            "Previous speed is outside the new range"
        );
        if !now.1 || now.0 != from.code {
            set_mode(link, id, from.code, true)?;
        }
        if let Err(e) = set_byte(link, 1, id, fan.target) {
            if read_mode(link, id)? == (from.code, true) {
                set_mode(link, id, from.code, false)?;
            }
            return Err(e);
        }
    } else {
        set_mode(link, id, from.code, false)?;
    }
    Ok(())
}
fn change_with(link: &mut Link, power: Power, old: Setting, new: Setting) -> Result<()> {
    old.validate_change(new)?;
    ensure!(
        old.pid == link.pid && read_with(link, power)? == old,
        "Fan settings changed. Refresh before applying this edit."
    );
    if old.max_fan != new.max_fan {
        // Read the whole shared byte on both sides of the final AC check.
        // Never replay this write or restore a stale copy of unrelated bits.
        let before = super::get_byte(link, 15).context("Could not read Max fan status")?;
        ensure_power(link, power, old)?;
        ensure!(
            before & MAX_FAN != 0 && super::get_byte(link, 15)? == before && !power()?,
            "Power controls changed. Refresh before turning off Max fan."
        );
        let after = before & !MAX_FAN;
        let unconfirmed = "Could not confirm Max fan was turned off. Refresh before trying again.";
        link.request(TX, 7, 15, 1, &[after]).context(unconfirmed)?;
        ensure!(
            super::get_byte(link, 15).context(unconfirmed)? == after
                && read_with(link, power).context(unconfirmed)? == new,
            "{unconfirmed}"
        );
        return Ok(());
    }
    if old.code == new.code && old.levels != new.levels {
        let a = old.levels.context("Read CPU and GPU levels")?;
        let b = new.levels.context("Select CPU or GPU level")?;
        let idx = usize::from(a[0] == b[0]);
        ensure_power(link, power, new)?;
        set_byte(link, 7, idx as u8 + 1, b[idx])
            .context("Performance preset could not be confirmed. Refresh before trying again.")?;
        ensure!(
            read_with(link, power)? == new,
            "The system adjusted the performance preset. Refresh to see the current levels."
        );
        return Ok(());
    }
    let mut touched = [false; 4];
    let write = (|| -> Result<()> {
        for (i, fan) in old.fans.into_iter().enumerate() {
            if fan.id != 0 {
                set_fan(link, power, old, new, fan, &mut touched[i])?;
            }
        }
        let now = read_with(link, power)?;
        ensure!(
            now.code == new.code && now.fans == new.fans && now.battery == new.battery,
            "Controller did not retain the requested fan settings"
        );
        Ok(())
    })();
    if let Err(e) = write {
        let mut failures = 0;
        for (changed, fan) in touched.into_iter().zip(old.fans).rev() {
            if changed && restore(link, power, old, new, fan).is_err() {
                failures += 1;
            }
        }
        if failures > 0 {
            bail!(
                "{e}. Could not confirm restoration on {failures} fan(s). Check power and refresh the controller immediately."
            )
        }
        return Err(e.context("Check the fan settings and refresh the controller"));
    }
    Ok(())
}
pub fn change(link: &mut Link, old: Setting, new: Setting) -> Result<()> {
    change_with(link, source, old, new)
}

#[cfg(test)]
mod tests;
