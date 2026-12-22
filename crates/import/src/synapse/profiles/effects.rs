//! Synapse quick-effect IDs differ from wire IDs (and from our own dual
//! breathing variant). The selected region does not identify individual LEDs.
use super::*;

pub(super) fn color(value: &Value) -> Result<[u8; 3]> {
    let raw = value
        .as_str()
        .and_then(|s| s.strip_prefix('#'))
        .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("Invalid effect color")?;
    let [_, r, g, b] = u32::from_str_radix(raw, 16)?.to_be_bytes();
    Ok([r, g, b])
}

pub(super) fn light(data: &Value, target: Target) -> Result<Light> {
    let fx = &data["quickEffects"];
    let settings = &fx["selectedEffectSetting"];
    let id = num::<u8>(&fx["selectedEffectId"])?;
    let mut light = Light {
        effect: id,
        disabled: data["brightness"]["isEnabled"] == false,
        level: num(&data["brightness"]["value"])?,
        ..Default::default()
    };
    let primary = || match settings.get("color1") {
        Some(value) => color(value),
        // Synapse uses this preset when the user never edited the effect.
        None => Ok([0, 255, 0]),
    };
    match id {
        0 | 3 => {}
        1 => light.rgb = primary()?,
        2 => {
            light.random = settings["isRandom"] == true;
            if !light.random {
                light.rgb = primary()?;
                if let Some(alt) = settings.get("color2")
                    && !alt.is_null()
                    && alt != "no-color"
                {
                    light.alt = color(alt)?;
                    light.effect = 6;
                }
            }
        }
        4 if target == Target::Dock => {
            light.reverse = match settings.get("direction") {
                None => true,
                Some(value) => match num::<u8>(value)? {
                    1 => false,
                    2 => true,
                    _ => bail!("Unsupported dock wave direction"),
                },
            };
            light.speed = 2;
        }
        5 if target == Target::Mouse => {
            light.rgb = primary()?;
            light.speed = settings
                .get("duration")
                .map(num::<u8>)
                .transpose()?
                .unwrap_or(2);
            ensure!((1..=3).contains(&light.speed), "Invalid reactive duration");
        }
        8 | 14 | 19 if target == Target::Dock => {
            light.effect = match id {
                8 => 8,
                14 => 7,
                _ => 9,
            };
            if id == 19 {
                if let Some(v) = settings.get("color1") {
                    light.rgb = color(v)?;
                }
                if let Some(v) = settings.get("color2") {
                    light.alt = color(v)?;
                }
            }
        }
        12 => {
            light.effect = 10;
            if let Some(v) = settings.get("color1") {
                light.rgb = color(v)?;
            }
            if let Some(v) = settings.get("color2") {
                light.alt = color(v)?;
            }
        }
        _ => bail!("Unsupported quick effect {id}"),
    }
    Ok(light)
}
