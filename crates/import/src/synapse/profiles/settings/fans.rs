//! Imported fan profiles are recipes only. A local profile switch never
//! claims a fan port or a system temperature reader.
use super::*;
use crate::catalog::vent::{self, CORE, Curve, Mode, PAD, PWM, Plans, Program, Source};

impl Settings {
    pub(super) fn fan_plans(&mut self, d: &Value) {
        if self.model == crate::catalog::hanbo::PID {
            return self.cooler(d);
        }
        let pid = self.model;
        let mut s = Plans::default();
        if pid == PWM {
            let Some(list) = d["ports"].as_array() else {
                return;
            };
            let config = &d["portsConfig"];
            s.linked = config["isPortLinked"] == true;
            s.selected = number(&config["currentActivePort"])
                .and_then(|v| v.checked_sub(25))
                .filter(|n| vent::ports(pid).contains(n));
            for port in vent::ports(pid) {
                let mut entries = list.iter().filter(|e| e["id"] == port + 25);
                let Some(v) = entries.next() else { continue };
                if entries.next().is_some() {
                    self.skipped += 1;
                    continue;
                }
                if let Some(name) = v["name"].as_str().map(str::trim).filter(|x| {
                    !x.is_empty() && x.chars().count() <= 40 && !x.chars().any(char::is_control)
                }) {
                    s.names.insert(port, name.into());
                }
                if let Some(p) = pwm(&v["thermal"]).filter(|p| p.validate(pid).is_ok()) {
                    s.channels.insert(port, p);
                } else {
                    self.skipped += 1
                }
            }
        } else {
            let result = match pid {
                PAD if d["fanController"].is_object() => {
                    let v = &d["fanController"];
                    s.show_rpm = v["showInRPM"] == true;
                    pad(v)
                }
                CORE if d["fiverFanController"].is_object() => {
                    s.show_rpm = true;
                    core(&d["fiverFanController"])
                }
                _ => return,
            };
            let Some(p) = result else {
                self.skipped += 1;
                return;
            };
            s.channels.insert(1, p);
        }
        if s.validate(pid).is_ok() {
            self.local
                .insert(vent::key(pid), Preference::Fans(Box::new(s)));
        } else if !s.channels.is_empty() {
            self.skipped += 1;
        }
    }
}
fn number(v: &Value) -> Option<u8> {
    v.as_u64()?.try_into().ok()
}
fn points(p: &mut Program, source: Source, index: u8, points: &Value) -> Option<()> {
    if points.is_null() {
        return Some(());
    }
    let rows = points.as_array()?;
    if !(2..=16).contains(&rows.len()) {
        return None;
    }
    let values = rows
        .iter()
        .map(|r| {
            let t = number(&r["temperature"])?;
            let speed = r["fanSpeedValue"].as_u64()?.try_into().ok()?;
            Some((t, speed))
        })
        .collect::<Option<Vec<_>>>()?;
    p.curves.push(Curve {
        source,
        index,
        points: values,
    });
    Some(())
}
fn pwm(v: &Value) -> Option<Program> {
    let c = &v["activeThermalIndicator"];
    if c["isEnabled"] != true {
        return None;
    }
    let mut p = Program::default_for(PWM);
    match c["modeSelected"].as_str()? {
        "MANUAL" => p.mode = Mode::Fixed,
        "ADVANCED" => p.mode = Mode::Curve,
        "QUIET" => p.index = 0,
        "NORMAL" => p.index = 1,
        "PERFORMANCE" => p.index = 2,
        _ => return None,
    }
    if !v["fanSpeedValue"].is_null() || p.mode == Mode::Fixed {
        p.levels[0] = u16::from(number(&v["fanSpeedValue"])?);
    }
    points(&mut p, Source::Cpu, 0, &v["advancedSetting"])?;
    if p.mode == Mode::Curve && p.curves.is_empty() {
        return None;
    }
    Some(p)
}
fn pad(v: &Value) -> Option<Program> {
    let mut p = Program::default_for(PAD);
    p.mode = if v["isEnabled"] == false {
        Mode::Off
    } else {
        match number(&v["activeMode"])? {
            1 => Mode::Fixed,
            2 => Mode::Curve,
            _ => return None,
        }
    };
    let f = &v["fixed"];
    if !f.is_null() {
        p.fixed = number(&f["active"])?;
        for (i, k) in ["low", "mid", "high"].iter().enumerate() {
            p.levels[i] = f[*k].as_u64()?.try_into().ok()?;
        }
    } else if p.mode == Mode::Fixed {
        return None;
    }
    let smart = &v["smart"];
    if !smart.is_null() {
        p.source = match smart["activeObject"].as_str()? {
            "cpu" => Source::Cpu,
            "gpu" => Source::Gpu,
            "cpu_gpu" => Source::Both,
            _ => return None,
        };
        p.index = number(&smart["active"])?.checked_sub(3)?;
        for (key, sensor) in [
            ("cpu", Source::Cpu),
            ("gpu", Source::Gpu),
            ("cpu_gpu", Source::Both),
        ] {
            for (index, mode) in ["quiet", "balanced", "performance"].iter().enumerate() {
                points(&mut p, sensor, index as u8, &smart[key][*mode])?;
            }
        }
    }
    if p.mode == Mode::Curve
        && !p
            .curves
            .iter()
            .any(|c| c.source == p.source && c.index == p.index)
    {
        return None;
    }
    Some(p)
}
fn core(v: &Value) -> Option<Program> {
    let mut p = Program::default_for(CORE);
    p.mode = match v["fanMode"].as_str()? {
        "Auto" => Mode::Auto,
        "Manual" => Mode::Curve,
        _ => return None,
    };
    let index = |s: &Value| match s.as_str()? {
        "quiet" => Some(0),
        "balanced" => Some(1),
        "performance" => Some(2),
        _ => None,
    };
    p.index = index(&v["activeManualPreset"])?;
    for item in v["manualPresets"].as_array()? {
        let i = index(&item["mode"])?;
        let t = &item["smartFanCurve"];
        if p.index == i {
            p.source = match t["activeTemperatureMode"].as_str()? {
                "gpu" => Source::Gpu,
                "chassis" => Source::Chassis,
                _ => return None,
            };
        }
        points(&mut p, Source::Gpu, i, &t["gpu"])?;
        points(&mut p, Source::Chassis, i, &t["chassis"])?;
    }
    if p.mode == Mode::Curve
        && !p
            .curves
            .iter()
            .any(|c| c.source == p.source && c.index == p.index)
    {
        return None;
    }
    Some(p)
}

