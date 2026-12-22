//! Shared stereo routing and speaker alignment. The audio callbacks only
//! transfer bounded blocks. No files, endpoint queries or UI locks here.
use super::*;
use crossbeam_queue::ArrayQueue;
use std::{
    collections::VecDeque,
    f32::consts::{FRAC_1_SQRT_2, TAU},
};
pub(super) mod console;
mod headphones;
mod voice;
type Pair = [f32; 2];
#[derive(Default, Clone, Copy)]
pub(super) struct Frame {
    pub(super) front: Pair,
    rear: Pair,
    // Canonical order is FL, FR, FC, LFE, BL, BR, SL, SR.
    surround: [f32; 8],
}
pub(super) fn clean(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-1., 1.) } else { 0. }
}
impl Frame {
    fn from(n: usize, read: impl Fn(usize) -> f32) -> Self {
        let s = |i| clean(read(i));
        let pair = |i| [s(i), s(i + 1)];
        let front = if n == 1 { [s(0); 2] } else { pair(0) };
        let rear = match n {
            4 => pair(2),
            6 => pair(4),
            8 => [(s(4) + s(6)) * 0.5, (s(5) + s(7)) * 0.5],
            _ => {
                let side = (front[0] - front[1]) * 0.5;
                [side, -side]
            }
        };
        let [l, r] = front;
        let surround = match n {
            4 => [l, r, 0., 0., s(2), s(3), 0., 0.],
            6 => [l, r, s(2), s(3), s(4), s(5), 0., 0.],
            8 => std::array::from_fn(s),
            _ => [l, r, 0., 0., 0., 0., 0., 0.],
        };
        Self {
            front,
            rear,
            surround,
        }
    }
    fn channels(self, rear: bool, duplicate: bool) -> Pair {
        if rear && !duplicate {
            self.rear
        } else {
            self.front
        }
    }
}
#[derive(Clone)]
pub(super) struct Tap {
    // One callback produces samples while another consumes them. Sharing
    // a try_lock here used to drop whole audio blocks when the callbacks
    // overlapped, even with plenty of samples already queued.
    data: Arc<ArrayQueue<Frame>>,
    rate: u32,
}
impl Tap {
    pub fn new(rate: u32) -> Self {
        Self {
            rate,
            data: Arc::new(ArrayQueue::new((rate as usize / 4).max(2))),
        }
    }
    pub(super) fn latest(&self, buffer: &mut [Pair]) -> bool {
        // Read at most one snapshot, even if more samples keep arriving.
        let available = self.data.len();
        let count = buffer.len().min(available);
        for _ in count..available {
            self.data.pop();
        }
        let start = buffer.len() - count;
        for out in &mut buffer[start..] {
            let Some(sample) = self.data.pop() else {
                return false;
            };
            *out = sample.front;
        }
        count > 0
    }
    pub fn feed(&self, n: usize, channels: usize, read: impl Fn(usize) -> f32) {
        if channels == 0 {
            return;
        }
        for offset in (0..n / channels).map(|j| j * channels) {
            self.data
                .force_push(Frame::from(channels, |c| read(offset + c)));
        }
    }
}
pub(super) struct Input {
    tap: Tap,
    pos: f64,
    window: Option<(Frame, Frame)>,
    clock: f64,
}
impl Input {
    pub(super) fn new(tap: Tap) -> Self {
        Self {
            tap,
            pos: 0.,
            window: None,
            clock: 1.,
        }
    }
    pub(super) fn read(&mut self, out: &mut [Frame], rate: u32) {
        out.fill(Frame::default());
        let queue = &self.tap.data;
        let source = self.tap.rate;
        let target = f64::from(source) * 0.04;
        let mut queued = queue.len();
        if queued > source as usize / 6 {
            for _ in target as usize..queued {
                queue.pop();
            }
            self.window = None;
            queued = queue.len();
            self.pos = 0.;
        }
        if rate == 0 || source == 0 || (self.window.is_none() && (queued as f64) < target) {
            return;
        }
        let (mut a, mut b) = match self.window.take() {
            Some(pair) => pair,
            None => match (queue.pop(), queue.pop()) {
                (Some(a), Some(b)) => (a, b),
                _ => return,
            },
        };
        // Two USB endpoints have independent clocks. Correct steady drift
        // gently and restart with silence on a real underrun.
        let drift = (queued as f64 - target) / target;
        self.clock += 0.012 * ((1. + drift * 0.008).clamp(0.995, 1.005) - self.clock);
        let inc = f64::from(source) / f64::from(rate) * self.clock;
        for stereo in out {
            while self.pos >= 1. {
                let Some(next) = queue.pop() else {
                    self.pos = 0.;
                    return;
                };
                self.pos -= 1.;
                (a, b) = (b, next);
            }
            let lerp = |x: f32, y: f32| x + (y - x) * self.pos as f32;
            *stereo = Frame {
                front: std::array::from_fn(|i| lerp(a.front[i], b.front[i])),
                rear: std::array::from_fn(|i| lerp(a.rear[i], b.rear[i])),
                surround: std::array::from_fn(|i| lerp(a.surround[i], b.surround[i])),
            };
            self.pos += inc;
        }
        self.window = Some((a, b));
    }
}

