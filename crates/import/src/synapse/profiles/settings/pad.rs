//! These four effect pages use numeric region identifiers. A missing entry
//! or unsupported software effect must not reset a neighboring hardware state.
use super::*;
use crate::catalog::{
    pad::{FIELDS, Field, PID},
    presets::{Palette, Preset},
};

impl Settings {
    pub(super) fn charging_pad(&mut self, d: &Value) {
        let regions = d["hardwareEffects"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        for field in FIELDS {
            let incoming = match field {
                Field::Priority => d.get("forceChromaCtrl"),
                Field::Level => d.get("brightness"),
                Field::ChargingLevel => d.get("chargingBrightness"),
                Field::Idle if d["quickEffects"].get("selectedEffectId").is_some() => {
                    d.get("quickEffects")
                }
                _ => {
                    let Ok(zone) = field.zone() else { continue };
                    let mut entries = regions.iter().filter(|v| {
                        v["regionId"] == zone || (zone == 0 && v["regionId"].is_null())
                    });
                    let first = entries.next();
                    if entries.next().is_some() {
                        self.skipped += 1;
                        continue;
                    }
                    first
                }
            };
            let Some(entry) = incoming.filter(|e| !e.is_null()) else {
                continue;
            };
            if let Some(v) = decode(field, entry).filter(|v| field.accepts(*v)) {
                self.connections
                    .entry(PID)
                    .or_default()
                    .insert(field.label().into(), v);
            } else {
                self.skipped += 1;
            }
        }
    }
}

fn decode(field: Field, entry: &Value) -> Option<Setting> {
    match field {
        Field::Priority => return entry.as_bool().map(Setting::Toggle),
        Field::Level | Field::ChargingLevel => {
            let n = match entry.get("isEnabled") {
                Some(Value::Bool(false)) => 0,
                None | Some(Value::Bool(true)) => entry["value"].as_u64().filter(|x| *x <= 100)?,
                _ => return None,
            };
            let b = (n * 255 / 100) as u8;
            return Some(if field == Field::Level {
                Setting::Brightness(b)
            } else {
                Setting::ChargingLevels([b; 2])
            });
        }
        _ => (),
    }
    let effect = &entry["selectedEffectId"];
    let setting = &entry["selectedEffectSetting"];
    let col = |name: &str| effects::color(&setting[name]).ok();
    let fast = effect == "FAST_WAVE";
    let id = if fast { 4 } else { effect.as_u64()? };
    let speed = match setting.get("speed") {
        None | Some(Value::Null) => 0,
        Some(n) => n.as_u64()?,
    };
    Some(match id {
        0 => Setting::Effect(0, [0; 3]),
        1 => Setting::Effect(1, col("color1")?),
        2 if speed == 0 => {
            if setting["isRandom"] == true {
                Setting::Preset(Preset::Breathing(Palette::Random))
            } else {
                let a = col("color1")?;
                if setting["color2"].is_null() || setting["color2"] == "no-color" {
                    Setting::Effect(2, a)
                } else {
                    Setting::Preset(Preset::Breathing(Palette::Pair(a, col("color2")?)))
                }
            }
        }
        3 if speed == 0 => Setting::Effect(3, [0; 3]),
        4 if setting["pattern"].is_null() || setting["pattern"] == 0 => {
            let direction = match setting.get("direction") {
                None | Some(Value::Null) => 1,
                Some(n) if *n == 2 => 1,
                Some(n) if *n == 1 => 2,
                _ => return None,
            };
            let rate = if fast {
                16
            } else {
                match speed {
                    0 => 33,
                    1..=5 => [75, 55, 40, 25, 15][speed as usize - 1],
                    _ => return None,
                }
            };
            Setting::Preset(Preset::Wave { direction, rate })
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn four_regions_are_imported_by_id_and_survive_file_validation() {
        let d = json!({
            "forceChromaCtrl":true,
            "brightness":{"value":26,"isEnabled":false},
            "chargingBrightness":{"value":60,"isEnabled":true},
            "quickEffects":{"selectedEffectId":1,"selectedEffectSetting":{"color1":"#01AC03"}},
            "hardwareEffects":[
             {"regionId":33,"selectedEffectId":"FAST_WAVE","selectedEffectSetting":{"direction":1}},
             {"selectedEffectId":3},
             {"regionId":34,"selectedEffectId":2,"selectedEffectSetting":{"color1":"#00ff00","color2":"no-color"}},
             {"regionId":32,"selectedEffectId":4,"selectedEffectSetting":{"direction":2,"speed":2}}
            ]
        });
        let profile = Settings::read(&PRODUCTS[&PID], &d);
        let set = &profile.connections[&PID];
        for (f, expected) in [
            (Field::Level, Setting::Brightness(0)),
            (Field::ChargingLevel, Setting::ChargingLevels([153; 2])),
            (Field::Priority, Setting::Toggle(true)),
            (Field::Idle, Setting::Effect(1, [1, 172, 3])),
            (
                Field::Charge,
                Setting::Preset(Preset::Wave {
                    direction: 1,
                    rate: 55,
                }),
            ),
            (
                Field::Fast,
                Setting::Preset(Preset::Wave {
                    direction: 2,
                    rate: 16,
                }),
            ),
            (Field::Full, Setting::Effect(2, [0, 255, 0])),
        ] {
            assert_eq!(set[f.label()], expected);
            assert!(crate::catalog::saved::accepts(PID, f.label(), expected));
        }
        assert!(!crate::catalog::saved::accepts(
            PID,
            Field::ChargingLevel.label(),
            Setting::ChargingLevels([10, 11])
        ));
    }
    #[test]
    fn conflicting_unknown_and_incomplete_regions_cannot_become_an_off_command() {
        let profile = Settings::read(
            &PRODUCTS[&PID],
            &json!({
                "hardwareEffects":[
                    {"selectedEffectId":3},
                    {"regionId":32,"selectedEffectId":4},
                    {"regionId":32,"selectedEffectId":0},
                    {"regionId":33,"selectedEffectId":14},
                    {"regionId":34,"selectedEffectId":1}
                ]
            }),
        );
        assert_eq!(profile.connections[&PID].len(), 1);
        assert_eq!(
            profile.connections[&PID][Field::Idle.label()],
            Setting::Effect(3, [0; 3])
        );
        assert!(profile.skipped >= 3);
    }
}
