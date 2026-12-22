//! A shared lighting record and the two power-specific records coexist.
//! Brightness and the shutoff rule have independent link switches.
use super::*;
use crate::{activity::Activity, product::preference_key};

pub fn key() -> String {
    preference_key("Lighting", LIGHTING, "Power sources")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Shared,
    Plugged,
    Battery,
}
impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::Shared => "Both",
            Self::Plugged => "Plugged In",
            Self::Battery => "On Battery",
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Supply {
    pub source: Option<Source>,
    pub percent: Option<u8>,
}
impl Supply {
    #[cfg(target_os = "windows")]
    pub fn sample() -> Self {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut status = SYSTEM_POWER_STATUS::default();
        // SAFETY: a single writable SYSTEM_POWER_STATUS lives through the call.
        if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
            return Self::default();
        }
        Self {
            source: match status.ACLineStatus {
                0 => Some(Source::Battery),
                1 => Some(Source::Plugged),
                _ => None,
            },
            percent: (status.BatteryFlag & 128 == 0 && status.BatteryLifePercent <= 100)
                .then_some(status.BatteryLifePercent),
        }
    }
    #[cfg(target_os = "linux")]
    pub fn sample() -> Self {
        let mut percent = None;
        let mut plugged = None;
        let mut discharging = false;
        for dir in std::fs::read_dir("/sys/class/power_supply")
            .into_iter()
            .flatten()
            .flatten()
        {
            let read = |name| {
                std::fs::read_to_string(dir.path().join(name))
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            };
            if read("scope") == "Device" {
                continue;
            }
            match read("type").as_str() {
                "Battery" if read("present") != "0" => {
                    if let Ok(n @ 0..=100) = read("capacity").parse::<u8>() {
                        percent = Some(percent.map_or(n, |p: u8| p.min(n)));
                    }
                    discharging |= read("status") == "Discharging";
                }
                "Mains" | "USB" | "USB_C" | "USB_PD" | "USB_PD_DRP" => {
                    match read("online").as_str() {
                        "1" => plugged = Some(true),
                        "0" => {
                            plugged.get_or_insert(false);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        Self {
            source: match plugged {
                Some(true) => Some(Source::Plugged),
                Some(false) => Some(Source::Battery),
                None if discharging => Some(Source::Battery),
                _ => None,
            },
            percent,
        }
    }
    #[cfg(target_os = "macos")]
    pub fn sample() -> Self {
        crate::mac::vitals::battery().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brightness {
    pub enabled: bool,
    pub level: u8,
}
impl Brightness {
    fn raw(self) -> u8 {
        if self.enabled {
            (u16::from(self.level) * 255).div_ceil(100) as u8
        } else {
            0
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sleep {
    pub mode: u8,
    pub minutes: u8,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lights {
    pub keyboard: Option<Brightness>,
    pub lid: Option<Logo>,
    pub vapor: Option<bool>,
    pub sleep: Option<Sleep>,
}
impl Lights {
    pub fn value(self, c: Control, on_battery: bool) -> Option<Value> {
        Some(match c {
            Control::BladeBrightness => Value::Brightness(self.keyboard?.raw()),
            Control::System(Field::Lid) => Value::Logo(self.lid?),
            Control::System(Field::Vapor) => Value::Toggle(self.vapor?),
            Control::System(Field::Sleep) => {
                let Sleep { mode, minutes } = self.sleep?;
                if on_battery {
                    Value::VaporSleep { mode, minutes }
                } else {
                    Value::VaporSleep {
                        mode: 1,
                        minutes: 0,
                    }
                }
            }
            _ => return None,
        })
    }
    pub fn seed(&mut self, c: Control, v: Value) {
        match (c, v) {
            (Control::BladeBrightness, Value::Brightness(n)) => {
                self.keyboard.get_or_insert(Brightness {
                    enabled: n != 0,
                    level: ((u16::from(n) * 100 + 127) / 255) as u8,
                });
            }
            (Control::System(Field::Lid), Value::Logo(mode)) => {
                self.lid.get_or_insert(mode);
            }
            (Control::System(Field::Vapor), Value::Toggle(v)) => {
                self.vapor.get_or_insert(v);
            }
            (Control::System(Field::Sleep), Value::VaporSleep { mode, minutes }) => {
                self.sleep.get_or_insert(Sleep { mode, minutes });
            }
            _ => {}
        }
    }
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Off {
    pub display: bool,
    pub idle: Option<u8>,
    pub low: Option<u8>,
}
impl Off {
    pub fn dark(self, supply: Supply, a: Activity) -> Result<bool> {
        let mut off = false;
        if self.display {
            off |= a.display_off.context("Display state unavailable")?;
        }
        if let Some(m) = self.idle {
            off |= a.idle.context("Idle time unavailable")?.as_secs() >= 60 * u64::from(m);
        }
        if let Some(limit) = self.low
            && supply.source == Some(Source::Battery)
        {
            off |= supply.percent.context("Battery percentage unavailable")? <= limit;
        }
        Ok(off)
    }
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bank {
    pub lights: Lights,
    pub off: Off,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Banks {
    pub shared: Bank,
    pub plugged: Bank,
    pub battery: Bank,
    pub linked: bool,
    pub off_linked: bool,
}
impl Default for Banks {
    fn default() -> Self {
        Self {
            linked: true,
            off_linked: true,
            shared: Bank::default(),
            plugged: Bank::default(),
            battery: Bank::default(),
        }
    }
}
impl Banks {
    pub fn at(&mut self, s: Source) -> &mut Bank {
        match s {
            Source::Shared => &mut self.shared,
            Source::Plugged => &mut self.plugged,
            Source::Battery => &mut self.battery,
        }
    }
    pub fn get(mut self, s: Source) -> Bank {
        *self.at(s)
    }
    pub fn current(self, supply: Supply, off: bool) -> Option<Source> {
        if if off { self.off_linked } else { self.linked } {
            Some(Source::Shared)
        } else {
            supply.source
        }
    }
    pub fn validate(self, pid: u16) -> Result<()> {
        ensure!(
            dual_power(pid),
            "Power-specific lighting is unavailable on this model"
        );
        for Bank { lights, off } in [self.shared, self.plugged, self.battery] {
            ensure!(
                lights.keyboard.is_none_or(|k| k.level <= 100)
                    && (lights.lid.is_none() || has_logo(pid))
                    && (lights.vapor.is_none() || Field::Vapor.supported(pid))
                    && lights.sleep.is_none_or(|s| Field::Sleep.supported(pid)
                        && Field::Sleep.accepts(Value::VaporSleep {
                            mode: s.mode,
                            minutes: s.minutes
                        }))
                    && off.idle.is_none_or(|v| (1..=60).contains(&v))
                    && off.low.is_none_or(|v| (10..=50).contains(&v)),
                "Invalid power-specific lighting setting"
            );
        }
        Ok(())
    }
}
