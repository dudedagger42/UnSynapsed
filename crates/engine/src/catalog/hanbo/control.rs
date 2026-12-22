use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Part {
    Fan,
    Pump,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Quiet,
    Normal,
    Performance,
    Advanced,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    pub mode: Mode,
    pub curve: [u8; 7],
}

impl Part {
    pub const fn label(self) -> &'static str {
        if matches!(self, Self::Pump) {
            "Pump"
        } else {
            "Fan"
        }
    }
    pub const fn count(self) -> usize {
        if matches!(self, Self::Pump) { 5 } else { 7 }
    }
    pub(super) fn info(self) -> u8 {
        if self == Self::Pump { 18 } else { 32 }
    }
    pub(super) fn curve_request(self) -> (u8, &'static [u8]) {
        if self == Self::Pump {
            (0x16, &[])
        } else {
            (0xc6, &[0, 0])
        }
    }
    pub(super) fn state(self, r: &[u8; 64]) -> Result<u8> {
        let (ok, requested, actual, duty) = if self == Self::Pump {
            (r[2], r[3], r[4], r[9])
        } else {
            (r[3], r[4], r[5], r[8])
        };
        ensure!(
            ok == 1 && requested <= 3 && actual <= 3 && duty <= 100,
            "Unavailable {} or unsupported mode",
            self.label()
        );
        Ok(requested)
    }
    pub(super) fn parse(self, r: &[u8; 64]) -> Result<Setting> {
        let off = if self == Self::Pump {
            2
        } else {
            ensure!(r[2] == 0, "Unsupported radiator temperature source");
            3
        };
        ensure!(
            r[off + self.count()..off + 9].iter().all(|&v| v == 100),
            "Unknown cooling curve format"
        );
        let mut v = Setting::new(self, Mode::Advanced);
        v.curve.copy_from_slice(&r[off..off + 7]);
        ensure!(v.valid(self), "Unknown cooling curve");
        Ok(v)
    }
}
impl Mode {
    pub const ALL: [Self; 4] = [Self::Quiet, Self::Normal, Self::Performance, Self::Advanced];
    pub const fn label(self) -> &'static str {
        match self {
            Self::Quiet => "Quiet",
            Self::Normal => "Normal",
            Self::Performance => "Performance",
            Self::Advanced => "Advanced",
        }
    }
}
impl Setting {
    pub const fn new(p: Part, mode: Mode) -> Self {
        let curve = if matches!(mode, Mode::Advanced) {
            match p {
                Part::Pump => [20, 40, 60, 80, 100, 100, 100],
                Part::Fan => [20, 30, 40, 50, 60, 80, 100],
            }
        } else {
            [0; 7]
        };
        Self { mode, curve }
    }
    pub fn valid(&self, p: Part) -> bool {
        if self.mode != Mode::Advanced {
            return self.curve == [0; 7];
        }
        self.curve.iter().all(|v| (20..=100).contains(v))
            && self.curve.windows(2).all(|p| p[0] <= p[1])
            && self.curve[p.count() - 1..].iter().all(|v| *v == 100)
    }
    pub(super) fn preset(code: u8) -> Result<Self> {
        let m = match code {
            1 => Mode::Quiet,
            2 => Mode::Normal,
            3 => Mode::Performance,
            _ => bail!("Unknown cooling preset"),
        };
        Ok(Self::new(Part::Fan, m))
    }
    pub fn title(self, p: Part) -> String {
        if self.mode != Mode::Advanced {
            return self.mode.label().into();
        }
        format!(
            "Advanced · {}%",
            self.curve[..p.count()]
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(" / ")
        )
    }
    pub(super) fn report(self, p: Part) -> Result<(u8, Vec<u8>)> {
        ensure!(self.valid(p), "Unsupported cooling setting");
        Ok(if self.mode == Mode::Advanced {
            let mut args = vec![u8::from(p == Part::Pump), 0];
            args.extend_from_slice(&self.curve);
            args.extend_from_slice(&[100, 100]);
            (if p == Part::Pump { 0x18 } else { 0xc8 }, args)
        } else {
            let args = match self.mode {
                Mode::Quiet => vec![1, 20],
                Mode::Normal => vec![2, 50],
                Mode::Performance => vec![3, 80],
                Mode::Advanced => unreachable!(),
            };
            (p.info() + 2, args)
        })
    }
}
