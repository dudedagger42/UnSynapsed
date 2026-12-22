//! Version 4 stores one zero-based Multimedia choice in a macro event.
//! Ordinary consumer keys expand to a press and release. System controls
//! remain explicit desktop-only actions, never fake hardware usages.
use crate::{bindings::Step, catalog::levels::MicAction};
use anyhow::{Result, bail, ensure};
const ROWS: [Step; 10] = [
    Step::Media(0xea),
    Step::Media(0xe9),
    Step::Media(0xe2),
    Step::Audio(MicAction::Up),
    Step::Audio(MicAction::Down),
    Step::Audio(MicAction::Toggle),
    Step::Audio(MicAction::ToggleAll),
    Step::Media(0xcd),
    Step::Media(0xb6),
    Step::Media(0xb5),
];
pub(super) fn read(index: u32, rows: &mut Vec<Step>) -> Result<()> {
    let Some(action) = ROWS.get(index as usize) else {
        bail!("Unknown Multimedia action {index}")
    };
    rows.push(action.clone());
    if matches!(action, Step::Media(_)) {
        rows.push(Step::Media(0));
    }
    Ok(())
}
pub(super) fn index(row: &Step) -> Result<usize> {
    ROWS.iter()
        .position(|r| r == row)
        .ok_or_else(|| anyhow::anyhow!("This media key has no Synapse XML equivalent. Use JSON."))
}
pub(super) fn audio(e: &serde_json::Value) -> Result<Step> {
    let toggle = e.get("mute").and_then(|value| value.as_u64()) == Some(2);
    match e["id"].as_str() {
        Some("micVolumeUp") => Ok(Step::Audio(MicAction::Up)),
        Some("micVolumeDown") => Ok(Step::Audio(MicAction::Down)),
        Some("mic") | Some("all") => {
            ensure!(toggle, "Unknown microphone mute operation");
            Ok(Step::Audio(if e["id"] == "mic" {
                MicAction::Toggle
            } else {
                MicAction::ToggleAll
            }))
        }
        _ => bail!("Unknown audio operation"),
    }
}

// Macro playback also uses extended set-1 keyboard events. 0x2e by
// itself is C. Only the E0 form is volume down.
pub(super) fn scan(code: i64, extended: bool) -> Option<u16> {
    if !((extended && (0..=255).contains(&code)) || (0xe000..=0xe0ff).contains(&code)) {
        return None;
    }
    Some(match code & 255 {
        0x10 => 0xb6,
        0x19 => 0xb5,
        0x20 => 0xe2,
        0x22 => 0xcd,
        0x24 => 0xb7,
        0x2e => 0xea,
        0x30 => 0xe9,
        _ => return None,
    })
}
pub(super) fn vk(code: u16) -> Option<u16> {
    match code.checked_sub(173)? {
        i @ 0..=6 => Some([0xe2, 0xea, 0xe9, 0xb5, 0xb6, 0xb7, 0xcd][i as usize]),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Press(Option<u16>);
impl Press {
    pub fn event(&mut self, code: u16, down: bool) -> Result<Step> {
        if down {
            ensure!(self.0.is_none(), "Overlapping media keys");
            self.0 = Some(code);
            Ok(Step::Media(code))
        } else {
            ensure!(self.0.take() == Some(code), "Unmatched media key release");
            Ok(Step::Media(0))
        }
    }
    pub fn idle(&self) -> Result<()> {
        ensure!(self.0.is_none(), "Unreleased media key");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::from_engine;
    use super::*;
    use serde_json::json;
    #[test]
    fn consumer_scan_codes_keep_timing_and_do_not_replace_normal_letters() -> Result<()> {
        let mut record = json!({"appEngine":{"events":[
            {"type":"keyboard","flag":0,"scancode":46},
            {"type":"keyboard","flag":1,"scancode":46},
            {"type":"keyboard","flag":2,"scancode":46},
            {"type":"delay","ms":35},
            {"type":"keyboard","flag":3,"scancode":46},
            {"type":"audio","id":"micVolumeDown"},
            {"type":"audio","id":"all","mute":2}
        ]}});
        let got = from_engine("test", &record, &[])?;
        assert_eq!(
            got.steps,
            [
                Step::Down(6),
                Step::Up(6),
                Step::Media(0xea),
                Step::Delay(35),
                Step::Media(0),
                Step::Audio(MicAction::Down),
                Step::Audio(MicAction::ToggleAll)
            ]
        );
        record["appEngine"]["events"][4]["scancode"] = json!(48);
        assert!(from_engine("test", &record, &[]).is_err());
        assert!(audio(&json!({"id":"mic","mute":1})).is_err());
        assert!(audio(&json!({"id":"other","mute":2})).is_err());
        Ok(())
    }
    #[test]
    fn multimedia_and_virtual_keys_import_as_consumer_controls() -> Result<()> {
        let m = json!({"macroEvents":[
            {"Type":1,"KeyEvent":{"Makecode":176,"State":null}},
            {"Type":9,"MIndex":"0"},
            {"Type":9,"MIndex":5},
            {"Type":1,"KeyEvent":{"State":2},"ScanCode":34},
            {"Type":1,"KeyEvent":{"State":3},"ScanCode":34}
        ]});
        assert_eq!(
            from_engine("Media", &m, &[])?.steps,
            [
                Step::Media(0xb5),
                Step::Media(0),
                Step::Media(0xea),
                Step::Media(0),
                Step::Audio(MicAction::Toggle),
                Step::Media(0xcd),
                Step::Media(0)
            ]
        );
        Ok(())
    }
}
