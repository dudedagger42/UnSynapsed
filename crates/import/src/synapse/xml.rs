//! Synapse XML export fallback. Reject unrecognised event types instead of
//! silently dropping steps or running software-only actions.
pub(super) mod export;
mod inputs;
pub(super) mod movement;
use super::{MacroNames, checked, mouse};
use crate::bindings::{Sequence, Step};
use anyhow::{Context, Result, bail, ensure};
use movement::Canvas;
use roxmltree::Node;
/// XML exports often put a caller and its child in separate files.
/// Keep GUIDs private until the entire selection has been read.
pub(super) struct Record {
    pub(super) name: String,
    guid: Option<String>,
    pub(super) delay_mode: u8,
    pub(super) uncertain_keys: bool,
    steps: Vec<Step>,
}

pub(super) fn resolve(records: Vec<Record>) -> Result<Vec<Sequence>> {
    let names = MacroNames::new(
        records
            .iter()
            .map(|r| (r.guid.as_deref(), Some(r.name.as_str()))),
    );
    records
        .iter()
        .map(|record| {
            let mut steps = record.steps.clone();
            for step in &mut steps {
                if let Step::Macro(id) = step {
                    *step = names.resolve(id)?;
                }
            }
            checked(&record.name, steps)
        })
        .collect()
}

#[cfg(test)]
fn decode(bytes: &[u8]) -> Result<Vec<Sequence>> {
    resolve(parse(bytes)?)
}

pub(super) fn parse(bytes: &[u8]) -> Result<Vec<Record>> {
    parse_at(bytes, Canvas::local)
}

