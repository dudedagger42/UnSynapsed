//! Sampling and validation stay on the USB worker. UI input can advance
//! the guide but never supplies calibration bytes, coordinates or timers.
use super::{protocol::Values, *};

#[derive(Default)]
struct Stick {
    centres: [[u16; 2]; 4],
    reached: bool,
    extremes: [[u16; 2]; 2],
}
struct Trigger {
    rest: u16,
    pressed: u16,
    previous: Option<(u16, Instant)>,
    stable: u8,
    since: Option<Instant>,
}
enum Motion {
    Stick(Stick),
    Trigger(Trigger),
}

pub(super) struct Progress {
    motion: Motion,
    result: Option<Values>,
}
impl Progress {
    pub(super) fn begin(spec: Spec, part: Part, raw: Raw) -> Result<Self> {
        let motion = if part.trigger() {
            let rest = raw.0[part.axis()];
            ensure!(
                rest > spec.limits(part).1 && rest <= spec.full,
                "Unlock the trigger stops, release the trigger and try again."
            );
            Motion::Trigger(Trigger {
                rest,
                pressed: 0,
                previous: None,
                stable: 0,
                since: None,
            })
        } else {
            Motion::Stick(Stick {
                extremes: [[spec.full, 0]; 2],
                ..Default::default()
            })
        };
        Ok(Self {
            motion,
            result: None,
        })
    }
    pub(super) fn result(&self) -> Option<Values> {
        self.result
    }

    /// True requests the final five-sample trigger measurement for this step.
    pub(super) fn observe(
        &mut self,
        spec: Spec,
        part: Part,
        raw: Raw,
        now: Instant,
        advance: bool,
        state: &mut State,
    ) -> Result<bool> {
        if part.trigger() && self.result.is_some() {
            return Ok(false);
        }
        let i = part.axis();
        match &mut self.motion {
            Motion::Stick(s) => {
                self.result = s.observe(spec, [raw.0[i], raw.0[i + 1]], advance, state)?;
                Ok(false)
            }
            Motion::Trigger(t) => t.observe(spec, raw.0[i], now, state),
        }
    }

    pub(super) fn trigger_mean(
        &mut self,
        spec: Spec,
        part: Part,
        samples: [u16; 5],
        state: &mut State,
    ) -> Result<()> {
        let Motion::Trigger(t) = &mut self.motion else {
            anyhow::bail!("Select a trigger")
        };
        ensure!(
            samples
                .iter()
                .all(|&v| v <= spec.full && t.in_zone(v, state.step)),
            "The trigger moved during the reading. Try again."
        );
        let avg = (samples.into_iter().sum::<u16>() + 2) / 5;
        if state.step == 0 {
            t.pressed = avg;
            state.step = 1;
            state.progress = 0.;
            t.reset();
        } else {
            // Expand the two measured ends by 5% and 2% of 2048.
            let value = Values([t.pressed.abs_diff(102), avg + 41, 0, 0, 0, 0]);
            ensure!(
                value.valid(spec, part),
                "Travel is too short. Unlock both stops and try again."
            );
            state.step = 2;
            state.ready = true;
            self.result = Some(value);
        }
        Ok(())
    }
}
impl Stick {
    fn observe(
        &mut self,
        spec: Spec,
        point: [u16; 2],
        next: bool,
        state: &mut State,
    ) -> Result<Option<Values>> {
        let full = spec.full;
        let limit = u32::from(full) * if full == 1024 { 30 } else { 35 };
        let crossed = |v: u16| u32::from(v) * 100 < limit;
        if state.step < 4 {
            let [x, y] = point;
            self.reached |= crossed([full - x, y, x, full - y][state.step]);
            state.ready = self.reached
                && point
                    .iter()
                    .all(|&v| v.abs_diff(full / 2) <= (u32::from(full) * 9 / 100) as u16);
            if next && state.ready {
                self.centres[state.step] = point;
                state.step += 1;
                state.ready = false;
                self.reached = false;
            }
            return Ok(None);
        }
        let mut count = 0;
        for ([min, max], v) in self.extremes.iter_mut().zip(point) {
            *min = (*min).min(v);
            *max = (*max).max(v);
            count += u8::from(crossed(*min)) + u8::from(crossed(full - *max));
        }
        state.progress = f32::from(count) / 4.;
        state.ready = count == 4;
        if !state.ready {
            return Ok(None);
        }
        let mut result = [0; 6];
        for (i, [min, max]) in self.extremes.iter().copied().enumerate() {
            let mean = self.centres.iter().map(|p| f64::from(p[i])).sum::<f64>() / 4.;
            let tolerance = f64::from(full) * 0.015;
            ensure!(
                self.centres
                    .iter()
                    .all(|p| (f64::from(p[i]) - mean).abs() <= tolerance),
                "The stick did not return to the same center. Try again and let it settle each time."
            );
            let shrink = |v| (mean + (f64::from(v) - mean) * 0.88) as u16;
            result[3 * i..3 * i + 3].copy_from_slice(&[mean as u16, shrink(min), shrink(max)]);
        }
        Ok(Some(Values(result)))
    }
}
impl Trigger {
    fn reset(&mut self) {
        self.previous = None;
        self.stable = 0;
        self.since = None;
    }
    fn in_zone(&self, v: u16, step: usize) -> bool {
        if step == 0 {
            v <= 368
        } else {
            v >= self.rest - (self.rest / 100).min(225)
        }
    }
    fn observe(&mut self, spec: Spec, v: u16, now: Instant, state: &mut State) -> Result<bool> {
        ensure!(v <= spec.full, "Invalid trigger measurement");
        let end = self.rest - (self.rest / 100).min(225);
        state.pressure = (f32::from(end.saturating_sub(v)) / f32::from(end - 368)).clamp(0., 1.);
        if self.previous.is_some_and(|(prev, time)| {
            prev.abs_diff(v) <= self.rest / 100
                && now.duration_since(time) <= Duration::from_millis(350)
        }) {
            self.stable = self.stable.saturating_add(1);
        } else {
            self.reset();
        }
        self.previous = Some((v, now));
        if !self.in_zone(v, state.step) || self.stable < 5 {
            self.since = None;
            state.progress = 0.;
            return Ok(false);
        }
        let elapsed = now.duration_since(*self.since.get_or_insert(now));
        let hold = Duration::from_secs(if state.step == 0 { 2 } else { 3 });
        state.progress = (elapsed.as_secs_f32() / hold.as_secs_f32()).min(1.);
        Ok(elapsed >= hold)
    }
}
