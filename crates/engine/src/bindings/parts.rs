//! Section boundaries survive JSON round trips, undo, and timeline edits.
//! Never turn a sequence or phased recording into one continuous button press.
use super::{MacroPart as Section, Step};
use anyhow::{Result, ensure};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Standard,
    Sequence,
    Phased,
}

impl Layout {
    pub fn initial(self) -> Vec<Step> {
        match self {
            Self::Standard => vec![],
            Self::Sequence => vec![Step::Part(Section::Sequence)],
            Self::Phased => [Section::Press, Section::Hold, Section::Release]
                .map(Step::Part)
                .into(),
        }
    }
}
pub fn layout(steps: &[Step]) -> Result<Layout> {
    let mut markers = steps.iter().filter_map(|e| {
        if let Step::Part(p) = e {
            Some(*p)
        } else {
            None
        }
    });
    let Some(first) = markers.next() else {
        return Ok(Layout::Standard);
    };
    ensure!(
        matches!(steps.first(), Some(Step::Part(_))),
        "Place commands after the first macro section."
    );
    if first == Section::Sequence {
        ensure!(
            markers.all(|s| s == first),
            "Sequence and phased commands cannot share a macro."
        );
        Ok(Layout::Sequence)
    } else {
        ensure!(
            first == Section::Press && markers.eq([Section::Hold, Section::Release]),
            "Phased macros need Press, Hold and Release in that order."
        );
        Ok(Layout::Phased)
    }
}

/// A linked sequence can fill a complete command, or run inside a compound
/// command such as a loop. The caller owns its first command marker. Keep
/// later markers only when the call occupies a whole sequence command.
/// Copying the same rows into the editor must produce the same boundaries.
pub fn call_body<'a>(
    parent: &[Step],
    at: usize,
    child: &'a [Step],
) -> Result<std::borrow::Cow<'a, [Step]>> {
    use std::borrow::Cow;
    if !matches!(child.first(), Some(Step::Part(_))) {
        return Ok(Cow::Borrowed(child));
    }
    let marker = Step::Part(Section::Sequence);
    ensure!(
        child.first() == Some(&marker) && parent.first() == Some(&marker) && at > 0,
        "This macro needs its own button presses. Assign it directly."
    );
    ensure!(child.len() > 1, "Add a command to the linked sequence.");
    if parent[at - 1] == marker && parent.get(at + 1).is_none_or(|s| s == &marker) {
        Ok(Cow::Borrowed(&child[1..]))
    } else {
        Ok(Cow::Owned(
            child.iter().filter(|s| **s != marker).cloned().collect(),
        ))
    }
}

/// Sequence recording turns each completed gesture into a separate action.
/// Each command releases its own controls, including a button in a chord.
pub fn commands(input: &[Step]) -> Result<Vec<Step>> {
    let mut commands = Vec::new();
    let mut buttons = 0u8;
    let mut keys = [false; 256];
    let mut media = 0;
    let mut double_click = false;
    let mut loops = 0usize;
    for event in input {
        // A loop occupies a single press, even with several gestures inside.
        if loops > 0 || matches!(event, Step::LoopStart(_)) {
            if loops == 0 {
                ensure!(
                    !keys.contains(&true) && buttons == 0 && media == 0 && !double_click,
                    "Release any held inputs before a sequence loop."
                );
                commands.push(Step::Part(Section::Sequence));
            }
            match event {
                Step::LoopStart(_) => loops += 1,
                Step::LoopEnd => loops -= 1,
                Step::Part(_) => anyhow::bail!("A loop cannot cross sequence commands."),
                _ => {}
            }
            commands.push(event.clone());
            ensure!(commands.len() <= 100_000, "Too many sequence commands.");
            continue;
        }
        let mut add = |action: &[Step]| {
            commands.push(Step::Part(Section::Sequence));
            commands.extend_from_slice(action);
        };
        match *event {
            Step::Down(k) => keys[k as usize] = true,
            Step::Up(k) => {
                ensure!(
                    std::mem::take(&mut keys[k as usize]),
                    "A sequence command has no key press."
                );
                add(&[Step::Down(k), Step::Up(k)]);
            }
            Step::Buttons(mask) => {
                for bit in 0..5 {
                    let key = 1 << bit;
                    if buttons & !mask & key != 0 {
                        add(&[Step::Buttons(key), Step::Buttons(0)]);
                    }
                }
                buttons = mask;
            }
            Step::Media(code) => {
                if media != 0 && code != media {
                    add(&[Step::Media(media), Step::Media(0)]);
                }
                media = code;
            }
            Step::Delay(_) | Step::RandomDelay(..) => (),
            Step::DoubleClick(down) => {
                ensure!(down != double_click, "Unpaired double-click in sequence.");
                double_click = down;
                if !down {
                    add(&[Step::DoubleClick(true), Step::DoubleClick(false)]);
                }
            }
            Step::Switch(_)
            | Step::Audio(_)
            | Step::Text(_)
            | Step::Launch { .. }
            | Step::RunCommand(_)
            | Step::Macro(_)
            | Step::Wheel(_)
            | Step::HorizontalWheel(_)
            | Step::Cursor(..)
            | Step::Path(_)
            | Step::Offset(..)
            | Step::Foreground(..) => add(std::slice::from_ref(event)),
            _ => anyhow::bail!("Unsupported command in sequence recording."),
        }
        ensure!(commands.len() <= 100_000, "Too many sequence commands.");
    }
    ensure!(loops == 0, "Missing End Loop in sequence.");
    ensure!(
        !keys.contains(&true) && buttons == 0 && media == 0 && !double_click,
        "Release the last input in this sequence."
    );
    Ok(commands)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Step::*;
    #[test]
    fn sequence_uses_release_order_and_one_step_per_gesture() {
        let s = Part(Section::Sequence);
        assert_eq!(
            commands(&[
                Down(4),
                Buttons(3),
                Delay(100),
                Buttons(1),
                Up(4),
                Buttons(0),
                Wheel(false)
            ])
            .unwrap(),
            [
                s.clone(),
                Buttons(2),
                Buttons(0),
                s.clone(),
                Down(4),
                Up(4),
                s.clone(),
                Buttons(1),
                Buttons(0),
                s,
                Wheel(false)
            ]
        );
        assert!(commands(&[Down(4)]).is_err());
    }
    #[test]
    fn misplaced_boundaries_are_rejected_before_saving() {
        for mode in [Layout::Standard, Layout::Phased, Layout::Sequence] {
            assert_eq!(layout(&mode.initial()).unwrap(), mode);
        }
        assert!(layout(&[Wheel(true), Part(Section::Sequence)]).is_err());
        assert!(layout(&[Part(Section::Press), Part(Section::Release)]).is_err());
    }
}
