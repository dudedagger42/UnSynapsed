//! Stereo mic and line-in processing for the software Audio Mixer.
//! Each destination owns its own delay history. No locks, allocation or
//! device access on the render path. Muting invalidates every delayed sample.
use super::super::broadcast::console::fx::{Effects, HZ, LINE, MIC};
use super::{Pair, TAU, clean, headphones::Tone};

struct Delay {
    data: Box<[Pair]>,
    at: usize,
    filled: usize,
}
impl Delay {
    fn new(length: usize) -> Self {
        Self {
            data: vec![[0.; 2]; length + 3].into_boxed_slice(),
            at: 0,
            filled: 0,
        }
    }
    fn clear(&mut self) {
        self.filled = 0;
    }
    fn push(&mut self, sample: Pair) {
        self.data[self.at] = sample;
        self.at = (self.at + 1) % self.data.len();
        self.filled = (self.filled + 1).min(self.data.len());
    }
    fn get(&self, back: usize) -> Pair {
        if back > self.filled || back == 0 {
            return [0.; 2];
        }
        self.data[(self.at + self.data.len() - back) % self.data.len()]
    }
    fn interpolate(&self, delay: f32) -> Pair {
        let back = delay as usize;
        let t = delay - back as f32;
        let a = self.get(back);
        let b = self.get(back + 1);
        std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
    }
}

struct Pitch {
    samples: Delay,
    phase: f32,
    step: f32,
    window: f32,
}
impl Pitch {
    fn new(rate: usize) -> Self {
        let window = (rate / 32).max(32);
        Self {
            samples: Delay::new(window + 2),
            phase: 0.,
            step: 0.,
            window: window as f32,
        }
    }
    fn configure(&mut self, semitones: i8) {
        self.step = (1. - 2f32.powf(f32::from(semitones) / 12.)) / self.window;
        self.phase = 0.;
        self.samples.clear();
    }
    // Two fractional delay heads half a window apart. Cross-fade each
    // head through zero while its read cursor wraps to the next grain.
    fn process(&mut self, input: Pair) -> Pair {
        if self.step == 0. {
            return input;
        }
        self.samples.push(input);
        let p = self.phase;
        let a = self.samples.interpolate(1. + self.window * p);
        let b = self
            .samples
            .interpolate(1. + self.window * ((p + 0.5) % 1.));
        let t = 0.5 - 0.5 * (TAU * p).cos();
        self.phase = (p + self.step).rem_euclid(1.);
        std::array::from_fn(|i| b[i] + (a[i] - b[i]) * t)
    }
}

struct Room {
    tail: Delay,
    echo: Delay,
    left: usize,
    right: usize,
    reflect: f32,
    gain: f32,
    when: usize,
}
impl Room {
    fn new(rate: usize) -> Self {
        Self {
            tail: Delay::new(rate / 5),
            echo: Delay::new(rate / 2),
            left: 0,
            right: 0,
            reflect: 0.,
            gain: 0.,
            when: 0,
        }
    }
    fn clear(&mut self) {
        self.tail.clear();
        self.echo.clear();
    }
    fn configure(&mut self, e: Effects, rate: f32) {
        self.clear();
        let r = e.room;
        self.when = (rate * f32::from(r.delay) / 1000.).round() as usize;
        self.gain = f32::from(r.gain) / 100.;
        let size = f32::from(r.size) / 100.;
        let seconds = 0.02 + size * 0.08;
        self.left = (rate * seconds) as usize;
        self.right = (rate * (seconds * 1.13 + 0.002)) as usize;
        self.reflect = 0.001f32.powf(seconds / (f32::from(r.decay) * 0.1));
    }
    fn process(&mut self, input: Pair) -> Pair {
        let echo = self.echo.get(self.when);
        self.echo.push(input);
        let a = self.tail.get(self.left)[0];
        let b = self.tail.get(self.right)[1];
        let mix = self.reflect * std::f32::consts::FRAC_1_SQRT_2;
        self.tail.push([
            clean(input[0] + mix * (a + b)),
            clean(input[1] + mix * (a - b)),
        ]);
        [
            input[0] + self.gain * echo[0] + 0.32 * a,
            input[1] + self.gain * echo[1] + 0.32 * b,
        ]
    }
}

