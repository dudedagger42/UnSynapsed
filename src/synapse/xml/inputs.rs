//! Synapse 3 migration records carry set-1 scan codes in Makecode. The
//! version 4 editor stores virtual keys there and has a separate ScanCode.
use super::{Node, Step, child, text};
use crate::{
    bindings::keycodes::scan,
    synapse::{editor_rows, multimedia},
};
use anyhow::{Context, Result, bail, ensure};

pub(super) struct Format {
    pub legacy: bool,
    pub sequence: bool,
    explicit_v4: bool,
}

impl Format {
    pub fn read(root: Node<'_, '_>, list: Node<'_, '_>, version: Option<&str>) -> Result<Self> {
        let declared = child(root, "Type").and_then(|n| n.text()).map(str::trim);
        ensure!(
            !declared.is_some_and(|v| v.eq_ignore_ascii_case("phased")),
            "Phased XML needs separate Press, Hold and Release sections. Import the local database or JSON."
        );
        let sequence = declared.is_some_and(|v| v.eq_ignore_ascii_case("sequence"));
        let mut migration = sequence;
        let mut current = false;
        let mut tap = false;
        let mut extended_release = false;
        let mut movement = false;
        // Unversioned exports from other editors may contain virtual keys.
        // Change the interpretation only with evidence of the old schema.
        for e in list.children().filter(|e| e.is_element()) {
            let kind = child(e, "Type").and_then(|n| n.text()).map(str::trim);
            current |= kind == Some("actionBar")
                || child(e, "ScanCode").is_some()
                || child(e, "flag").is_some();
            migration |= child(e, "MouseMovement").is_some()
                || (kind != Some("0") && child(e, "Delay").is_some());
            movement |= kind == Some("3");
            if matches!(kind, Some("1" | "2")) {
                // A one-key recording may have no delay or extension tag.
                // Use the scan table when a virtual key would be invalid.
                let scan_only = version.is_none()
                    && !current
                    && !migration
                    && text(e, "Makecode")
                        .and_then(|s| s.parse::<u16>().ok())
                        .is_some_and(|code| {
                            multimedia::vk(code).is_none()
                                && editor_rows::virtual_usage(code, false, false).is_err()
                                && scan(i64::from(code), false).is_ok()
                        });
                migration |= scan_only
                    || text(e, "IsExtended").is_some()
                    || matches!(text(e, "MouseButton"), Some("45" | "46"));
                tap |= text(e, "State") == Some("2");
                extended_release |= text(e, "State") == Some("3");
            }
        }
        let legacy = version == Some("3") || version.is_none() && !current && migration;
        // Missing key-up rows on old Sequence records mean one tap per
        // command. Version 4 uses bit 1 for extended keys instead.
        Ok(Self {
            legacy,
            sequence: sequence || legacy && tap && !extended_release && !movement,
            explicit_v4: version == Some("4"),
        })
    }

    pub fn edges(&self, kind: &str, state: Option<&str>) -> Result<&'static [bool]> {
        Ok(match state {
            Some("2") if self.sequence && self.legacy => &[true, false],
            None if self.sequence => &[true, false],
            None if kind == "1" || !self.explicit_v4 => &[true],
            Some("0" | "2" | "down" | "Down") => &[true],
            Some("1" | "3" | "up" | "Up") => &[false],
            _ => bail!("Missing or unknown key state"),
        })
    }

    pub fn key(&self, e: Node<'_, '_>) -> Result<Input> {
        let explicit = text(e, "ScanCode").filter(|s| !s.is_empty() && *s != "0");
        let make = text(e, "Makecode");
        let extended = if self.legacy {
            match text(e, "IsExtended") {
                Some("true" | "True" | "1") => true,
                None | Some("false" | "False" | "0") => false,
                _ => bail!("Invalid extended key marker"),
            }
        } else {
            text(e, "flag")
                .and_then(|s| s.parse::<u32>().ok())
                .or_else(|| text(e, "State").and_then(|s| s.parse::<u32>().ok()))
                .unwrap_or_default()
                & 2
                != 0
        };
        if let Some(scan_code) = explicit.or(make.filter(|_| self.legacy)) {
            let code = i64::from(scan_code.parse::<u16>()?);
            if let Some(v) = multimedia::scan(code, extended) {
                return Ok(Input::Media(v));
            }
            return Ok(Input::Key(scan(code, extended)?));
        }
        let vk = make.context("Missing Makecode")?.parse()?;
        if let Some(v) = multimedia::vk(vk) {
            return Ok(Input::Media(v));
        }
        let numpad = child(e, "KeyEvent").and_then(|k| text(k, "Type")) == Some("Numpad");
        Ok(Input::Key(editor_rows::virtual_usage(
            vk, extended, numpad,
        )?))
    }
}

