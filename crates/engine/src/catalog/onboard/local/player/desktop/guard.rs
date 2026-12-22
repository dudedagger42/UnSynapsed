//! One player tick can contain 32 rows, and one row can press several
//! controls. Recheck before each new output, even within the same tick.
//! Existing holds always need their release, including after cancellation.
use super::*;
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Debug)]
struct Interrupted;
impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Playback stopped before the next action.")
    }
}
impl std::error::Error for Interrupted {}

pub(super) fn active(cancel: &Receiver<()>, focused: impl FnOnce() -> bool) -> bool {
    // A window query can block while the playback handle is dropped.
    let running = || matches!(cancel.try_recv(), Err(TryRecvError::Empty));
    running() && focused() && running()
}

pub(super) fn check(active: impl FnOnce() -> bool) -> Result<()> {
    ensure!(active(), Interrupted);
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn text(
    text: &str,
    active: &dyn Fn() -> bool,
    mut send: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    for ch in text.chars() {
        check(active)?;
        send(ch.encode_utf8(&mut [0; 4]))?;
    }
    Ok(())
}

/// An interrupted shortcut is unfinished (false), and a linked assignment
/// simply stops (()). Never hide a real output or device error.
pub(super) fn finish<T: Default>(result: Result<T>) -> Result<T> {
    match result {
        Err(e) if e.is::<Interrupted>() => Ok(T::default()),
        other => other,
    }
}

struct Guarded<S, F> {
    output: S,
    active: F,
}

pub(super) fn output<S: Sink>(output: S, active: impl Fn() -> bool) -> impl Sink {
    Guarded { output, active }
}

impl<S: Sink, F: Fn() -> bool> Sink for Guarded<S, F> {
    fn send(&mut self, key: Key, down: bool) -> Result<()> {
        if down {
            check(&self.active)?;
        }
        self.output.send(key, down)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Key::{Keyboard, Mouse};
    use Step::*;
    use std::{cell::RefCell, sync::mpsc};

    #[derive(Default)]
    struct Trace(RefCell<Vec<(Key, bool)>>);
    impl Sink for &Trace {
        fn send(&mut self, key: Key, down: bool) -> Result<()> {
            self.0.borrow_mut().push((key, down));
            Ok(())
        }
    }

    #[test]
    fn focus_loss_in_one_tick_stops_nested_queues_before_any_new_press_or_motion() -> Result<()> {
        for action in [
            Down(4),
            Buttons(3),
            Media(0xcd),
            Cursor(7, 9),
            Wheel(true),
            HorizontalWheel(false),
        ] {
            let release = match action {
                Down(k) => Up(k),
                Buttons(_) => Buttons(0),
                Media(_) => Media(0),
                _ => Delay(0),
            };
            let library = [
                Sequence {
                    name: "root".into(),
                    steps: vec![LoopStart(2), Macro("child".into()), LoopEnd],
                },
                Sequence {
                    name: "child".into(),
                    steps: vec![Down(225), action, release, Up(225)],
                },
            ];
            let events = macro_steps("root", &library)?;
            let program = Program::Macro(ActionKind::MacroQueue, 1, events);
            let trace = Trace::default();
            let mut player = Player::new(output(&trace, || trace.0.borrow().is_empty()), 1);
            for _ in 0..2 {
                player.event(0, &program, true)?;
            }
            let result = player.tick(0, &program, Instant::now());
            assert!(result.as_ref().is_err_and(|e| e.is::<Interrupted>()));
            finish(result)?;
            drop(player);
            assert_eq!(
                *trace.0.borrow(),
                [(Keyboard(225), true), (Keyboard(225), false)]
            );
        }
        Ok(())
    }

    #[test]
    fn interrupted_chords_and_button_masks_release_only_the_successful_edges() -> Result<()> {
        for (program, first) in [
            (Program::Chord(vec![224, 25]), Keyboard(224)),
            (
                Program::Macro(ActionKind::MacroRepeat, 1, vec![Buttons(3), Buttons(0)]),
                Mouse(1),
            ),
        ] {
            let trace = Trace::default();
            let mut player = Player::new(output(&trace, || trace.0.borrow().is_empty()), 1);
            let result = player
                .event(0, &program, true)
                .and_then(|_| player.tick(0, &program, Instant::now()));
            assert!(!finish(result.map(|_| true))?);
            drop(player);
            assert_eq!(*trace.0.borrow(), [(first, true), (first, false)]);
        }
        Ok(())
    }

    #[test]
    fn lost_access_during_phased_hold_cleans_up_without_running_release_actions() -> Result<()> {
        let program = Program::Macro(
            ActionKind::MacroRepeat,
            1,
            vec![
                Part(MacroPart::Press),
                Down(225),
                Part(MacroPart::Hold),
                Down(4),
                Delay(200),
                Up(4),
                Part(MacroPart::Release),
                Up(225),
                Wheel(true),
            ],
        );
        let trace = Trace::default();
        let (stop, cancel) = mpsc::channel();
        let mut player = Player::new(output(&trace, || active(&cancel, || true)), 1);
        player.event(0, &program, true)?;
        player.tick(0, &program, Instant::now())?;
        drop(stop);
        player.event(0, &program, false)?;
        let result = player.tick(0, &program, Instant::now());
        assert!(!finish(result.map(|_| true))?);
        drop(player);
        assert_eq!(
            *trace.0.borrow(),
            [
                (Keyboard(225), true),
                (Keyboard(4), true),
                (Keyboard(4), false),
                (Keyboard(225), false),
            ]
        );
        Ok(())
    }

    #[test]
    fn cancellation_during_focus_query_is_immediate_and_device_errors_still_surface() {
        let (stop, cancel) = mpsc::channel();
        assert!(!active(&cancel, || {
            stop.send(()).unwrap();
            true
        }));
        assert!(finish::<bool>(Err(anyhow::anyhow!("Output failed"))).is_err());
    }

    #[test]
    fn quartz_text_stops_between_characters_and_never_splits_a_surrogate_pair() -> Result<()> {
        let typed = RefCell::new(String::new());
        let result = text("𝄞tail", &|| typed.borrow().is_empty(), |s| {
            typed.borrow_mut().push_str(s);
            Ok(())
        });
        assert!(!finish(result.map(|_| true))?);
        assert_eq!(typed.into_inner(), "𝄞");
        Ok(())
    }
}