fn parse_at(bytes: &[u8], canvas: impl FnOnce() -> Canvas) -> Result<Vec<Record>> {
    let canvas = std::cell::LazyCell::new(canvas);
    let utf16;
    let xml = if bytes.starts_with(&[0xff, 0xfe]) {
        ensure!(bytes.len().is_multiple_of(2), "Truncated UTF-16");
        utf16 = String::from_utf16(
            &bytes[2..]
                .chunks_exact(2)
                .map(|x| u16::from_le_bytes([x[0], x[1]]))
                .collect::<Vec<_>>(),
        )?;
        &utf16
    } else {
        std::str::from_utf8(bytes)?
    };
    let doc = roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            nodes_limit: 300_000,
            ..Default::default()
        },
    )?;
    let mut out = vec![];
    let macros = doc.descendants().filter(|n| {
        n.has_tag_name("Macro") && !n.parent().is_some_and(|p| p.has_tag_name("MacroEvent"))
    });
    for m in macros {
        let guid = child(m, "Guid")
            .or_else(|| child(m, "guid"))
            .and_then(|n| n.text())
            .map(|s| s.trim().to_owned());
        let version = child(m, "Version").and_then(|v| v.text()).map(str::trim);
        let name = m
            .children()
            .find(|n| n.has_tag_name("Name"))
            .and_then(|v| v.text())
            .context("Missing XML name")?;
        let list = m
            .children()
            .find(|v| v.has_tag_name("MacroEvents"))
            .context("No MacroEvents")?;
        let format = inputs::Format::read(m, list, version)?;
        let tracking = std::cell::LazyCell::new(|| movement::mode(m, list));
        let mut mask = 0;
        let mut media = super::multimedia::Press::default();
        let mut steps = vec![];
        for e in list.children().filter(|x| x.is_element()) {
            ensure!(e.has_tag_name("MacroEvent"), "Unexpected element in {name}");
            let tag = |key| text(e, key).with_context(|| format!("Missing {key} in {name}"));
            // A loop end has its own nested <Type>, distinct from the event type.
            let kind = child(e, "Type")
                .and_then(|n| n.text())
                .map(str::trim)
                .context("Missing XML action type")?;
            // Old movement buffers already account for every sample's delay.
            let embedded_delay = matches!(kind, "0" | "actionBar")
                || (kind == "3" && child(e, "MouseMovement").is_some());
            if !embedded_delay && let Some(delay) = child(e, "Delay") {
                // Some older exports attach milliseconds to the following action.
                let ms = delay
                    .text()
                    .context("Missing event delay")?
                    .trim()
                    .parse()?;
                steps.push(Step::Delay(ms));
            }
            if matches!(kind, "1" | "2") {
                let state = text(e, "State");
                if kind == "1" {
                    let key = format.key(e)?;
                    for &pressed in format.edges(kind, state)? {
                        steps.push(key.step(pressed, &mut media)?);
                    }
                } else {
                    let b = tag("MouseButton")?;
                    let id = mouse_id(version, b)?;
                    match id {
                        0..=5 => {
                            for &pressed in format.edges(kind, state)? {
                                steps.push(if id == 5 {
                                    Step::DoubleClick(pressed)
                                } else {
                                    mouse(&mut mask, id, pressed)?
                                });
                            }
                        }
                        6 | 7 => steps.push(Step::HorizontalWheel(id == 7)),
                        8 | 9 => steps.push(Step::Wheel(id == 8)),
                        _ => bail!("Unsupported XML mouse button {b}"),
                    }
                }
                continue;
            }
            if kind == "9" {
                media.idle()?;
                super::multimedia::read(tag("MIndex")?.parse()?, &mut steps)?;
                continue;
            }
            steps.push(match kind {
                "actionBar" => continue,
                "0" => delay(e)?,
                "3" => {
                    let mode = (*tracking).as_ref().map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
                    let begin = steps.len();
                    movement::samples(e, *mode, *canvas, &mut steps)
                        .with_context(|| format!("Invalid pointer movement in {name}"))?;
                    crate::bindings::motion::collect(&mut steps, begin, true);
                    continue;
                }
                "4" => Step::Text(content(e, "Text")?),
                "5" => Step::RunCommand(if child(e, "TextCommand").is_some() {
                    content(e, "TextCommand")?
                } else {
                    content(e, "Command")?
                }),
                "6" => {
                    let (state, count) = if let Some(block) = child(e, "Loop") {
                        (text(block, "Type").unwrap_or("0"), text(block, "Count").or(format.legacy.then_some("1")))
                    } else {
                        let block = child(e, "LoopEvent").context("Missing loop marker")?;
                        (text(block, "State").context("Missing loop state")?, text(e, "Number"))
                    };
                    match state {
                        "0" => Step::LoopStart(count.context("Missing loop count")?.parse()?),
                        "1" => Step::LoopEnd,
                        _ => bail!("Unknown loop state in {name}"),
                    }
                }
                "7" => Step::Macro(
                    text(e, "guid")
                        .or_else(|| text(e, "Guid"))
                        .context("Missing nested macro GUID")?
                        .to_owned(),
                ),
                "8" | "11" => {
                    let mut source = serde_json::json!({"Type":kind.parse::<u8>()?});
                    for key in [
                        "DPIndex",
                        "RadioIndex",
                        "LIndex",
                        "PIndex",
                        "EffectIndex",
                        "Switch",
                        "LId",
                        "guid",
                        "name",
                    ] {
                        if let Some(s) = text(e, key).filter(|s| !s.is_empty()) {
                            source[key] = if key.ends_with("Index") {
                                serde_json::Value::from(s.parse::<u32>()?)
                            } else {
                                serde_json::Value::from(s)
                            };
                        }
                    }
                    super::review_switch(kind == "11", source)?
                }
                "10" => {
                    let launch = child(e, "Launch").unwrap_or(e);
                    let website = match tag("RadioIndex")? {
                        "0" => false,
                        "1" => true,
                        _ => bail!("Unknown launch type in {name}"),
                    };
                    Step::Launch {
                        website,
                        target: content(launch, if website { "Content1" } else { "Content0" })?,
                    }
                }
                other => bail!(
                    "Unsupported XML action {other} in {name}. Try the local Razer version 4 database"
                ),
            });
        }
        media.idle()?;
        if format.sequence {
            steps = crate::bindings::parts::commands(&steps)?;
            ensure!(!steps.is_empty(), "Empty XML sequence in {name}");
        }
        out.push(Record {
            name: name.to_owned(),
            guid,
            uncertain_keys: format.uncertain_keys,
            delay_mode: child(m, "DelaySetting")
                .and_then(|v| v.text()?.trim().parse::<u8>().ok())
                .filter(|n| *n <= 3)
                .unwrap_or(0),
            steps,
        });
    }
    ensure!(!out.is_empty(), "No XML macros");
    Ok(out)
}

