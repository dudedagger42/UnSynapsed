//! Keep geometry in the selected profile. A wiring edit never implicitly changes the controller.
use super::*;
use crate::catalog::{
    Control, Value,
    strips::{self, FANS, KEY, Port, Wiring},
};

fn outline(ui: &mut Ui, port: &Port) {
    let pts = port.points();
    if pts.is_empty() {
        return;
    }
    let mut b = Rect::NOTHING;
    for &[x, y] in &pts {
        b.extend_with(pos2(x, y));
    }
    let (r, _) = ui.allocate_exact_size(
        vec2(
            ui.available_width(),
            if b.height() < 0.01 { 42. } else { 118. },
        ),
        Sense::hover(),
    );
    let scale = ((r.width() - 18.) / b.width().max(1.))
        .min((r.height() - 18.) / b.height().max(1.))
        .clamp(1., 24.);
    let radius = (scale * 0.35).clamp(1., 5.);
    let coords = pts
        .into_iter()
        .map(|[x, y]| r.center() + (pos2(x, y) - b.center()) * scale);
    for (i, c) in coords.enumerate() {
        ui.painter()
            .circle_filled(c, radius, if i == 0 { Color32::WHITE } else { accent() });
    }
}
fn divide(port: &mut Port) {
    let Some(last) = port.lengths.last_mut() else {
        return;
    };
    if *last > 1 {
        let size = *last / 2;
        *last -= size;
        port.lengths.push(size);
    }
}
fn straight(port: &mut Port, n: u8) {
    port.fan = false;
    port.lengths = vec![n];
}
fn edit_port(ui: &mut Ui, entry: &mut Port, n: u8, limit: u8) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Port name");
        ui.add(
            TextEdit::singleline(&mut entry.name)
                .char_limit(64)
                .desired_width(180.),
        );
    });
    if let Some(i) = option_strip(ui, &["LED Strip", "Fan"], usize::from(entry.fan))
        && (i == 1) != entry.fan
    {
        if i == 1 {
            entry.fan = true;
            entry.lengths = vec![if FANS.contains(&n) { n } else { 12 }]
        } else {
            straight(entry, n)
        }
    }
    if entry.lengths.is_empty() {
        straight(entry, n)
    }
    if entry.validate(limit) {
        outline(ui, entry);
    }
    let mut remove = None;
    let fan = entry.fan;
    let count = entry.lengths.len();
    for (i, value) in entry.lengths.iter_mut().enumerate() {
        ui.push_id(i, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{} {}", if fan { "Fan" } else { "Section" }, i + 1));
                if fan {
                    ComboBox::from_id_salt("fan-size")
                        .selected_text(format!("{value} LEDs"))
                        .show_ui(ui, |ui| {
                            for n in FANS {
                                ui.selectable_value(value, n, format!("{n} LEDs"));
                            }
                        });
                } else {
                    ui.add(DragValue::new(value).range(1..=limit).suffix(" LEDs"));
                }
                if count > 1 && small(ui, "Remove").clicked() {
                    remove = Some(i)
                }
            })
        });
    }
    if let Some(i) = remove {
        let freed = entry.lengths.remove(i);
        if !fan {
            let k = i.saturating_sub(1);
            entry.lengths[k] = entry.lengths[k].saturating_add(freed).min(limit);
        }
    }
    ui.horizontal_wrapped(|ui| {
        if fan {
            let size = *entry.lengths.last().unwrap_or(&12);
            let room = u32::from(limit).saturating_sub(entry.count());
            if room >= u32::from(FANS[0]) && small(ui, "Add fan").clicked() {
                entry.lengths.push(if room >= u32::from(size) {
                    size
                } else {
                    FANS[0]
                });
            }
        } else if entry.lengths.len() < 4
            && entry.lengths.last().is_some_and(|v| *v > 1)
            && small(ui, "Add 90° bend").clicked()
        {
            divide(entry)
        }
        if small(ui, "Straight strip").clicked() {
            straight(entry, n);
        }
    });
}
impl App {
    pub(super) fn port_card(&mut self, ui: &mut Ui, p: &Product, form: &mut Form) {
        let Some((_, rows, limit)) = strips::spec(p.pid) else {
            return;
        };
        let ports = self
            .hardware
            .readings
            .iter()
            .find_map(|(c, r, _)| match (c, r) {
                (Control::Ports, Ok(Value::Ports(v))) if v.limits(p.pid).is_ok() => Some(*v),
                _ => None,
            });
        let selected = self.library.products.get(&p.model).map(|set| &set.selected);
        let id = ui.id().with(("wiring", p.pid, selected));
        let mut layout = match form.get(KEY) {
            Some(Preference::Wiring(v)) if v.validate(p.pid).is_ok() => (**v).clone(),
            _ => Wiring::default(),
        };
        let connected = |i| ports.is_none_or(|v| v.length(i) > 0);
        let mut i = ui
            .data(|d| d.get_temp::<usize>(id))
            .filter(|i| *i < usize::from(rows) && connected(*i))
            .or_else(|| (0..usize::from(rows)).find(|&i| connected(i)))
            .unwrap_or(0);
        ui.horizontal_wrapped(|ui| {
            for index in 0..usize::from(rows) {
                let name = &layout.0[index].name;
                let label = if name.is_empty() {
                    format!("Port {}", index + 1)
                } else {
                    format!("{} · {name}", index + 1)
                };
                ui.add_enabled_ui(connected(index), |ui| {
                    ui.selectable_value(&mut i, index, label)
                });
            }
        });
        ui.data_mut(|d| d.insert_temp(id, i));
        if connected(i) {
            let n = ports
                .map(|v| v.length(i) as u8)
                .unwrap_or_else(|| (layout.0[i].count() as u8).max(1));
            let mut staged = None;
            ui.push_id((id, i), |ui| {
                self.local_gesture(ui, p, form, |ui, form| {
                    let mut change = ui.data(|d| d.get_temp::<Port>(id.with(i))).unwrap_or_else(|| layout.0[i].clone());
                    if change.lengths.is_empty() {
                        straight(&mut change, n)
                    }
                    let was = change.clone();
                    edit_port(ui, &mut change, n, limit);
                    let leds = change.count();
                    layout.0[i] = change.clone();
                    if let Err(err) = layout.validate(p.pid) {
                        if !change.fan && change.crosses() {
                            caption(ui, "Shorten the final section so the strip doesn’t cross itself.")
                        } else if leds > u32::from(limit) {
                            caption(ui, format!("Choose at most {limit} LEDs for this port."))
                        } else {
                            caption(ui, err.to_string())
                        }
                        ui.data_mut(|d| d.insert_temp(id.with(i), change));
                        return;
                    }
                    ui.data_mut(|d| d.remove::<Port>(id.with(i)));
                    if change != was {
                        form.set(KEY.into(), Preference::Wiring(Box::new(layout.clone())));
                    }
                    if ports.is_some() && leds != u32::from(n) {
                        caption(
                            ui,
                            format!("Layout uses {leds} LEDs. Studio will use a straight strip until the count matches the {n} on this port."),
                        );
                        if small(ui, "Use layout count").clicked() {
                            staged = Some(leds as u8);
                        }
                    } else {
                        caption(ui, format!("{leds} LEDs · Saved with this profile for Studio. White marks the first LED."));
                    }
                });
            });
            if let Some(leds) = staged
                && let Some((_, _, Some(Value::Ports(v)))) = self
                    .hardware
                    .readings
                    .iter_mut()
                    .find(|(c, _, _)| *c == Control::Ports)
            {
                v.configured[i] = leds;
            }
        }
        ui.separator();
        ui.label("Controller LED counts");
        self.product_controls(ui, p.pid, Some(("Customize", "ARGB Port")));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bends_keep_every_led_in_wire_order() {
        let mut a = Port::default();
        straight(&mut a, 40);
        divide(&mut a);
        divide(&mut a);
        divide(&mut a);
        assert_eq!(a.lengths, [20, 10, 5, 5]);
        assert!(a.validate(80));
        assert_eq!(a.points().len(), 40);
    }
}
