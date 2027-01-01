//! Per-effect motion and playback rows, dispatched from the shared
//! right-column controls so each Kind keeps its timing semantics.
use super::panel;
use super::*;

fn slide(ui: &mut Ui, label: &str, contents: impl FnOnce(&mut Ui) -> Response) -> Response {
    ui.label(RichText::new(label).size(13.).color(SOFT));
    contents(ui)
}
/// Drag around the circle to aim a moving effect.
fn compass(ui: &mut Ui, angle: &mut u16) {
    ui.horizontal(|ui| {
        let (r, hit) = ui.allocate_exact_size(Vec2::splat(54.), Sense::click_and_drag());
        let c = r.center();
        if (hit.dragged() || hit.clicked())
            && let Some(at) = hit.interact_pointer_pos()
            && (at - c).length() > 3.
        {
            let raw = (at - c).angle().to_degrees().rem_euclid(360.);
            let snap = (raw / 15.).round() * 15.;
            let free = ui.input(|i| i.modifiers.shift);
            *angle = if free { raw.round() } else { snap } as u16 % 360;
        }
        let p = ui.painter();
        let way = Vec2::angled(f32::from(*angle).to_radians());
        p.circle_filled(c, 26., Color32::from_gray(36));
        for i in 0..8 {
            let tick = Vec2::angled(std::f32::consts::TAU * i as f32 / 8.) * 21.;
            p.circle_filled(c + tick, 1.2, Color32::from_gray(80));
        }
        p.line_segment([c - way * 12., c + way * 14.], Stroke::new(2., accent()));
        let tip = c + way * 20.;
        let across = vec2(-way.y, way.x) * 5.;
        p.add(Shape::convex_polygon(
            vec![tip, c + way * 11. + across, c + way * 11. - across],
            accent(),
            Stroke::NONE,
        ));
        hit.on_hover_and_drag_cursor(CursorIcon::PointingHand)
            .on_hover_text(tr("Drag to aim. Hold Shift for any angle."));
        ui.vertical(|ui| {
            ui.label(RichText::new(tr("Direction")).size(13.).color(SOFT));
            ui.add(DragValue::new(angle).range(0..=359).suffix("°"));
        });
    });
}

fn quiet(ui: &mut Ui, label: &str) {
    ui.label(RichText::new(label).size(13.).color(SOFT));
}

/// The effect can travel from one device to the next.
pub(super) fn flows(kind: Kind) -> bool {
    matches!(kind, Kind::Wave | Kind::Tidal | Kind::Ripple | Kind::Fire)
}

pub(super) fn motion(ui: &mut Ui, l: &mut Layer, center: &mut bool) {
    let k = l.kind;
    if matches!(k, Kind::Static | Kind::Battery) {
        return;
    }
    let spec = panel::spec(k);
    look::section(ui, tr("MOTION"));
    if k == Kind::Reactive {
        quiet(ui, tr("Fade"));
        ui.horizontal_wrapped(|ui| {
            for (ms, name) in crate::studio::REACTIVE_DURATIONS.into_iter().zip([
                tr("Fast"),
                tr("Medium"),
                tr("Slow"),
            ]) {
                ui.selectable_value(&mut l.motion.period, Some(ms), name)
                    .on_hover_text(format!("{ms} ms"));
            }
        });
        ui.checkbox(&mut l.motion.random_color, tr("Random color"));
        ui.weak(tr("Hover over a key to preview. For device playback, use one visible layer with a fixed color across a whole zone."));
        ui.weak(tr("Layered effects sample selected keys while playing."));
        return;
    }
    if let Some(range) = k.speed() {
        let mut speed = l.motion.speed.unwrap_or_else(|| k.base_speed());
        if slide(ui, tr("Speed"), |ui| ui.add(Slider::new(&mut speed, range))).changed() {
            l.motion.speed = Some(speed);
            l.motion.period = None;
        }
    } else if k == Kind::Audio {
        slide(ui, tr("Sensitivity"), |ui| {
            ui.add(Slider::new(&mut l.motion.gain, 1..=200).suffix("%"))
        });
    } else {
        let mut seconds = f64::from(l.period().max(1)) / 1000.;
        let hit = slide(ui, tr("One cycle takes"), |ui| {
            ui.add(
                Slider::new(&mut seconds, 0.2..=30.)
                    .logarithmic(true)
                    .clamping(SliderClamping::Edits)
                    .fixed_decimals(1)
                    .suffix(" s"),
            )
        });
        if hit.changed() {
            // A typed number can be outside the slider.
            let ms = (seconds * 1000.).round().clamp(1., 300_000.);
            l.motion.period = Some(ms as u32);
            l.motion.speed = None;
        }
    }
    if spec.width {
        let min = if k == Kind::Ripple { 100 } else { 10 };
        slide(ui, tr("Width"), |ui| {
            ui.add(
                Slider::new(&mut l.motion.width, min..=400)
                    .clamping(SliderClamping::Edits)
                    .suffix("%"),
            )
        });
    }
    if k == Kind::Starlight {
        slide(ui, tr("Density"), |ui| {
            ui.add(Slider::new(&mut l.motion.density, 1..=10))
        });
    }
    if spec.angle {
        compass(ui, &mut l.angle);
    }
    let reverse = match spec.reverse {
        panel::ReverseRule::Hidden => None,
        panel::ReverseRule::Reverse => Some(tr("Reverse")),
        panel::ReverseRule::Counterclockwise => Some(tr("Counterclockwise")),
    };
    if let Some(label) = reverse {
        ui.checkbox(&mut l.reverse, label);
    }
    if spec.split {
        ui.checkbox(&mut l.motion.split, tr("Start from the middle"));
    }
    if k.has_center() && l.pixels.is_some() {
        ui.horizontal_wrapped(|ui| {
            ui.toggle_value(center, tr("Set center"))
                .on_hover_text(tr("Select a point on the device canvas"));
            if l.motion.center != [500; 2] && ui.button(tr("Recenter")).clicked() {
                l.motion.center = [500; 2];
                *center = false;
            }
        });
    }
    if matches!(k, Kind::Fire | Kind::Tidal | Kind::Audio) {
        ui.checkbox(&mut l.motion.palette, tr("More than two colors"));
    }
}

pub(super) fn playback(ui: &mut Ui, l: &mut Layer) {
    let k = l.kind;
    let spec = panel::spec(k);
    if l.motion.toggle_on_keys || l.can_toggle_keys() {
        ui.checkbox(
            &mut l.motion.toggle_on_keys,
            tr("Toggle layer on selected keys"),
        )
        .on_hover_text(tr(
            "Starts off. Press any selected key to toggle the whole layer during playback.",
        ));
    }
    if spec.timed {
        if k == Kind::Wave {
            let mut pause = l.motion.pause as f32 / 1000.;
            ui.horizontal(|ui| {
                ui.label(tr("Pause"));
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
        ui.horizontal_wrapped(|ui| {
            // The others already set this under Motion.
            if k.speed().is_some() {
                ui.label(tr("Duration"));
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
            }
            if small(ui, tr("Fit clip")).clicked() {
                l.motion.period = None;
                l.motion.speed = None;
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Playback"));
            let mut repeat = l.motion.cycles == 0;
            if ui.checkbox(&mut repeat, tr("Loop")).changed() {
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
}
