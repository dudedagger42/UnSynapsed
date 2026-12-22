//! One visible, explicitly armed game take. A function key starts the timer
//! only in the chosen foreground game. A change of window ends the take.
use super::{Movement, Recorder, Step, egui};
use crate::{controls::State, foreground::Target, hotkeys::Chord, pointer::Geometry};
use anyhow::{Context, Result, ensure};
use std::time::{Duration, Instant};

mod scroll;
const TIMEOUT: Duration = Duration::from_secs(120);
#[derive(Debug)]
pub(crate) struct Take {
    pub program: Option<std::path::PathBuf>,
    pub key: Chord,
    pub record_wheel: bool,
    scroll: Option<scroll::Input>,
    pub app: String,
    keys: Vec<u8>,
    window: Option<Target>,
    previous: Option<State>,
    previous_cursor: Option<[i32; 2]>,
    start: Instant,
    delay: Duration,
    done: bool,
}

impl Take {
    pub fn arm(app: String, keys: Vec<u8>, key: Chord, seconds: u8) -> Result<Self> {
        ensure!(
            crate::programs::basename(&app).as_ref() == Some(&app),
            "Choose a linked game."
        );
        ensure!(
            key.mods == 0 && key.valid(),
            "Choose a free function key as the recording shortcut."
        );
        ensure!(
            keys.len() <= 16 && !keys.contains(&key.usage) && !keys.contains(&41),
            "The recording key and Escape cannot be game controls."
        );
        ensure!(
            keys.iter()
                .enumerate()
                .all(|(i, k)| !keys[..i].contains(k)
                    && crate::catalog::onboard::output::supports(*k)),
            "Choose distinct supported game controls."
        );
        Ok(Self {
            program: None,
            record_wheel: false,
            scroll: None,
            app,
            keys,
            key,
            window: None,
            previous: None,
            previous_cursor: None,
            start: Instant::now(),
            delay: Duration::from_secs(u64::from(seconds.min(5))),
            done: false,
        })
    }
    pub fn trigger(&mut self, active: Option<Target>) {
        if self.window.is_some() {
            self.done = true;
        } else if let Some(target) = active
            && target.app.eq_ignore_ascii_case(&self.app)
            && self
                .program
                .as_deref()
                .is_none_or(|p| target.matches_program(p))
        {
            self.window = Some(target);
            self.start = Instant::now();
        }
    }
    pub fn active(&self) -> bool {
        self.window.is_some()
    }
    pub fn status(&self) -> String {
        let elapsed = self.start.elapsed();
        if self.window.is_none() {
            return format!("Focus {} and press {}", self.app, self.key.label());
        }
        if elapsed < self.delay {
            return format!("Recording in {}…", (self.delay - elapsed).as_secs() + 1);
        }
        format!(
            "REC  ·  {}s  ·  {} to stop",
            elapsed.saturating_sub(self.delay).as_secs(),
            self.key.label()
        )
    }
    fn ready(&self, window: Option<&Target>, now: Instant) -> bool {
        !self.done
            && now.saturating_duration_since(self.start) < TIMEOUT
            && (self.window.is_none() || self.window.as_ref() == window)
    }
    pub fn poll(
        &mut self,
        r: &mut Recorder,
        steps: &mut Vec<Step>,
        tracking: Movement,
    ) -> Result<bool> {
        let now = Instant::now();
        if !self.active() {
            return Ok(self.ready(None, now));
        }
        if !self.ready(crate::foreground::target().as_ref(), now) {
            return Ok(false);
        }
        if now.duration_since(self.start) < self.delay {
            return Ok(true);
        }
        if self.record_wheel && self.scroll.is_none() {
            self.scroll = Some(scroll::Input::open(
                self.window.as_ref().context("Game window closed")?,
            )?);
        }
        let state = crate::controls::read(&self.keys, true)?;
        let geometry = (tracking != Movement::Off)
            .then(crate::pointer::current)
            .transpose()?;
        if !self.ready(crate::foreground::target().as_ref(), Instant::now()) {
            return Ok(false);
        }
        r.now_ms = now.duration_since(self.start).as_millis() as u64;
        if !self.append(r, steps, tracking, state, geometry)? {
            return Ok(false);
        }
        if let Some(input) = self.scroll.as_mut() {
            let pulses = input.take()?;
            if !pulses.is_empty()
                && (!self.ready(crate::foreground::target().as_ref(), Instant::now())
                    || !pulses.into_iter().all(|s| r.push(steps, s)))
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn append(
        &mut self,
        r: &mut Recorder,
        steps: &mut Vec<Step>,
        tracking: Movement,
        state: State,
        geometry: Option<Geometry>,
    ) -> Result<bool> {
        if state.cancel {
            return Ok(false);
        }
        if let Some(g) = geometry {
            let [x, y] = g.cursor;
            let p = egui::pos2(x as f32, y as f32);
            let [left, top, width, height] = match tracking {
                Movement::Screen | Movement::StartPoint => [0, 0, g.screen[0], g.screen[1]],
                _ => g.window,
            };
            ensure!(
                width > 1 && height > 1,
                "Cannot locate the selected game window."
            );
            let area = egui::Rect::from_min_size(
                egui::pos2(left as f32, top as f32),
                egui::vec2((width - 1) as f32, (height - 1) as f32),
            );
            ensure!(
                area.contains(p),
                "Pointer left the selected recording area."
            );
            r.origin.get_or_insert(p);
            let prior = self.previous_cursor;
            if prior != Some(g.cursor)
                && (prior.is_none()
                    || r.motion_ms
                        .is_none_or(|at| r.now_ms.saturating_sub(at) >= 16))
            {
                if !r.moved(steps, tracking, Some(area), p, 1.) {
                    return Ok(false);
                }
                self.previous_cursor = Some(g.cursor);
            }
        } else {
            (tracking == Movement::Off)
                .then_some(())
                .context("Missing recording coordinates")?;
        }
        // Do not include controls already held during the countdown.
        let Some(old) = self.previous.replace(state) else {
            return Ok(true);
        };
        for (i, &usage) in self.keys.iter().enumerate() {
            let bit = 1 << i;
            if (old.keys ^ state.keys) & bit != 0 && !r.key(usage, state.keys & bit != 0, steps) {
                return Ok(false);
            }
        }
        let mask = (r.buttons | (!old.buttons & state.buttons)) & state.buttons;
        if r.buttons != mask {
            if !r.push(steps, Step::Buttons(mask)) {
                return Ok(false);
            }
            r.buttons = mask;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn target(window: u64) -> Target {
        Target {
            app: "Arena".into(),
            window,
        }
    }
    fn take() -> Take {
        Take::arm("arena".into(), vec![26], Chord { usage: 67, mods: 0 }, 0).unwrap()
    }
    #[test]
    fn the_trigger_requires_the_selected_game_and_tracks_its_window() {
        let mut t = take();
        t.trigger(Some(Target {
            app: "Other".into(),
            window: 2,
        }));
        assert!(!t.active());
        t.trigger(Some(target(1)));
        assert!(t.ready(Some(&target(1)), Instant::now()));
        assert!(!t.ready(Some(&target(2)), Instant::now()));
        assert!(!t.ready(None, Instant::now()));
        assert!(!t.ready(Some(&target(1)), t.start + TIMEOUT));
        t.trigger(None);
        assert!(!t.ready(Some(&target(1)), Instant::now()));
    }
    #[test]
    fn game_take_ignores_existing_holds_and_balances_selected_controls() -> Result<()> {
        let mut t = take();
        let mut r = Recorder::new(3);
        let mut steps = vec![];
        for (keys, buttons, cancel) in [
            (1, 1, false),
            (0, 0, false),
            (1, 0, false),
            (1, 2, false),
            (0, 1, true),
        ] {
            assert_eq!(
                t.append(
                    &mut r,
                    &mut steps,
                    Movement::Off,
                    State {
                        keys,
                        buttons,
                        cancel
                    },
                    None
                )?,
                !cancel
            );
        }
        r.stop(&mut steps);
        assert_eq!(
            steps,
            [
                Step::Down(26),
                Step::Buttons(2),
                Step::Up(26),
                Step::Buttons(0)
            ]
        );
        Ok(())
    }
    #[test]
    fn game_movements_keep_the_initial_position_as_the_origin() -> Result<()> {
        let mut t = take();
        let mut r = Recorder::new(3);
        let mut steps = vec![];
        for (time, x) in [(0, 300), (5, 150), (17, 150), (37, 750)] {
            r.now_ms = time;
            t.append(
                &mut r,
                &mut steps,
                Movement::StartPoint,
                State::default(),
                Some(Geometry {
                    screen: [1920, 1080],
                    window: [20, 20, 1120, 900],
                    cursor: [x, 65],
                }),
            )?;
        }
        assert_eq!(
            steps,
            [
                Step::Offset(0, 0),
                Step::Delay(17),
                Step::Offset(-150, 0),
                Step::Delay(20),
                Step::Offset(450, 0)
            ]
        );
        Ok(())
    }
}
