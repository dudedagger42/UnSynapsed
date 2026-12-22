use super::*;
use crate::catalog::system::cooling::{Setting, level_name, modes};

pub(super) fn editor(ui: &mut Ui, pid: u16, v: &mut Setting) {
    let current = modes(pid)
        .iter()
        .find(|m| m.code(v.battery) == v.code && m.shown(v.battery));
    let Some(current) = current else {
        ui.label("Refresh to check the current power source.");
        return;
    };
    caption(
        ui,
        if v.battery {
            "On Battery"
        } else {
            "Plugged In"
        },
    );
    if current.pad {
        ui.label("HyperBoost is controlled by the active cooling pad policy.");
        return;
    }
    if let Some(reason) = v.fan_warning() {
        caption(ui, reason);
        return;
    }
    if let Some(reason) = v.adapter_warning() {
        ui.label(format!(
            "{reason}. Only Balanced with automatic cooling is available."
        ));
    }
    let initial = v.code;
    let battery = v.battery;
    ui.horizontal_wrapped(|ui| {
        for m in modes(pid).iter().filter(|m| m.shown(battery) && !m.pad) {
            ui.add_enabled_ui(v.adequate() || m.code(false) == 0, |ui| {
                let code = m.code(v.battery);
                if ui.selectable_label(v.code == code, m.name).clicked() {
                    v.select(code);
                }
            });
        }
    });
    if v.code != initial {
        return;
    }
    let adequate = v.adequate();
    if let Some(levels) = v.levels.as_mut() {
        if levels.iter().all(|n| *n <= 2) {
            ui.add_enabled_ui(adequate, |ui| {
                for (n, kind) in levels.iter_mut().zip(["CPU", "GPU"]) {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(kind);
                        for x in 0..=2 {
                            ui.selectable_value(n, x, level_name(x));
                        }
                    });
                }
            });
        } else {
            caption(
                ui,
                "A custom power override is active. Return to standard CPU and GPU levels before changing individual presets.",
            );
        }
    }
    if v.battery || !current.fixed || !adequate {
        if v.fixed() && ui.button("Return to automatic fan control").clicked() {
            v.set_rpm(0);
        }
        return;
    }
    ui.add_space(8.);
    ui.label("FAN CONTROL");
    ui.horizontal_wrapped(|ui| {
        if ui.selectable_label(!v.fixed(), "Auto (Default)").clicked() {
            v.set_rpm(0);
        }
        if let Some(range) = v.limits
            && ui.selectable_label(v.fixed(), "Fixed Fan Speed").clicked()
            && !v.fixed()
        {
            v.set_rpm(range.default);
        }
    });
    if let Some(l) = v.limits {
        if let Some(target) = v.target()
            && l.allows(target)
        {
            let mut rpm = u16::from(target) * 100;
            if amount(
                ui,
                "fan-rpm",
                &mut rpm,
                u16::from(l.min) * 100..=u16::from(l.max) * 100,
                100,
                " RPM",
                true,
            ) {
                v.set_rpm((rpm / 100) as u8);
            }
        } else if v.fixed() {
            caption(
                ui,
                "Use Auto to reset individual fan targets before choosing a shared speed.",
            );
        } else {
            caption(
                ui,
                format!(
                    "{}–{} RPM for this mode",
                    u16::from(l.min) * 100,
                    u16::from(l.max) * 100
                ),
            );
        }
        if l != current.reference {
            caption(
                ui,
                "Using the speed limits reported by this cooling assembly.",
            );
        }
    } else {
        caption(
            ui,
            "The controller did not supply a usable speed range. Only automatic control is available.",
        );
    }
}