fn delay(event: Node<'_, '_>) -> Result<Step> {
    let millis = |value: &str| -> Result<u32> {
        let ms = value.parse::<f64>()? * 1000.;
        ensure!((0.0..=u32::MAX as f64).contains(&ms), "Invalid delay");
        Ok(ms.round() as u32)
    };
    if let Some(range) = child(event, "Number")
        && range.children().any(|n| n.is_element())
    {
        return Ok(Step::RandomDelay(
            millis(text(range, "min").context("Missing minimum delay")?)?,
            millis(text(range, "max").context("Missing maximum delay")?)?,
        ));
    }
    let value = text(event, "Number")
        .or_else(|| text(event, "delay"))
        .context("Missing delay")?;
    Ok(Step::Delay(millis(value)?))
}

fn mouse_id(version: Option<&str>, button: &str) -> Result<u8> {
    // The migration reader uses 45/46 for horizontal scroll and 9/10 for
    // vertical scroll. Also accept the older contiguous one-based IDs.
    Ok(match button {
        "SCROLL_LEFT" => 6,
        "SCROLL_RIGHT" => 7,
        "SCROLL_UP" => 8,
        "SCROLL_DOWN" => 9,
        _ => {
            let n = button.parse::<u8>()?;
            match version {
                Some("4") => n,
                Some("3") | None => match n {
                    45 => 6,
                    46 => 7,
                    _ => n.checked_sub(1).context("Invalid legacy mouse button")?,
                },
                _ => bail!("Unsupported XML mouse version"),
            }
        }
    })
}

fn child<'a, 'input>(e: Node<'a, 'input>, key: &str) -> Option<Node<'a, 'input>> {
    e.children().find(|n| n.has_tag_name(key))
}

// Preserve leading/trailing spaces and line breaks in user-authored text.
fn content(e: Node<'_, '_>, key: &str) -> Result<String> {
    let outer = child(e, key).with_context(|| format!("Missing {key}"))?;
    let value = child(outer, key).unwrap_or(outer);
    ensure!(
        !value.children().any(|node| node.is_element()),
        "Unexpected {key} content"
    );
    Ok(value
        .children()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect())
}

