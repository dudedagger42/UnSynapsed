//! Five handles, a shape-preserving cubic interpolant and the 250 sensor
//! multipliers. Keep all interpolation in f64 until the final device format.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

const UNIT: f64 = 1_000_000.0;
const PRESETS: [[[u16; 2]; 5]; 3] = [
    [[0, 100], [20, 110], [40, 120], [70, 135], [100, 150]],
    [[0, 100], [11, 145], [20, 150], [35, 150], [100, 150]],
    [[0, 100], [9, 100], [21, 150], [24, 150], [100, 150]],
];

/// Fixed-point coordinates keep local profiles comparable and reject NaN.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Points([[u32; 2]; 5]);

impl Points {
    pub fn preset(mode: u8) -> Self {
        Self(
            PRESETS[usize::from(mode.min(2))]
                .map(|[x, y]| [u32::from(x) * 1_000_000, u32::from(y) * 10_000]),
        )
    }
    pub fn new(handles: [[f64; 2]; 5]) -> Result<Self> {
        ensure!(
            handles.iter().flatten().all(|n| n.is_finite() && *n >= 0.),
            "Invalid sensitivity point"
        );
        let result = Self(handles.map(|p| p.map(|v| (v * UNIT).round() as u32)));
        result.validate()?;
        Ok(result)
    }
    pub fn handles(self) -> [[f64; 2]; 5] {
        self.0.map(|p| p.map(|x| f64::from(x) / UNIT))
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.0[0][0] == 0
                && self
                    .0
                    .iter()
                    .all(|p| p[0] <= 280_000_000 && (100_000..=6_000_000).contains(&p[1]))
                && self.0.windows(2).all(|p| p[1][0] >= p[0][0] + 2_000_000),
            "Check sensitivity points. Start at zero and leave at least 2 IPS between points."
        );
        Ok(())
    }
    pub fn interpolator(self) -> impl Fn(f64) -> f64 {
        let p = self.handles();
        let width: [_; 4] = std::array::from_fn(|i| p[i + 1][0] - p[i][0]);
        let slope: [_; 4] = std::array::from_fn(|i| (p[i + 1][1] - p[i][1]) / width[i]);
        let edge = |i: usize, j: usize| {
            let (h, k, a, b) = (width[i], width[j], slope[i], slope[j]);
            let m = ((2. * h + k) * a - h * b) / (h + k);
            if a == 0. || m.signum() != a.signum() {
                0.
            } else if a.signum() != b.signum() && m.abs() > 3. * a.abs() {
                3. * a
            } else {
                m
            }
        };
        let mut d = [edge(0, 1), 0., 0., 0., edge(3, 2)];
        for i in 1..4 {
            let (a, b) = (slope[i - 1], slope[i]);
            if a * b > 0. {
                let l = 2. * width[i] + width[i - 1];
                let r = width[i] + 2. * width[i - 1];
                d[i] = (l + r) / (l / a + r / b);
            }
        }
        move |x| {
            let x = x.clamp(0., p[4][0]);
            let i = p[1..4].partition_point(|h| h[0] <= x);
            let z = x - p[i][0];
            let h = width[i];
            let delta = p[i + 1][1] - p[i][1];
            let c = (3. * delta / h - 2. * d[i] - d[i + 1]) / h;
            let b = (-2. * delta / h + d[i] + d[i + 1]) / (h * h);
            p[i][1] + z * (d[i] + z * (c + z * b))
        }
    }
    pub(super) fn samples(self) -> Result<[u8; 1000]> {
        self.validate()?;
        let f = self.interpolator();
        let xmax = self.handles()[4][0];
        let mut output = [0; 1000];
        // The editor takes the first of 1000 positions that rounds into
        // each integer speed bin. Hold the last sample past the last bin.
        let mut sample = 0;
        let mut y = 0.1;
        for (bin, bytes) in output.chunks_exact_mut(4).enumerate() {
            while sample < 1000 {
                let x = f64::from(sample) * xmax / 999.;
                if x.round() as usize > bin {
                    y = f(x).max(0.1);
                    break;
                }
                sample += 1;
            }
            bytes.copy_from_slice(&(y as f32).to_le_bytes());
        }
        Ok(output)
    }
}