impl Settings {
    fn cooler(&mut self, d: &Value) {
        use crate::catalog::hanbo::{Mode, PID, Part, Setting as Cooler};
        let rows = d["ports"].as_array().map_or(&[][..], Vec::as_slice);
        let lookup = |n: u8| {
            let mut iter = rows.iter().filter(|e| e["id"] == n);
            let first = iter.next()?;
            iter.next().is_none().then_some(first)
        };
        let brightness = || {
            let level = |x: &Value| number(&x["value"]).filter(|v| *v <= 100);
            let global = &d["brightness"];
            if global["isEnabled"] == false {
                return Some((0, 0));
            }
            if global["isGlobalBrightness"] == true {
                let n = level(global)?;
                Some((n, n))
            } else {
                Some((
                    level(&lookup(2)?["brightness"])?,
                    level(&lookup(1)?["brightness"])?,
                ))
            }
        };
        if let Some((x, y)) = brightness() {
            self.connections.entry(PID).or_default().insert(
                Control::CoolingLights.label().into(),
                Setting::CoolingLights(x, y),
            );
        } else if d["brightness"].is_object() {
            self.skipped += 1
        }
        for (id, part) in [(1, Part::Fan), (2, Part::Pump)] {
            let Some(thermal) = lookup(id).and_then(|p| p.get("thermal")) else {
                continue;
            };
            let mode = || {
                let label = thermal["activeThermalIndicator"]["modeSelected"].as_str()?;
                let choice = Mode::ALL
                    .into_iter()
                    .find(|m| m.label().eq_ignore_ascii_case(label))?;
                let mut s = Cooler::new(part, choice);
                if choice == Mode::Advanced {
                    let data = thermal["advancedSetting"].as_array()?;
                    if data.len() != part.count() {
                        return None;
                    }
                    for (n, v) in s.curve.iter_mut().zip(data) {
                        *n = number(v)?;
                    }
                }
                s.valid(part).then_some(s)
            };
            if let Some(v) = mode() {
                self.connections
                    .entry(PID)
                    .or_default()
                    .insert(Control::Cooler(part).label().into(), Setting::Cooler(v));
            } else {
                self.skipped += 1
            }
        }
    }
}
#[cfg(test)]
#[test]
fn cooler_import_preserves_the_correct_port_order_and_skips_malformed_curves() {
    use crate::catalog::hanbo::{Mode, PID, Part, Setting as Cooler};
    use serde_json::json;
    let mut d = json!({"brightness":{"isEnabled":true,"isGlobalBrightness":false},
  "ports":[{"id":1,"brightness":{"value":32},"thermal":{"activeThermalIndicator":{"modeSelected":"PERFORMANCE"}}},
  {"id":2,"brightness":{"value":72},"thermal":{"activeThermalIndicator":{"modeSelected":"ADVANCED"},"advancedSetting":[20,40,60,80,100]}},
  {"id":4,"quickEffects":{"selectedEffectId":3}}]});
    let get = |d: &Value| Settings::read(&PRODUCTS[&PID], d);
    let settings = get(&d);
    let map = &settings.connections[&PID];
    assert_eq!(
        map[Control::CoolingLights.label()],
        Setting::CoolingLights(72, 32)
    );
    assert_eq!(
        map["Pump"],
        Setting::Cooler(Cooler::new(Part::Pump, Mode::Advanced))
    );
    assert_eq!(
        map["Fan"],
        Setting::Cooler(Cooler::new(Part::Fan, Mode::Performance))
    );
    for (k, &v) in map {
        assert!(crate::catalog::saved::accepts(PID, k, v));
    }
    d["ports"][1]["thermal"]["advancedSetting"] = json!([20, 30, 40, 50, 60, 80, 100]);
    d["brightness"]["isGlobalBrightness"] = json!(true);
    d["brightness"]["value"] = json!(11);
    let result = get(&d);
    assert!(!result.connections[&PID].contains_key("Pump"));
    assert_eq!(
        result.connections[&PID][Control::CoolingLights.label()],
        Setting::CoolingLights(11, 11)
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn get(pid: u16, d: Value) -> Plans {
        assert!(supported(&PRODUCTS[&pid]));
        let s = Settings::read(&PRODUCTS[&pid], &d);
        let Preference::Fans(bank) = &s.local[&vent::key(pid)] else {
            panic!()
        };
        (**bank).clone()
    }
    #[test]
    fn fan_profiles_keep_channel_ids_and_independent_curves() {
        let p = get(
            PWM,
            json!({"portsConfig":{"isPortLinked":true,"currentActivePort":32},"ports":[
               {"id":32,"name":"Intake","thermal":{"fanSpeedValue":45,"activeThermalIndicator":{"isEnabled":true,"modeSelected":"MANUAL"}}},
               {"id":26,"thermal":{"activeThermalIndicator":{"isEnabled":true,"modeSelected":"QUIET"}}},
               {"id":27,"thermal":{"activeThermalIndicator":{"isEnabled":false,"modeSelected":"NORMAL"}}}
            ]}),
        );
        assert!(p.linked);
        assert_eq!(p.selected, Some(7));
        assert_eq!(p.channels[&7].levels[0], 45);
        assert_eq!(p.names[&7], "Intake");
        assert_eq!(p.channels.len(), 2);
        let pts = json!([{"temperature":20,"fanSpeedValue":1300},{"temperature":80,"fanSpeedValue":2400}]);
        let q = get(
            PAD,
            json!({"fanController":{"activeMode":2,"isEnabled":true,"fixed":{"active":0,"low":1250,"mid":1500,"high":2250},"smart":{"active":4,"activeObject":"cpu_gpu","cpu_gpu":{"balanced":pts}}}}),
        );
        let h = get(
            CORE,
            json!({"fiverFanController":{"fanMode":"Manual","activeManualPreset":"performance","manualPresets":[{"mode":"performance","smartFanCurve":{"activeTemperatureMode":"chassis","chassis":pts}}]}}),
        );
        assert_eq!(q.channels[&1].source, Source::Both);
        assert_eq!(q.channels[&1].levels[0], 1250);
        assert_eq!(h.channels[&1].source, Source::Chassis);
        assert_eq!(q.channels[&1].points(PAD), h.channels[&1].points(CORE));
        assert_eq!(h.channels[&1].at(CORE, 500), 1850);
    }
}
