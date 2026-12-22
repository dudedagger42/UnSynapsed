//! Three two-column sheets. Labels are 4-bit pixels stored on the
//! display. Live readings use a separate volatile 40-byte report.
mod labels;
mod usage;
use super::{Picture, RECEIVER, WIDTH};
use anyhow::{Result, bail, ensure};
pub use usage::{Source, Values};
pub type Time = [i32; 7];

#[derive(Default, Copy, Clone, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Field {
    #[default]
    Blank,
    Cpu,
    Temperature,
    Gpu,
    GraphicsTemperature,
    Memory,
    Date,
    Time,
    Battery,
    Keyboard,
}
impl Field {
    pub const ALL: [Self; 10] = [
        Self::Cpu,
        Self::Temperature,
        Self::Gpu,
        Self::GraphicsTemperature,
        Self::Memory,
        Self::Date,
        Self::Time,
        Self::Battery,
        Self::Keyboard,
        Self::Blank,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Blank => "Empty",
            Self::Cpu => "CPU %",
            Self::Temperature => "CPU Temp",
            Self::Gpu => "GPU %",
            Self::GraphicsTemperature => "GPU Temp",
            Self::Memory => "Memory",
            Self::Date => "Date",
            Self::Time => "Time",
            Self::Battery => "Laptop Battery",
            Self::Keyboard => "Keyboard Battery",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Blank | Self::Time | Self::Date => "",
            Self::Keyboard => "Keyboard",
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
            Self::Battery => "Laptop",
            _ => self.name(),
        }
    }
    pub fn allowed(self, pid: u16) -> bool {
        !(pid == RECEIVER && self == Self::Keyboard)
    }
}
#[derive(Default, Copy, Clone, PartialEq, Eq, Debug)]
pub enum Date {
    #[default]
    Month,
    Day,
    Year,
}
impl Date {
    pub fn text(self, [y, m, d, ..]: Time) -> String {
        match self {
            Self::Month => format!("{m:02}/{d:02}/{y:04}"),
            Self::Day => format!("{d:02}/{m:02}/{y:04}"),
            Self::Year => format!("{y:04}/{m:02}/{d:02}"),
        }
    }
}
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Layout {
    pub pages: [[Field; 2]; 3],
    pub seconds: u8,
    pub fahrenheit: bool,
    pub day: Date,
    pub full_day: bool,
}
impl Default for Layout {
    fn default() -> Self {
        use Field::*;
        Self {
            pages: [[Cpu, Temperature], [Gpu, GraphicsTemperature], [Date, Time]],
            seconds: 5,
            fahrenheit: false,
            day: self::Date::Month,
            full_day: false,
        }
    }
}
impl Layout {
    pub fn basic() -> Self {
        use Field::*;
        Self {
            pages: [[Cpu, Memory], [Time, Blank], [Blank, Blank]],
            ..Self::default()
        }
    }
    pub fn contains(&self, f: Field) -> bool {
        self.pages.iter().flatten().any(|&v| v == f)
    }
    fn hour(self, t: Time) -> (u8, u8) {
        let h = t[3] as u8;
        if self.full_day {
            (h, 2)
        } else {
            ((h + 11) % 12 + 1, u8::from(h >= 12))
        }
    }
    fn temperature(&self, deci: u16) -> u16 {
        if self.fahrenheit {
            (deci * 9 + 25) / 50 + 32
        } else {
            (deci + 5) / 10
        }
    }
    pub fn text(&self, field: Field, v: Values, t: Time) -> Option<String> {
        let temp = |n| {
            format!(
                "{}°{}",
                self.temperature(n),
                if self.fahrenheit { "F" } else { "C" }
            )
        };
        let percent = |n| format!("{n}%");
        Some(match field {
            Field::Cpu => percent(v.cpu?),
            Field::Temperature => temp(v.cpu_temp?),
            Field::Gpu => percent(v.gpu?),
            Field::GraphicsTemperature => temp(v.gpu_temp?),
            Field::Memory => percent(v.memory?),
            Field::Battery => percent(v.battery?),
            Field::Keyboard => "On device".into(),
            Field::Date => self.day.text(t),
            Field::Time => {
                let (h, format) = self.hour(t);
                format!("{h:02}:{:02}{}", t[4], [" AM", " PM", ""][format as usize])
            }
            Field::Blank => String::new(),
        })
    }
    pub fn check(&self, pid: u16) -> Result<()> {
        ensure!(
            super::supported(pid) && matches!(self.seconds, 3 | 5 | 10),
            "Choose 3, 5 or 10 seconds."
        );
        ensure!(
            self.pages.iter().flatten().all(|f| f.allowed(pid)),
            "This item is unavailable on this display."
        );
        ensure!(
            self.pages.iter().flatten().any(|f| *f != Field::Blank),
            "Choose at least one reading."
        );
        Ok(())
    }
    fn validate(self, v: Values, t: Time) -> Result<()> {
        for f in self.pages.into_iter().flatten() {
            if self.text(f, v, t).is_none() {
                bail!("{} is unavailable. Choose another reading.", f.name());
            }
        }
        Ok(())
    }
    fn data(self, v: Values, t: Time) -> Result<[u8; 40]> {
        self.validate(v, t)?;
        let mut b = [0u8; 40];
        for tag in 1..=8u8 {
            b[usize::from(tag - 1) * 5] = tag;
        }
        b[1] = v.cpu.unwrap_or_default();
        b[11] = v.gpu.unwrap_or_default();
        b[21] = v.memory.unwrap_or_default();
        for (i, heat) in [(6, v.cpu_temp), (16, v.gpu_temp)] {
            if let Some(h) = heat {
                b[i..i + 2].copy_from_slice(&self.temperature(h).to_be_bytes());
                b[i + 2] = u8::from(self.fahrenheit);
            }
        }
        // The date is part of the background, not a live value.
        let (h, format) = self.hour(t);
        b[31..35].copy_from_slice(&[h, t[4] as u8, t[5] as u8, format]);
        b[36] = v.battery.unwrap_or_default();
        Ok(b)
    }