#[derive(Default)]
struct Dynamics {
    detector: f32,
    decay: f32,
    gate: [f32; 2],
    compression: [f32; 2],
    open: f32,
    lift: f32,
}
impl Dynamics {
    fn configure(&mut self, e: Effects, rate: f32) {
        let factor = |ms: u8| 1. - (-1000. / (rate * f32::from(ms))).exp();
        self.gate = [factor(e.gate.attack), factor(e.gate.release)];
        self.compression = [factor(e.compressor.attack), factor(e.compressor.release)];
        self.decay = 1. - factor(18);
        self.reset();
    }
    fn reset(&mut self) {
        self.detector = 0.;
        self.open = 0.;
        self.lift = 0.;
    }
    fn process(&mut self, e: Effects, input: Pair) -> Pair {
        if !e.gate.enabled && !e.compressor.enabled {
            return input;
        }
        self.detector = (self.detector * self.decay)
            .max(input[0].abs())
            .max(input[1].abs());
        let level = 20. * self.detector.max(1e-7).log10();
        let mut db = 0.;
        if e.gate.enabled {
            let high = level >= f32::from(e.gate.threshold);
            self.open += (f32::from(high) - self.open) * self.gate[usize::from(!high)];
            db += (1. - self.open) * f32::from(e.gate.attenuation);
        }
        let c = e.compressor;
        if c.enabled {
            let d = level - f32::from(c.threshold);
            let knee = f32::from(c.knee);
            let over = if 2. * d.abs() >= knee {
                d.max(0.)
            } else {
                (d + knee / 2.).powi(2) / (2. * knee)
            };
            let wanted = over * (1. / f32::from(c.ratio) - 1.);
            self.lift += (wanted - self.lift) * self.compression[usize::from(wanted > self.lift)];
            db += self.lift + f32::from(c.makeup);
        }
        let gain = 10f32.powf(db / 20.);
        input.map(|s| s * gain)
    }
}