// RBJ Audio EQ Cookbook low/high shelves, and a one-octave mid bell.
#[derive(Default, Clone, Copy)]
struct Band {
    b: [f32; 3],
    a: Pair,
    z: [Pair; 2],
}
impl Band {
    fn new(index: usize, db: i8, rate: u32) -> Self {
        let a = 10_f32.powf(f32::from(db) / 40.);
        let (s, c) = (TAU * [250., 1200., 5000.][index] / rate as f32).sin_cos();
        let alpha = s * FRAC_1_SQRT_2;
        let r = 2. * a.sqrt() * alpha;
        let p = a + 1.;
        let q = a - 1.;
        let [b0, b1, b2, a0, a1, a2] = match index {
            0 => [
                a * (p - q * c + r),
                2. * a * (q - p * c),
                a * (p - q * c - r),
                p + q * c + r,
                -2. * (q + p * c),
                p + q * c - r,
            ],
            1 => [
                1. + alpha * a,
                -2. * c,
                1. - alpha * a,
                1. + alpha / a,
                -2. * c,
                1. - alpha / a,
            ],
            _ => [
                a * (p + q * c + r),
                -2. * a * (q + p * c),
                a * (p + q * c - r),
                p - q * c + r,
                2. * (q - p * c),
                p - q * c - r,
            ],
        };
        Self {
            b: [b0 / a0, b1 / a0, b2 / a0],
            a: [a1 / a0, a2 / a0],
            z: [[0.; 2]; 2],
        }
    }
    fn apply(&mut self, p: Pair) -> Pair {
        std::array::from_fn(|i| {
            let v = self.b[0] * p[i] + self.z[i][0];
            self.z[i][0] = self.b[1] * p[i] - self.a[0] * v + self.z[i][1];
            self.z[i][1] = self.b[2] * p[i] - self.a[1] * v;
            v
        })
    }
}

