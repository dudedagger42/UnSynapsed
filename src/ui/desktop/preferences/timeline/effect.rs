use super::*;

pub(super) fn motion(ui: &mut Ui, l: &mut Layer, center: &mut bool) {
    let k = l.kind;
    if matches!(k, Kind::Battery | Kind::Static) {
        return;
    }
    ui.separator();
    if k == Kind::Reactive {
        ui.label("Fade duration");
        ui.horizontal_wrapped(|ui| {
            for (ms, name) in crate::studio::REACTIVE_DURATIONS
                .into_iter()
                .zip(["Fast", "Medium", "Slow"])
            {
                ui.selectable_value(&mut l.motion.period, Some(ms), name)
                    .on_hover_text(format!("{ms} ms"));
            }
        });
        ui.checkbox(&mut l.motion.random_color, "Random color");
        ui.weak("Hover over a key to preview. For device playback, use one visible layer with a fixed color across a whole zone.");
        ui.weak("Layered effects sample selected keys while playing.");
        return;
    }
    if let Some(range) = k.speed() {
        let mut speed = l.motion.speed.unwrap_or_else(|| k.base_speed());
        if ui
            .add(Slider::new(&mut speed, range).text("Speed"))
            .changed()
        {
            l.motion.speed = Some(speed);
            l.motion.period = None;
        }
        if k == Kind::Wave || k == Kind::Ripple {
            let min = if k == Kind::Ripple { 100 } else { 10 };
            ui.add(
                Slider::new(&mut l.motion.width, min..=400)
                    .clamping(SliderClamping::Edits)
                    .text("Width"),
            );
        }
        if matches!(k, Kind::Wave | Kind::Tidal) {
            ui.checkbox(&mut l.motion.split, "Split");
        }
        if k == Kind::Wave {
            let mut pause = l.motion.pause as f32 / 1000.;
            ui.horizontal(|ui| {
                ui.label("Pause");
                if ui
                    .add(
                        DragValue::new(&mut pause)
                            .range(0.0..=60.)
                            .speed(0.05)
                            .suffix(" s"),
                    )
                    .changed()
                {
                    l.motion.pause = (pause * 1000.).round() as u32;
                }
            });
        }
    }
    if k.has_center() && l.pixels.is_some() {
        ui.horizontal_wrapped(|ui| {
            ui.toggle_value(center, "Set center")
                .on_hover_text("Select a point on the device canvas");
            if small(ui, "Recenter").clicked() {
                l.motion.center = [500; 2];
                *center = false;
            }
        });
    }
    if k == Kind::Audio {
        ui.add(
            Slider::new(&mut l.motion.gain, 1..=200)
                .suffix("%")
                .text("Gain"),
        );
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.label("Duration");
            let mut p = l.period().max(1);
            if ui
                .add(
                    DragValue::new(&mut p)
                        .range(1..=300000)
                        .speed(10)
                        .suffix(" ms"),
                )
                .changed()
            {
                l.motion.period = Some(p);
                l.motion.speed = None;
            }
            if small(ui, "Fit clip").clicked() {
                l.motion.period = None;
                l.motion.speed = None;
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Playback");
            let mut repeat = l.motion.cycles == 0;
            if ui.checkbox(&mut repeat, "Loop").changed() {
                l.motion.cycles = if repeat { 0 } else { 1 };
            }
            if !repeat {
                ui.add(
                    DragValue::new(&mut l.motion.cycles)
                        .range(1..=100)
                        .suffix("×"),
                );
            }
        });
    }
    if k == Kind::Starlight {
        ui.add(Slider::new(&mut l.motion.density, 1..=10).text("Density"));
    }
    if k.has_gradient() || k == Kind::Audio {
        ui.checkbox(&mut l.motion.palette, "Custom gradient");
    }
}