pub(in super::super) struct Processor {
    rate: f32,
    settings: Effects,
    pitch: [Pitch; 2],
    room: Room,
    eq: [Tone; 10],
    dynamics: Dynamics,
    mic_running: bool,
    line_running: bool,
    beep: f32,
}
impl Processor {
    pub fn new(rate: u32) -> Self {
        let rate = rate.clamp(8000, 384000) as usize;
        Self {
            rate: rate as f32,
            settings: Effects::default(),
            pitch: std::array::from_fn(|_| Pitch::new(rate)),
            room: Room::new(rate),
            eq: std::array::from_fn(|_| Tone::new()),
            dynamics: Dynamics::default(),
            mic_running: false,
            line_running: false,
            beep: 0.,
        }
    }
    pub fn configure(&mut self, next: Effects) {
        if next != self.settings {
            self.mic_running = false;
            self.line_running = false;
            self.settings = next;
        }
    }
    fn mic_start(&mut self) {
        let e = self.settings;
        self.dynamics.configure(e, self.rate);
        self.eq = std::array::from_fn(|i| {
            let mut band = Tone::new();
            band.set(self.rate, f32::from(HZ[i]), f32::from(e.eq[i]), 1.41);
            band
        });
        self.pitch[0].configure(if e.voice {
            [8, -8, -4, 4][e.preset as usize]
        } else {
            0
        });
        self.room.configure(e, self.rate);
        self.mic_running = true;
    }
    pub fn process(&mut self, i: usize, mut frame: Pair, muted: bool, bleep: bool) -> Pair {
        let e = self.settings;
        if i == MIC {
            if muted || bleep {
                self.mic_running = false;
                if muted {
                    return [0.; 2];
                }
                self.beep = (self.beep + 1000. / self.rate).fract();
                return [(self.beep * TAU).sin() * 0.18; 2];
            }
            if !self.mic_running {
                self.mic_start()
            }
            if e.eq != [0; 10] {
                for band in &mut self.eq {
                    frame = band.apply(frame);
                }
            }
            frame = self.dynamics.process(e, frame);
            frame = self.pitch[0].process(frame);
            if e.reverb {
                frame = self.room.process(frame);
            }
        } else if i == LINE {
            if muted {
                self.line_running = false;
                return [0.; 2];
            }
            if !self.line_running {
                self.pitch[1].configure(if e.shift { e.semitones } else { 0 });
                self.line_running = true;
            }
            if e.fade {
                let center = (frame[0] + frame[1]) * 0.005 * f32::from(e.reduction);
                frame = frame.map(|s| s - center);
            }
            frame = self.pitch[1].process(frame);
        }
        frame.map(clean)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn energy(processor: &mut Processor, i: usize, hz: f32) -> f32 {
        let mut power = 0.;
        for j in 0..12000 {
            let x = processor.process(
                i,
                [(TAU * hz * j as f32 / 48000.).sin() * 0.05; 2],
                false,
                false,
            );
            if j > 4800 {
                power += x[0] * x[0];
            }
        }
        power
    }

    #[test]
    fn desktop_tone_controls_are_limited_to_the_selected_input() {
        let mut p = Processor::new(48000);
        let nominal = energy(&mut p, MIC, 1000.);
        let mut fx = Effects::default();
        fx.eq[5] = 6;
        p.configure(fx);
        assert!((energy(&mut p, MIC, 1000.) / nominal - 4.).abs() < 0.08);
        assert!((energy(&mut p, LINE, 1000.) / nominal - 1.).abs() < 0.01);
        fx.fade = true;
        fx.reduction = 100;
        p.configure(fx);
        assert_eq!(p.process(LINE, [0.5; 2], false, false), [0.; 2]);
        assert_eq!(p.process(LINE, [0.4, -0.4], false, false), [0.4, -0.4]);
        assert_eq!(p.process(3, [0.4; 2], false, true), [0.4; 2]);
        let beep = p.process(MIC, [0.; 2], false, true);
        assert!(beep[0] > 0. && beep[0] == beep[1]);
        assert_eq!(p.process(MIC, [0.5; 2], true, true), [0.; 2]);
    }
    #[test]
    fn processing_correctly_gates_and_compresses_the_mic() {
        let mut p = Processor::new(48000);
        let nominal = energy(&mut p, MIC, 380.);
        let mut fx = Effects::default();
        fx.gate.enabled = true;
        p.configure(fx);
        assert!(energy(&mut p, MIC, 380.) < 0.02 * nominal);
        fx.gate.enabled = false;
        fx.compressor.enabled = true;
        fx.compressor.threshold = -38;
        fx.compressor.ratio = 10;
        fx.compressor.knee = 0;
        fx.compressor.makeup = 0;
        p.configure(fx);
        assert!(energy(&mut p, MIC, 380.) < 0.16 * nominal);
        assert!((energy(&mut p, 3, 380.) - nominal).abs() < 0.01);
    }
    #[test]
    fn line_pitch_moves_both_directions_and_leaves_other_sources_intact() {
        for (n, hz) in [(12, 880), (-12, 220)] {
            let mut p = Processor::new(48000);
            p.configure(Effects {
                shift: true,
                semitones: n,
                ..Default::default()
            });
            let (mut previous, mut edges) = (0., 0i32);
            for i in 0..52800 {
                let x = [(TAU * 440. * i as f32 / 48000.).sin() * 0.35; 2];
                let out = p.process(LINE, x, false, false)[0];
                if i >= 4800 && previous < 0. && out >= 0. {
                    edges += 1;
                }
                previous = out;
                assert_eq!(p.process(MIC, x, false, false), x);
            }
            assert!((hz - edges).abs() < 40, "measured {edges}");
        }
    }
    #[test]
    fn muted_echo_and_pitch_history_never_leak_on_reopen() {
        let mut p = Processor::new(48000);
        p.configure(Effects {
            voice: true,
            reverb: true,
            shift: true,
            semitones: 10,
            ..Default::default()
        });
        for input in [LINE, MIC] {
            for _ in 0..12000 {
                p.process(input, [0.2; 2], false, false);
            }
            assert_eq!(p.process(input, [0.4; 2], true, false), [0.; 2]);
            for _ in 0..28000 {
                assert_eq!(p.process(input, [0.; 2], false, false), [0.; 2]);
            }
        }
    }
}