pub(super) struct Sink {
    shared: Shared,
    mode: Mode,
    rate: u32,
    rear: bool,
    input: Option<Input>,
    headphones: Option<Box<headphones::Renderer>>,
    mic: Option<Box<voice::Monitor>>,
    frames: u64,
    delay: VecDeque<Pair>,
    mix: Mix,
    bands: [Band; 3],
    gain: f32,
}
impl Sink {
    pub fn new(shared: Shared, mode: Mode, rate: u32, rear: bool, tap: Option<Tap>) -> Self {
        let mix = Mix::default();
        let mic = shared
            .mix
            .lock()
            .ok()
            .and_then(|m| m.mic)
            .map(|p| Box::new(voice::Monitor::new(rate, p)));
        let headphones = shared
            .mix
            .lock()
            .ok()
            .and_then(|m| m.headphones)
            .map(|p| Box::new(headphones::Renderer::new(rate, p)));
        Self {
            mode,
            rate,
            rear,
            shared,
            frames: 0,
            delay: VecDeque::with_capacity(rate as usize / 10 + 2),
            mix,
            bands: std::array::from_fn(|i| Band::new(i, 0, rate)),
            gain: 0.,
            input: tap.map(Input::new),
            headphones,
            mic,
        }
    }
    fn update(&mut self) {
        let Ok(model) = self.shared.mix.try_lock() else {
            return;
        };
        let side = usize::from(self.rear);
        for (i, b) in self.bands.iter_mut().enumerate() {
            if self.mix.eq[side][i] != model.eq[side][i] {
                *b = Band::new(i, model.eq[side][i], self.rate);
            }
        }
        if self.mix.delay != model.delay || model.mute != self.mix.mute {
            self.delay.clear();
            self.gain = 0.;
        }
        if model.headphones != self.mix.headphones
            && let (Some(p), Some(h)) = (model.headphones, &mut self.headphones)
        {
            h.update(p);
        }
        if model.mic != self.mix.mic
            && let (Some(p), Some(monitor)) = (model.mic, &mut self.mic)
        {
            monitor.update(p);
        }
        self.mix = *model;
    }
    fn demo(&self, frame: u64) -> Pair {
        let time = frame as f32 / self.rate as f32;
        let (period, span) = if self.mode == Mode::Align {
            (1., 0.055)
        } else {
            (4., 0.5)
        };
        let t = time % period;
        let n = t.floor() as usize;
        let pos = t.fract();
        if pos >= span || self.mode == Mode::Test && (n >= 2) != self.rear {
            return [0.; 2];
        }
        let freq = if self.mode == Mode::Align {
            850.
        } else {
            [440., 554., 659., 880.][n]
        };
        let level =
            (TAU * freq * pos).sin() * 0.045 * (pos * 100.).min(1.) * ((span - pos) * 45.).min(1.);
        std::array::from_fn(|c| {
            if self.mode == Mode::Align || c == n % 2 {
                level
            } else {
                0.
            }
        })
    }
}
impl Render for Sink {
    fn render(&mut self, samples: usize, n: usize, mut set: impl FnMut(usize, f32)) {
        self.update();
        let enabled = self.shared.opened.load(Ordering::Acquire) && !self.shared.stopped();
        if !enabled || n < 2 {
            for i in 0..samples {
                set(i, 0.)
            }
            return;
        }
        let delay = (if self.rear {
            self.mix.delay
        } else {
            -self.mix.delay
        })
        .max(0) as usize
            * self.rate as usize
            / 1000;
        let gain = if self.mix.mute {
            0.
        } else {
            f32::from(self.mix.master)
                * f32::from(if self.rear {
                    self.mix.rear
                } else {
                    self.mix.front
                })
                / 10000.
        };
        let mut peak = 0_f32;
        let mut buf = [Frame::default(); 256];
        for start in (0..samples / n).step_by(buf.len()) {
            let len = buf.len().min(samples / n - start);
            if let Some(input) = self.input.as_mut() {
                input.read(&mut buf[..len], self.rate);
            }
            if let Some(h) = &self.headphones {
                self.shared.playing.store(
                    h.channel(self.frames, self.mode).map_or(0, |c| 1 + c as u8),
                    Ordering::Relaxed,
                );
            }
            for (j, sample) in buf[..len].iter().enumerate() {
                let mut p = if let Some(mic) = &mut self.mic {
                    let v = mic.process(sample.front);
                    peak = peak.max(v[0].abs()).max(v[1].abs());
                    v
                } else if let Some(h) = &mut self.headphones {
                    h.stereo(*sample, self.frames, self.mode)
                } else if self.input.is_some() {
                    sample.channels(self.rear, self.mix.duplicate)
                } else {
                    self.demo(self.frames)
                };
                self.frames += 1;
                for b in &mut self.bands {
                    p = b.apply(p)
                }
                self.gain += (gain - self.gain) * 0.008;
                let v = if self.mix.mute {
                    [0.; 2]
                } else {
                    p.map(|v| clean(v * self.gain))
                };
                self.delay.push_back(v);
                let ready = if self.delay.len() > delay {
                    self.delay.pop_front().unwrap_or_default()
                } else {
                    [0.; 2]
                };
                for c in 0..n {
                    set((start + j) * n + c, ready.get(c).copied().unwrap_or(0.));
                }
            }
        }
        if self.mic.is_some() {
            self.shared
                .peak
                .fetch_max((100. * peak).round() as u8, Ordering::Relaxed);
        }
        for i in samples / n * n..samples {
            set(i, 0.)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_does_not_silence_buffered_audio() {
        let tap = Tap::new(48_000);
        tap.feed(3_000, 1, |_| 0.25);
        // Simulate a render callback interrupting capture in the middle of
        // feeding a block. No sleeps or assumptions about thread scheduling.
        tap.feed(256, 1, |i| {
            if i == 128 {
                let mut read = Input::new(tap.clone());
                let mut buffer = [Frame::default(); 256];
                read.read(&mut buffer, 48_000);
                assert!(buffer.iter().all(|f| f.front == [0.25; 2]));
            }
            0.125
        });
    }

    #[test]
    fn audio_windows_handle_drift_overflow_and_restart_after_an_underrun() {
        for rate in [44_100, 48_000, 96_000] {
            let tap = Tap::new(48_000);
            let mut read = Input::new(tap.clone());
            let mut buffer = [Frame::default(); 256];
            tap.feed(2_000, 1, |_| 0.25);
            for i in 0..120 {
                let n = (i + 1) * 256 * 48_000 / rate - i * 256 * 48_000 / rate;
                tap.feed(n, 1, |_| 0.25);
                read.read(&mut buffer, rate as u32);
                assert!(buffer.iter().all(|x| x.front == [0.25; 2]));
            }
            tap.feed(24_000, 1, |_| 0.375);
            assert_eq!(tap.data.len(), 12_000);
            read.read(&mut buffer, rate as u32);
            assert!(buffer.iter().all(|x| x.front == [0.375; 2]));
            for _ in 0..24 {
                read.read(&mut buffer, rate as u32);
            }
            assert!(buffer.iter().all(|x| x.front == [0.; 2]));
            tap.feed(2_000, 1, |_| -0.5);
            read.read(&mut buffer, rate as u32);
            assert!(buffer.iter().all(|x| x.front == [-0.5; 2]));
        }
    }

    #[test]
    fn spectrum_reads_a_bounded_snapshot_of_the_most_recent_frames() {
        let tap = Tap::new(48_000);
        let mut buffer = [[0.; 2]; 3];
        tap.feed(10, 1, |i| i as f32 / 16.);
        assert!(tap.latest(&mut buffer));
        assert_eq!(buffer, [[7. / 16.; 2], [0.5; 2], [9. / 16.; 2]]);
        assert!(!tap.latest(&mut buffer));
    }

    #[test]
    fn capture_layout_clamps_and_keeps_back_channels_separate() {
        let values = [1., -1., 0.3, f32::NAN, 0.2, 0.4, 0.6, 0.8];
        assert_eq!(Frame::from(6, |i| values[i]).rear, [0.2, 0.4]);
        assert_eq!(Frame::from(2, |i| values[i]).rear, [1., -1.]);
        assert_eq!(Frame::from(4, |i| values[i]).rear, [0.3, 0.]);
        assert_eq!(Frame::from(8, |i| values[i]).rear, [0.4, 0.6]);
    }
    #[test]
    fn shelf_reinforces_its_own_frequency_band_and_audio_cannot_overflow() {
        let mut eq = Band::new(0, 6, 48000);
        let mut v = [0.; 2];
        for _ in 0..4800 {
            v = eq.apply([0.25, 0.]);
        }
        assert!((v[0] - 0.499).abs() < 0.002);
        assert_eq!(v[1], 0.);
        for rate in [32000, 44100, 48000, 96000, 192000] {
            for i in 0..3 {
                for gain in [-6, 0, 6] {
                    let mut f = Band::new(i, gain, rate);
                    for j in 0..3000 {
                        let y = f.apply([if j == 0 { 0.8 } else { 0. }, 0.]);
                        assert!(y[0].is_finite() && y[0].abs() < 2.5)
                    }
                }
            }
        }
    }
}
