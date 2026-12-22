//! Headphone rendering using the diffuse-field MIT KEMAR measurements
//! by Bill Gardner and Keith Martin. See assets/audio/README.md.
use super::{Band, Frame, Mode, Pair, TAU, spatial::Plan};

const DATA: &[u8; 66 * 512] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/audio/kemar-diffuse.pcm"
));
const UPPER: [u16; 29] = [
    0, 6, 13, 19, 26, 32, 39, 45, 51, 58, 64, 71, 77, 84, 90, 96, 103, 109, 116, 122, 129, 135,
    141, 148, 154, 161, 167, 174, 180,
];

fn response(direction: usize, sample: usize, ear: usize) -> f32 {
    let offset = direction * 512 + 4 * sample + ear * 2;
    f32::from(i16::from_le_bytes([DATA[offset], DATA[offset + 1]])) / 32768.
}
struct Filter {
    kernel: Vec<Pair>,
    history: Vec<f32>,
    pos: usize,
    left: usize,
    angle: i16,
}
impl Filter {
    fn new(rate: u32) -> Self {
        let n = (rate as usize * 128).div_ceil(44100) + 1;
        Self {
            kernel: vec![[0.; 2]; n],
            history: vec![0.; 2 * n],
            pos: 0,
            left: 0,
            angle: i16::MAX,
        }
    }
    fn set(&mut self, rate: u32, angle: i16, overhead: bool) {
        if self.angle == angle {
            return;
        }
        self.angle = angle;
        // Interpolate the two closest measured azimuths and mirror the ears.
        let az = angle.unsigned_abs().min(180);
        let (a, b, t) = if overhead {
            let hi = UPPER.partition_point(|v| *v < az).max(1);
            (
                37 + hi - 1,
                37 + hi,
                f32::from(az - UPPER[hi - 1]) / f32::from(UPPER[hi] - UPPER[hi - 1]),
            )
        } else {
            (
                usize::from(az / 5),
                usize::from((az / 5 + 1).min(36)),
                f32::from(az % 5) / 5.,
            )
        };
        self.kernel.fill([0.; 2]);
        for j in 0..128 {
            let offset = j as f32 * rate as f32 / 44100.;
            let i = offset as usize;
            let frac = offset.fract();
            for ear in 0..2 {
                let side = ear ^ usize::from(angle < 0);
                let value = response(a, j, side) * (1. - t) + response(b, j, side) * t;
                self.kernel[i][ear] += value * (1. - frac);
                self.kernel[i + 1][ear] += value * frac;
            }
        }
    }
    fn add(&mut self, input: f32, out: &mut Pair) {
        let n = self.kernel.len();
        if input != 0. {
            self.left = n;
        }
        if self.left == 0 {
            return;
        }
        self.left -= 1;
        self.pos = if self.pos == 0 { n - 1 } else { self.pos - 1 };
        self.history[self.pos] = input;
        self.history[self.pos + n] = input;
        let mut v = [0.; 2];
        for (&sample, coeff) in self.history[self.pos..self.pos + n]
            .iter()
            .zip(&self.kernel)
        {
            v[0] += sample * coeff[0];
            v[1] += sample * coeff[1];
        }
        out[0] += v[0];
        out[1] += v[1];
    }
}
pub(super) struct Tone {
    band: Band,
    gain: f32,
}
impl Tone {
    pub(super) fn new() -> Self {
        Self {
            band: Band::default(),
            gain: 0.,
        }
    }
    pub(super) fn set(&mut self, rate: f32, hz: f32, db: f32, q: f32) {
        if self.gain == db {
            return;
        }
        self.gain = db;
        if db == 0. {
            return;
        }
        let (s, c) = (TAU * hz.min(rate * 0.46) / rate).sin_cos();
        let a = 10_f32.powf(db / 40.);
        let alpha = s / (2. * q);
        let norm = 1. + alpha / a;
        self.band = Band {
            b: [
                (1. + alpha * a) / norm,
                -2. * c / norm,
                (1. - alpha * a) / norm,
            ],
            a: [-2. * c / norm, (1. - alpha / a) / norm],
            z: [[0.; 2]; 2],
        };
    }
    pub(super) fn apply(&mut self, v: Pair) -> Pair {
        if self.gain == 0. {
            v
        } else {
            self.band.apply(v)
        }
    }
}
pub(super) struct Renderer {
    speakers: [Filter; 11],
    tone: [Tone; 12],
    plan: Plan,
    order: [usize; 11],
    envelope: f32,
    attack: f32,
    release: f32,
    noise: u32,
    rate: u32,
}
impl Renderer {
    pub fn new(rate: u32, p: Plan) -> Self {
        let mut r = Self {
            speakers: std::array::from_fn(|_| Filter::new(rate)),
            tone: std::array::from_fn(|_| Tone::new()),
            plan: p,
            order: p.order(),
            envelope: 0.25,
            attack: 1. - (-1. / (rate as f32 * 0.006)).exp(),
            release: 1. - (-1. / (rate as f32 * 0.45)).exp(),
            noise: 75,
            rate,
        };
        r.update(p);
        r
    }
    pub fn update(&mut self, p: Plan) {
        self.order = p.order();
        self.plan = p;
        for (i, s) in self.speakers.iter_mut().enumerate() {
            s.set(self.rate, p.angles[i], i >= 7);
        }
        let rate = self.rate as f32;
        for (i, hz) in [
            31., 63., 125., 250., 500., 1000., 2000., 4000., 8000., 16000.,
        ]
        .into_iter()
        .enumerate()
        {
            self.tone[i].set(rate, hz, f32::from(p.eq[i]), 1.4);
        }
        self.tone[10].set(rate, 90., 0.08 * f32::from(p.bass), 0.7);
        self.tone[11].set(rate, 2400., 0.06 * f32::from(p.voice), 0.8);
    }
    pub fn channel(&self, frame: u64, mode: Mode) -> Option<usize> {
        if let Mode::Audition { height, channel } = mode {
            let n = (frame / u64::from(self.rate)) as usize;
            if let Some(index) = channel {
                return (n == 0).then_some(usize::from(index));
            }
            self.order
                .iter()
                .copied()
                .filter(|&i| height || i < 7)
                .nth(n)
        } else {
            None
        }
    }
    fn test_sound(&mut self, frame: u64) -> f32 {
        let local = (frame % u64::from(self.rate)) as f32 / self.rate as f32;
        if local > 0.74 {
            return 0.;
        }
        // A quiet, gently gated broadband pulse makes ear-to-ear timing and
        // the pinna's frequency response audible even at low volume.
        self.noise = self.noise.wrapping_mul(1664525).wrapping_add(1013904223);
        let noise = self.noise as i32 as f32 / i32::MAX as f32;
        let note = (TAU * (410. + local * 750.) * local).sin();
        (noise * 0.044 + note * 0.022) * (local * 30.).min(1.) * ((0.74 - local) * 12.).min(1.)
    }

