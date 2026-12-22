//! Synapse stores the gallery as a list with a separate selected GUID. A
//! stale selection must not turn into Default or another surface on import.
use super::*;
use crate::catalog::calibration::surfaces::{self, Bank, Mat, Sample, Spec};

fn get_sample(s: &Spec, v: &Value) -> Option<Sample> {
    if !s.laser() {
        return Some(Sample::Optical {
            shutter: [num(&v["Param0"]).ok()?, num(&v["Param1"]).ok()?],
            quality: num(&v["Param7"]).ok()?,
        });
    }
    let fields = [
        "xOffset",
        "xSwing",
        "xTIAGain",
        "xReferenceHeightA",
        "xReferenceHeightB",
        "temperatureVarA",
        "temperatureVarB",
        "yOffset",
        "ySwing",
        "yTIAGain",
        "yReferenceHeightA",
        "yReferenceHeightB",
    ];
    let mut base = [0; 12];
    for (slot, key) in base.iter_mut().zip(fields) {
        *slot = num(&v[key]).ok()?
    }
    let mean = v["mean"].as_f64()?;
    let deviation = v["standardDeviation"].as_f64()?;
    let strength = v["VPower"].as_f64()?;
    if !(0.0..=8160.).contains(&mean)
        || !(0.0..=8160.).contains(&deviation)
        || !(0.0..=4294967296.).contains(&strength)
    {
        return None;
    }
    // The hardware guard also compares all eight untouched coefficients
    // and the relative reference heights with the actual sensor before use.
    Some(Sample::Laser {
        base,
        mean: mean as i32,
        thresholds: surfaces::thresholds(deviation, strength),
    })
}
fn decode(s: &Spec, row: &Value, cal: &Value, level: u8) -> Option<Mat> {
    let (key, sample) = match row["type"].as_str()? {
        "preset" => {
            let raw = row["surfaceId"].as_str()?;
            let key = raw.replace('_', "").to_ascii_lowercase();
            if !s.mats.contains(&key) {
                return None;
            }
            let sample = if s.laser() {
                Some(get_sample(s, &cal["presetSensorData"])?)
            } else {
                None
            };
            (key, sample)
        }
        "custom" if s.custom => {
            let name = row["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Custom");
            (name.to_owned(), Some(get_sample(s, &row["sensorData"])?))
        }
        _ => return None,
    };
    let mat = Mat { key, level, sample };
    s.setting(&mat).ok()?;
    Some(mat)
}
impl Settings {
    pub(super) fn surfaces(&mut self, cal: &Value) -> Option<Setting> {
        let s = surfaces::spec(self.model)?;
        let list = cal["profiles"].as_array().filter(|v| v.len() <= 65)?;
        let guid = cal["selectedProfile"]["guid"]
            .as_str()
            .filter(|s| !s.is_empty());
        let mut selected = None;
        let mut bank = Bank::default();
        for row in list {
            let active = guid.is_some_and(|key| row["guid"] == key);
            if row["type"] == "default" {
                if active
                    || guid.is_none()
                        && (cal["selectedProfile"]["type"] == "default" || list.len() == 1)
                {
                    selected = Some(surfaces::Setting::Automatic)
                }
                continue;
            }
            let level = if s.smart() && cal["presetTracking"]["isAsymmetric"].is_boolean() {
                if cal["presetTracking"]["isAsymmetric"] == true {
                    continue;
                }
                num(&cal["presetTracking"]["surfaceDistance"]).ok()?
            } else {
                num(&cal["liftOffRangeValue"]).ok()?
            };
            if let Some(mat) = decode(s, row, cal, level) {
                if active {
                    if selected.is_some() {
                        return None;
                    }
                    selected = Some(s.setting(&mat).ok()?);
                    bank.selected = Some(bank.mats.len());
                }
                bank.mats.push(mat);
            }
        }
        if !bank.mats.is_empty() {
            bank.validate(self.model).ok()?;
            self.local
                .insert(surfaces::KEY.into(), Preference::Surfaces(Box::new(bank)));
        }
        selected.map(Setting::Mat)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn surfaces_follow_guid_and_sensor_across_cable_and_receiver() {
        let mut cal = json!({"profiles":[{"type":"default","guid":"A"},{"type":"preset","guid":"B","surfaceId":"Goliathus_Speed"},{"type":"custom","name":"Desk","guid":"C","sensorData":{"Param0":11,"Param1":15,"Param7":50}}],"selectedProfile":{"guid":"C"},"liftOffRangeValue":5});
        let apply = |cal: &Value| Settings::read(&PRODUCTS[&112], &json!({"calibration":cal}));
        let set = apply(&cal);
        let Preference::Surfaces(bank) = &set.local[surfaces::KEY] else {
            unreachable!()
        };
        assert_eq!(bank.mats.len(), 2);
        assert_eq!(bank.current().unwrap().key, "Desk");
        for pid in [111, 112] {
            assert_eq!(
                set.connections[&pid][Control::Surface.label()],
                Setting::Mat(surfaces::Setting::Optical([10, 16, 131, 0, 0, 0, 0, 30]))
            );
        }
        cal["profiles"].as_array_mut().unwrap().swap(1, 2);
        let sorted = apply(&cal);
        assert_eq!(sorted.connections, set.connections);
        let Preference::Surfaces(reordered) = &sorted.local[surfaces::KEY] else {
            unreachable!()
        };
        assert_eq!(reordered.current(), bank.current());
        cal["selectedProfile"]["guid"] = json!("disappeared");
        assert!(
            !apply(&cal)
                .connections
                .values()
                .any(|x| x.contains_key(Control::Surface.label()))
        );
        cal["selectedProfile"]["guid"] = json!("A");
        assert_eq!(
            apply(&cal).connections[&112][Control::Surface.label()],
            Setting::Mat(surfaces::Setting::Automatic)
        );
    }
}