fn text<'a>(e: Node<'a, '_>, key: &str) -> Option<&'a str> {
    e.descendants()
        .find(|d| d.has_tag_name(key))?
        .text()
        .map(str::trim)
}
pub(super) fn virtual_key(v: u16) -> Result<u8> {
    Ok(match v {
        65..=90 => v as u8 - 65 + 4,
        49..=57 => v as u8 - 49 + 30,
        48 => 39,
        112..=123 => v as u8 - 112 + 58,
        124..=135 => v as u8 - 124 + 104,
        8 => 42,
        9 => 43,
        13 => 40,
        16 | 160 => 225,
        17 | 162 => 224,
        18 | 164 => 226,
        19 => 72,
        20 => 57,
        27 => 41,
        32 => 44,
        33 => 75,
        34 => 78,
        35 => 77,
        36 => 74,
        37 => 80,
        38 => 82,
        39 => 79,
        40 => 81,
        44 => 70,
        45 => 73,
        46 => 76,
        91 => 227,
        92 => 231,
        93 => 101,
        96 => 98,
        97..=105 => v as u8 - 97 + 89,
        106 => 85,
        107 => 87,
        109 => 86,
        110 => 99,
        111 => 84,
        144 => 83,
        145 => 71,
        161 | 310 => 229,
        163 | 285 => 228,
        165 | 312 => 230,
        186 => 51,
        187 => 46,
        188 => 54,
        189 => 45,
        190 => 55,
        191 => 56,
        192 => 53,
        219 => 47,
        220 => 49,
        221 => 48,
        222 => 52,
        226 => 100,
        _ => bail!("Unknown virtual key {v}"),
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imported_switches_preserve_their_selectors_without_choosing_a_device() -> Result<()> {
        use crate::bindings::switch::Action;
        use serde_json::json;
        let xml = b"<Macro><Name>Studio</Name><MacroEvents>
            <MacroEvent><Type>8</Type><Macro><DPIndex>2</DPIndex><RadioIndex>3</RadioIndex></Macro></MacroEvent>
            <MacroEvent><Type>11</Type><Lighting><LId>id</LId><LIndex>1</LIndex></Lighting></MacroEvent>
        </MacroEvents></Macro>";
        let mut data = json!({"macroEvents":[{"Type":8,"DPIndex":2,"RadioIndex":3},{"Type":11,"LId":"id","LIndex":1}]});
        let seq = decode(xml)?.remove(0);
        assert_eq!(seq.steps.len(), 2);
        for (i, step) in seq.steps.iter().enumerate() {
            let Step::Switch(s) = step else { panic!() };
            assert_eq!(
                **s,
                Action::Choose {
                    lighting: i == 1,
                    source: data["macroEvents"][i].clone()
                }
            );
        }
        assert!(seq.expanded_steps().is_err());
        assert_eq!(super::super::from_engine("Studio", &data, &[])?, seq);
        data["appEngine"] = json!({"events":[]});
        assert_eq!(super::super::from_engine("Studio", &data, &[])?, seq);
        data["appEngine"]["events"] =
            json!([{"type":"interdevice","value":{"type":"switchProfile","guid":"id1"}}]);
        let single = super::super::from_engine("Studio", &data, &[])?;
        assert_eq!(
            single.steps,
            [super::super::review_switch(
                false,
                data["appEngine"]["events"][0].clone()
            )?]
        );
        assert_eq!(
            serde_json::from_slice::<Sequence>(&serde_json::to_vec(&seq)?)?,
            seq
        );
        data["appEngine"]["events"][0]["value"]["type"] = json!("unsupported");
        assert!(super::super::from_engine("Studio", &data, &[]).is_err());
        data["appEngine"] = json!(null);
        data["macroEvents"][1]["LId"] = json!("a".repeat(4100));
        assert!(super::super::from_engine("Studio", &data, &[]).is_err());
        Ok(())
    }

    #[test]
    fn current_and_legacy_mouse_ids_preserve_axes_and_double_clicks() -> Result<()> {
        for (version, base) in [
            ("<Version>4</Version>", 0),
            ("<Version>3</Version>", 1),
            ("", 1),
        ] {
            let mut xml = format!("<Macro><Name>Mouse</Name>{version}<MacroEvents>");
            for (id, state) in [
                (0, 0),
                (0, 1),
                (5, 0),
                (5, 1),
                (6, 0),
                (7, 0),
                (8, 0),
                (9, 0),
            ] {
                xml.push_str(&format!(
                    "<MacroEvent><Type>2</Type><MouseEvent><MouseButton>{}</MouseButton><State>{state}</State></MouseEvent></MacroEvent>",id+base));
            }
            xml.push_str("</MacroEvents></Macro>");
            let seq = decode(xml.as_bytes())?.remove(0);
            assert_eq!(
                seq.steps,
                [
                    Step::Buttons(1),
                    Step::Buttons(0),
                    Step::DoubleClick(true),
                    Step::DoubleClick(false),
                    Step::HorizontalWheel(false),
                    Step::HorizontalWheel(true),
                    Step::Wheel(true),
                    Step::Wheel(false)
                ]
            );
            assert!(seq.encode().is_err());
        }
        Ok(())
    }

    #[test]
    fn randomized_xml_delay_is_a_range_in_seconds() -> Result<()> {
        let xml = r#"<Macro><Version>4</Version><Name>Timing</Name><MacroEvents>
          <MacroEvent><Type>0</Type><Number><min>0.001</min><max>5</max></Number></MacroEvent>
          </MacroEvents></Macro>"#;
        let seq = decode(xml.as_bytes())?.remove(0);
        assert_eq!(seq.steps, [Step::RandomDelay(1, 5000)]);
        assert!(seq.encode().is_err());
        for bad in [
            xml.replace("<max>5</max>", ""),
            xml.replace("<max>5", "<max>6"),
            xml.replace("<max>5", "<max>0"),
        ] {
            assert!(decode(bad.as_bytes()).is_err());
        }
        Ok(())
    }

    #[test]
    fn macro_reference_is_distinct_from_a_macro_definition() -> Result<()> {
        let xml = r#"<Macros>
          <Macro><Name>Parent</Name><MacroEvents>
          <MacroEvent><Type>7</Type><Macro><guid>child</guid></Macro></MacroEvent>
          </MacroEvents></Macro>
          <Macro><Name>Child</Name><Guid>child</Guid><MacroEvents>
          <MacroEvent><Type>0</Type><Delay><delay>0.25</delay></Delay></MacroEvent>
          </MacroEvents></Macro>
        </Macros>"#;
        let macros = decode(xml.as_bytes())?;
        assert_eq!(macros.len(), 2);
        assert_eq!(macros[0].steps, [Step::Macro("Child".into())]);
        assert!(decode(xml.replace("<Guid>child", "<Guid>other").as_bytes()).is_err());
        Ok(())
    }

    #[test]
    fn both_loop_formats_keep_structure_and_timing() -> Result<()> {
        let xml = r#"<Macro><Name>Test</Name><MacroEvents>
          <MacroEvent><Type>6</Type><Loop><Count>3</Count></Loop></MacroEvent>
          <MacroEvent><Type>1</Type><KeyEvent><Makecode>65</Makecode></KeyEvent></MacroEvent>
          <MacroEvent><Type>6</Type><Number>2</Number><LoopEvent><State>0</State></LoopEvent></MacroEvent>
          <MacroEvent><Type>0</Type><Delay><delay>0.125</delay></Delay></MacroEvent>
          <MacroEvent><Type>6</Type><LoopEvent><State>1</State></LoopEvent></MacroEvent>
          <MacroEvent><Type>1</Type><Delay>50</Delay><KeyEvent><Makecode>65</Makecode><State>1</State></KeyEvent></MacroEvent>
          <MacroEvent><Loop><Type>1</Type><Count>3</Count></Loop><Type>6</Type></MacroEvent>
          </MacroEvents><Version>4</Version></Macro>"#;
        let seq = decode(xml.as_bytes())?.remove(0);
        assert_eq!(
            seq.steps,
            [
                Step::LoopStart(3),
                Step::Down(4),
                Step::LoopStart(2),
                Step::Delay(125),
                Step::LoopEnd,
                Step::Delay(50),
                Step::Up(4),
                Step::LoopEnd
            ]
        );
        assert_eq!(seq.duration_range_ms().1, 900);
        assert_eq!(seq.encode_and_count()?.1, 15);
        for bad in [
            xml.replace("<Number>2</Number>", ""),
            xml.replace("<LoopEvent><State>0", "<LoopEvent><State>1"),
            xml.replace("<Count>3", "<Count>0"),
            xml.replace("<Loop><Type>1", "<Loop><Type>2"),
        ] {
            assert!(decode(bad.as_bytes()).is_err());
        }
        Ok(())
    }

    #[test]
    fn preserve_text_command_and_launch_as_passive_rows() -> Result<()> {
        let xml = r#"<Macro><Name>Local</Name><MacroEvents>
          <MacroEvent><Type>4</Type><Text><Text> A &amp; B </Text></Text></MacroEvent>
          <MacroEvent><Type>5</Type><Command><Command>echo example</Command></Command></MacroEvent>
          <MacroEvent><Type>10</Type><Launch><RadioIndex>0</RadioIndex><Content0>example.exe</Content0><Content1/></Launch></MacroEvent>
          <MacroEvent><Type>10</Type><Launch><RadioIndex>1</RadioIndex><Content0/><Content1>example.org</Content1></Launch></MacroEvent>
          </MacroEvents></Macro>"#;
        let seq = decode(xml.as_bytes())?.remove(0);
        assert_eq!(
            seq.steps,
            [
                Step::Text(" A & B ".into()),
                Step::RunCommand("echo example".into()),
                Step::Launch {
                    website: false,
                    target: "example.exe".into()
                },
                Step::Launch {
                    website: true,
                    target: "example.org".into()
                }
            ]
        );
        assert!(seq.encode().is_err());
        Ok(())
    }

    #[test]
    fn name_state_and_timing() {
        let xml = "<Macro><Name>É &amp; 漢</Name><MacroEvents><MacroEvent><Type>1</Type><KeyEvent><Makecode>65</Makecode><State>0</State></KeyEvent></MacroEvent><MacroEvent><Type>0</Type><Number>0.125</Number></MacroEvent><MacroEvent><Type>1</Type><KeyEvent><Makecode>65</Makecode><State>up</State></KeyEvent></MacroEvent></MacroEvents></Macro>";
        let s = decode(xml.as_bytes()).unwrap();
        assert_eq!(s[0].name, "É & 漢");
        assert_eq!(s[0].steps, [Step::Down(4), Step::Delay(125), Step::Up(4)]);
        assert!(decode(xml.replace("<Type>0", "<Type>17").as_bytes()).is_err());
    }
}
