//! Naga V2 haptic wheel. Stage identity, enabled order and current position
//! are separate. The firmware addresses enabled stages by 1-based position.
mod hardware;
#[cfg(target_os = "windows")]
pub mod lines;
use crate::{
    link::Link,
    model::{DOCK, DONGLE, WIRED},
    product::{Preference, preference_key},
};
use anyhow::{Context, Result, ensure};
pub use hardware::{Browser, Change, Snapshot, execute};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const NAMES: [&str; 6] = [
    "Standard",
    "Distinct",
    "Ultra Fine",
    "Adaptive",
    "Smooth Scroll",
    "Custom",
];
const IDS: [&str; 6] = [
    "SW_STANDARD",
    "SW_DISTINCT",
    "SW_ULTRA_FINE",
    "SW_ADAPTIVE",
    "SW_SMOOTH_SCROLL",
    "SW_CUSTOM",
];
pub const CUSTOM: u8 = 5;
pub const PRESETS: [(u8, u8); 5] = [(60, 24), (58, 15), (65, 96), (75, 24), (0, 32)];
pub const POINTS: [&str; 5] = ["pLeft", "pMidLeft", "pMid", "pMidRight", "pRight"];

// Imported coordinates are in the original 520 x 330 editor's coordinate
// space. Keep subpixel precision through edits, only quantizing for USB.
const SCALE: f64 = 1000000.;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point(pub u32, pub u32);
impl Point {
    pub fn new(x: f64, y: f64) -> Self {
        Self((x * SCALE).round() as u32, (y * SCALE).round() as u32)
    }
    pub fn xy(self) -> (f64, f64) {
        (self.0 as f64 / SCALE, self.1 as f64 / SCALE)
    }
    fn reflect(self) -> Self {
        Self(520_000_000u32.saturating_sub(self.0), self.1)
    }
    fn percent(self) -> [u8; 2] {
        let (x, y) = self.xy();
        [
            (x / 5.2).round() as u8,
            (100. - y / 3.3).abs().round() as u8,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Curve {
    pub tension: u8,
    pub steps: u8,
    pub points: [Point; 5],
}
impl Default for Curve {
    fn default() -> Self {
        Self {
            tension: 11,
            steps: 15,
            points: [(0., 330.), (0., 0.), (260., 0.), (520., 0.), (520., 330.)]
                .map(|(x, y)| Point::new(x, y)),
        }
    }
}
impl Curve {
    /// Keep both quadratics monotone on the angular axis and their common
    /// point at peak tension as the editor moves a handle through a neighbor.
    pub fn drag(&mut self, i: usize, x: f64, y: f64) {
        let p = &mut self.points;
        match i {
            1 | 3 => {
                p[i] = Point::new(
                    x.clamp(if i == 1 { 0. } else { 5.2 }, 514.8),
                    y.clamp(3.3, 316.8),
                );
                if i == 1 {
                    p[2].0 = p[2].0.max(p[i].0);
                    p[3].0 = p[3].0.max(p[i].0);
                } else {
                    p[2].0 = p[2].0.min(p[i].0);
                    p[1].0 = p[1].0.min(p[i].0);
                }
                p[2].1 = p[2].1.min(p[i].1);
            }
            2 => {
                p[2] = Point::new(x.clamp(5.2, 514.8), y.clamp(0., 313.5));
                p[1].0 = p[1].0.min(p[2].0);
                p[3].0 = p[3].0.max(p[2].0);
                p[1].1 = p[1].1.max(p[2].1);
                p[3].1 = p[3].1.max(p[2].1);
            }
            _ => {}
        }
    }
    pub fn reflected(self) -> Self {
        let mut points = self.points.map(Point::reflect);
        points.reverse();
        Self { points, ..self }
    }
    fn valid(self) -> bool {
        self.tension <= 100
            && (8..=96).contains(&self.steps)
            && self.points[0] == Point::new(0., 330.)
            && self.points[4] == Point::new(520., 330.)
            && self
                .points
                .iter()
                .all(|p| p.0 <= 520_000_000 && p.1 <= 330_000_000)
            && self.points.windows(2).all(|s| s[0].0 <= s[1].0)
            && self.points[2].1 <= self.points[1].1.min(self.points[3].1)
            && (1..100).contains(&self.points[2].percent()[0])
    }
    fn parse(v: &Value) -> Option<Self> {
        let mut points = [Point(0, 0); 5];
        for (slot, key) in points.iter_mut().zip(POINTS) {
            let coord = &v["coordinates"][key];
            let (x, y) = (coord["x"].as_f64()?, coord["y"].as_f64()?);
            if !(0.0..=520.).contains(&x) || !(0.0..=330.).contains(&y) {
                return None;
            }
            *slot = Point::new(x, y);
        }
        let curve = Self {
            tension: v["scrollTension"].as_u64()?.try_into().ok()?,
            steps: v["scrollSteps"].as_u64()?.try_into().ok()?,
            points,
        };
        curve.valid().then_some(curve)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wheel {
    pub order: [u8; 6],
    pub enabled: [bool; 6],
    pub active: u8,
    pub linked: bool,
    pub curves: [Curve; 2],
    pub apps: Vec<String>,
    // Import metadata only. It cannot opt into a Windows-wide setting.
    #[serde(default)]
    pub high_resolution_preference: bool,
}
impl Default for Wheel {
    fn default() -> Self {
        Self {
            order: [0, 1, 2, 3, 4, 5],
            enabled: [true, true, true, true, true, false],
            active: 0,
            linked: true,
            curves: [Curve::default(); 2],
            apps: vec![],
            high_resolution_preference: false,
        }
    }
}
impl Wheel {
    pub fn valid(&self) -> bool {
        let mut order = self.order;
        order.sort_unstable();
        order == [0, 1, 2, 3, 4, 5]
            && self.enabled.get(self.active as usize) == Some(&true)
            && self.curves.iter().all(|c| c.valid())
            && self.apps.len() <= 256
            && self.apps.iter().all(|v| !v.is_empty() && v.len() <= 512)
    }
    pub fn set_enabled(&mut self, id: u8, on: bool) {
        if self.active == id && !on {
            let Some(next) = self
                .order
                .into_iter()
                .find(|&i| i != id && self.enabled[i as usize])
            else {
                return;
            };
            self.active = next;
        }
        self.enabled[id as usize] = on;
    }
    pub fn name(&self) -> &'static str {
        NAMES[self.active as usize]
    }
}

pub fn key() -> String {
    preference_key("Scrolling", "Scroll Wheel Stages", "Stages")
}
pub fn option(label: &str) -> String {
    preference_key("Scrolling", "Scroll Options", label)
}
pub fn import(scroll: &Value) -> Option<Preference> {
    let id = |v: &Value| -> Option<u8> {
        let s = v.as_str()?;
        IDS.iter().position(|&k| s == k).map(|n| n as u8)
    };
    let mut w = Wheel {
        active: id(&scroll["activeStage"])?,
        high_resolution_preference: scroll["isHighResolutionScrolling"] == true,
        ..Default::default()
    };
    let rows = scroll["scrollWheelStages"].as_array()?;
    if rows.len() != 6 {
        return None;
    }
    for (slot, row) in w.order.iter_mut().zip(rows) {
        let stage = id(&row["id"])?;
        *slot = stage;
        w.enabled[stage as usize] = row["isActive"].as_bool()?;
        if stage == CUSTOM
            && (w.enabled[5]
                || row.get("upDirection").is_some()
                || row.get("downDirection").is_some())
        {
            w.linked = row["isLinkedCurves"].as_bool()?;
            w.curves = [
                Curve::parse(&row["upDirection"])?,
                Curve::parse(&row["downDirection"])?,
            ];
        }
    }
    if let Some(apps) = scroll["browsingModeApplicationList"].as_array() {
        for app in apps {
            if let Some(name) = app["path"]
                .as_str()
                .and_then(|path| path.rsplit(['\\', '/']).next())
                .filter(|s| !s.is_empty())
                && !w.apps.iter().any(|s| s.eq_ignore_ascii_case(name))
            {
                w.apps.push(name.into());
            }
        }
    }
    w.valid().then(|| Preference::Wheel(Box::new(w)))
}

/// Haptic wheel settings require the USB or receiver connection.
pub fn supports_haptics(pid: u16) -> bool {
    matches!(pid, crate::model::NAGA_V2 | 0xa8)
}

/// Status uses different values from the view indices. Unknown and 7-key
/// responses must not become a 6-button check mark.
pub fn plate(l: &mut Link) -> Result<u8> {
    ensure!(
        matches!(
            l.pid,
            0x67 | 0x8f | 0x90 | 0xa7 | 0xa8 | WIRED | DONGLE | DOCK
        ),
        "Unsupported side plate"
    );
    let bytes = l.get(0, 0x39, 1, &[])?;
    match bytes.as_slice() {
        [0] => Ok(0),
        [1] => Ok(2),
        [2] if l.pid == 0x67 => Ok(7),
        [4] if l.pid != 0x67 => Ok(6),
        [3] => Ok(12),
        _ => None.context("Unrecognized side plate"),
    }
}

#[cfg(test)]
mod tests;