    fn selectors(self, v: Values, t: Time) -> Result<[u8; 19]> {
        self.validate(v, t)?;
        let mut b = [0u8; 19];
        b[0] = 6;
        b[4] = self.seconds;
        b[6] = 8;
        for (i, row) in self.pages.iter().enumerate() {
            b[i + 1] = (row[0] as u8) << 4 | row[1] as u8;
            for (j, &f) in row.iter().enumerate() {
                if f == Field::Blank {
                    continue;
                }
                let middle = if row.contains(&Field::Blank) {
                    WIDTH / 2
                } else {
                    (2 * j + 1) * WIDTH / 4
                };
                let count = match f {
                    Field::Date => 0,
                    Field::Time => 7,
                    Field::Keyboard => 4,
                    _ => {
                        self.text(f, v, t)
                            .unwrap_or_default()
                            .chars()
                            .filter(char::is_ascii_digit)
                            .count()
                            + 1
                    }
                };
                b[7 + i * 4 + j * 2] = (middle - count * 6) as u8;
                b[8 + i * 4 + j * 2] = if f.label().is_empty() { 23 } else { 10 };
            }
        }
        Ok(b)
    }
}

#[derive(Clone)]
pub struct Program {
    source: Source,
    labels: labels::Labels,
}
impl Program {
    pub fn new(pid: u16, source: Source, render: impl Fn(&str) -> Result<Picture>) -> Result<Self> {
        let spec = source.layout;
        spec.check(pid)?;
        spec.validate(source.read()?, crate::daytime::local()?)?;
        Ok(Self {
            labels: labels::Labels::new(spec, render)?,
            source,
        })
    }
    pub fn date(&self) -> bool {
        self.source.layout.contains(Field::Date)
    }
    pub(super) fn frame(&self) -> Result<Readings> {
        let now = crate::daytime::local()?;
        self.source.layout.frame(self.source.read()?, now)
    }
    pub(super) fn pages(&self, pid: u16, t: Time) -> Result<[Picture; 3]> {
        self.labels.pages(pid, self.source.layout, t)
    }
}
impl Layout {
    fn frame(self, data: Values, time: Time) -> Result<Readings> {
        Ok(Readings {
            time,
            parameters: self.selectors(data, time)?,
            values: self.data(data, time)?,
        })
    }
}
pub(super) struct Readings {
    pub time: Time,
    pub parameters: [u8; 19],
    pub values: [u8; 40],
}
#[cfg(test)]
mod tests;