#[derive(Clone, Copy)]
pub(super) enum Input {
    Key(u8),
    Media(u16),
}
impl Input {
    pub fn step(self, pressed: bool, media: &mut multimedia::Press) -> Result<Step> {
        Ok(match self {
            Self::Key(k) => {
                if pressed {
                    Step::Down(k)
                } else {
                    Step::Up(k)
                }
            }
            Self::Media(code) => media.event(code, pressed)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::decode;
    use super::*;
    use crate::bindings::MacroPart;

    #[test]
    fn old_makecode_and_horizontal_wheel_use_migration_ids() -> Result<()> {
        let data = r#"<Macro><Name>Legacy</Name><MacroEvents>
            <MacroEvent><Type>1</Type><KeyEvent><Makecode>30</Makecode></KeyEvent></MacroEvent>
            <MacroEvent><Type>1</Type><Delay>45</Delay><KeyEvent><Makecode>30</Makecode><State>1</State></KeyEvent></MacroEvent>
            <MacroEvent><Type>1</Type><KeyEvent><Makecode>29</Makecode><IsExtended>true</IsExtended></KeyEvent></MacroEvent>
            <MacroEvent><Type>1</Type><KeyEvent><Makecode>29</Makecode><IsExtended>true</IsExtended><State>1</State></KeyEvent></MacroEvent>
            <MacroEvent><Type>2</Type><MouseEvent><MouseButton>45</MouseButton></MouseEvent></MacroEvent>
            <MacroEvent><Type>2</Type><MouseEvent><MouseButton>46</MouseButton></MouseEvent></MacroEvent>
            <MacroEvent><Type>2</Type><MouseEvent><MouseButton>9</MouseButton></MouseEvent></MacroEvent>
            <MacroEvent><Type>2</Type><MouseEvent><MouseButton>10</MouseButton></MouseEvent></MacroEvent>
        </MacroEvents></Macro>"#;
        for version in ["", "<Version>3</Version>"] {
            let doc = data.replace("<Name>", &format!("{version}<Name>"));
            assert_eq!(
                decode(doc.as_bytes())?[0].steps,
                [
                    Step::Down(4),
                    Step::Delay(45),
                    Step::Up(4),
                    Step::Down(228),
                    Step::Up(228),
                    Step::HorizontalWheel(false),
                    Step::HorizontalWheel(true),
                    Step::Wheel(true),
                    Step::Wheel(false)
                ]
            );
        }
        assert!(decode(data.replace("true", "bogus").as_bytes()).is_err());
        assert!(
            decode(
                data.replace("<Name>", "<Version>4</Version><Name>")
                    .as_bytes()
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn unversioned_short_key_and_explicit_version_four_keep_distinct_meanings() -> Result<()> {
        let xml = r#"<Macro><Name>Short</Name><MacroEvents><MacroEvent><Type>1</Type><KeyEvent><Makecode>30</Makecode></KeyEvent></MacroEvent><MacroEvent><Type>1</Type><KeyEvent><Makecode>30</Makecode><State>1</State></KeyEvent></MacroEvent></MacroEvents></Macro>"#;
        assert_eq!(
            decode(xml.as_bytes())?[0].steps,
            [Step::Down(4), Step::Up(4)]
        );
        assert!(
            decode(
                xml.replace("<Name>", "<Version>4</Version><Name>")
                    .as_bytes()
            )
            .is_err()
        );
        let vk = xml.replace(">30<", ">65<");
        assert_eq!(
            decode(vk.as_bytes())?[0].steps,
            [Step::Down(4), Step::Up(4)]
        );
        let old = vk.replace("<Name>", "<Version>3</Version><Name>");
        assert_eq!(
            decode(old.as_bytes())?[0].steps,
            [Step::Down(64), Step::Up(64)]
        );
        Ok(())
    }

    #[test]
    fn sequence_taps_are_whole_commands_without_confusing_extended_keys() -> Result<()> {
        let source = r#"<Macro><Name>Steps</Name><Version>3</Version><MacroEvents>
            <MacroEvent><Type>1</Type><KeyEvent><Makecode>30</Makecode><State>2</State></KeyEvent></MacroEvent>
            <MacroEvent><Type>2</Type><MouseEvent><MouseButton>1</MouseButton><State>2</State></MouseEvent></MacroEvent>
            <MacroEvent><Type>2</Type><MouseEvent><MouseButton>46</MouseButton></MouseEvent></MacroEvent>
        </MacroEvents></Macro>"#;
        let marker = Step::Part(MacroPart::Sequence);
        let expected = vec![
            marker.clone(),
            Step::Down(4),
            Step::Up(4),
            marker.clone(),
            Step::Buttons(1),
            Step::Buttons(0),
            marker,
            Step::HorizontalWheel(true),
        ];
        assert_eq!(decode(source.as_bytes())?[0].steps, expected);
        let explicit = source
            .replace("<Version>3</Version>", "<Type>Sequence</Type>")
            .replace("<State>2</State>", "");
        assert_eq!(decode(explicit.as_bytes())?[0].steps, expected);
        let current = r#"<Macro><Version>4</Version><Name>Current</Name><MacroEvents>
            <MacroEvent><Type>1</Type><KeyEvent><Makecode>13</Makecode><State>2</State></KeyEvent></MacroEvent>
            <MacroEvent><Type>1</Type><KeyEvent><Makecode>13</Makecode><State>3</State></KeyEvent></MacroEvent>
        </MacroEvents></Macro>"#;
        assert_eq!(
            decode(current.as_bytes())?[0].steps,
            [Step::Down(88), Step::Up(88)]
        );
        assert!(
            decode(
                current
                    .replace("<Name>", "<Type>Phased</Type><Name>")
                    .as_bytes()
            )
            .is_err()
        );
        Ok(())
    }
}