    pub fn stereo(&mut self, input: Frame, frame: u64, mode: Mode) -> Pair {
        let mut x = [0.; 11];
        let test = matches!(mode, Mode::Audition { .. });
        if test {
            if let Some(i) = self.channel(frame, mode) {
                x[i] = self.test_sound(frame);
            }
        } else {
            let [fl, fr, fc, _, bl, br, sl, sr] = input.surround;
            x[..7].copy_from_slice(&[fc, fr, sr, br, bl, sl, fl]);
        }
        let low = if !test { input.surround[3] * 0.32 } else { 0. };
        let mut y = [low; 2];
        if self.plan.enabled {
            for (s, sample) in self.speakers.iter_mut().zip(x) {
                s.add(sample, &mut y);
            }
            let dist = f32::from(self.plan.distance) * 0.01;
            let width = if self.plan.competitive {
                1.18
            } else {
                1. - dist * 0.18
            };
            let centre = (y[0] + y[1]) * 0.5;
            let level = 0.54 - dist * 0.16;
            y = y.map(|v| (centre + (v - centre) * width) * level);
        } else {
            y[0] += (x[6] + (x[0] + x[4] + x[5] + x[9] + x[10]) * 0.707) * 0.6;
            y[1] += (x[1] + (x[0] + x[2] + x[3] + x[7] + x[8]) * 0.707) * 0.6;
        }
        for band in &mut self.tone {
            y = band.apply(y);
        }
        if self.plan.normalize > 0 {
            let peak = y[0].abs().max(y[1].abs());
            self.envelope += (peak - self.envelope)
                * if peak > self.envelope {
                    self.attack
                } else {
                    self.release
                };
            let level = (0.22 / self.envelope.max(0.005)).sqrt().clamp(0.15, 2.);
            let gain = 1. + (level - 1.) * f32::from(self.plan.normalize) * 0.01;
            for sample in &mut y {
                *sample *= gain;
            }
        }
        if test {
            y.map(|z| z.clamp(-0.08, 0.08))
        } else {
            y
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ears_mirror_and_rear_positions_have_separate_responses() {
        for rate in [32000, 44100, 48000, 96000, 192000] {
            for upper in [false, true] {
                let mut f = Filter::new(rate);
                f.set(rate, 90, upper);
                let h = f.kernel.clone();
                let level = |ear: usize| h.iter().map(|row| row[ear].powi(2)).sum::<f32>();
                assert!(level(1) > level(0) * 2.);
                f.set(rate, -90, upper);
                assert!(
                    h.iter()
                        .zip(&f.kernel)
                        .all(|(x, y)| x[0] == y[1] && x[1] == y[0])
                );
                f.set(rate, 145, upper);
                let back = f.kernel.clone();
                f.set(rate, 35, upper);
                assert_ne!(back, f.kernel);
                for angle in -180..=180 {
                    f.set(rate, angle, upper);
                }
            }
        }
    }
    #[test]
    fn surround_voice_locations_stay_bounded_and_feedback_follows_the_audition() {
        let mut p = Plan {
            normalize: 100,
            eq: [12; 10],
            bass: 100,
            voice: 100,
            ..Default::default()
        };
        p.angles[0] = -15;
        let mut r = Renderer::new(48000, p);
        let mode = Mode::Audition {
            height: true,
            channel: None,
        };
        let order = p.order();
        assert_eq!(order[0], 1);
        for (i, &n) in order.iter().enumerate() {
            let start = i as u64 * 48000;
            assert_eq!(r.channel(start, mode), Some(n));
            let mut max = 0f32;
            for t in start..start + 1024 {
                for out in r.stereo(Frame::default(), t, mode) {
                    max = max.max(out.abs());
                    assert!(out.is_finite() && out.abs() <= 0.08);
                }
            }
            assert!(max > 0.001);
        }
        assert!(r.channel(11 * 48000, mode).is_none());
        assert!(r.channel(0, Mode::Live).is_none());
    }
    #[test]
    fn seven_channel_monitor_does_not_drop_the_centre_or_low_frequency_channel() {
        for channel in 0..8 {
            let mut r = Renderer::new(48000, Plan::default());
            let mut power = 0.;
            for i in 0..256 {
                let a = Frame::from(8, |c| if c == channel && i == 0 { 0.5 } else { 0. });
                let v = r.stereo(a, i, Mode::Live);
                power += v.iter().map(|x| x * x).sum::<f32>();
            }
            assert!(power > 0.001);
        }
    }
}
