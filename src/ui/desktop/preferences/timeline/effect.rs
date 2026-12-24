//! The selected effect. Color, speed and direction come first. Everything
//! else waits under More options.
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

impl Editor {
    pub(super) fn inspector(&mut self, ui: &mut Ui, room: &Room<'_>) {
        let l = &mut self.draft.layers[self.selected];
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr(l.kind.label())).size(19.).color(accent()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .small_button(tr("Reset"))
                    .on_hover_text(tr("Restore this effect's defaults"))
                    .clicked()
                {
                    l.reset();
                }
            });
        });
        ui.spacing_mut().combo_width = 80.;
        ComboBox::from_id_salt("kind")
            .selected_text(tr(l.kind.label()))
            .show_ui(ui, |ui| {
                for kind in rack::choices() {
                    if ui
                        .selectable_label(l.kind == kind, tr(kind.label()))
                        .clicked()
                    {
                        l.change(kind);
                        ui.close();
                    }
                }
            });
        ui.add_space(4.);
        section(ui, tr("LIGHTS"));
        self.coverage(ui, room);
        ui.add_space(6.);
        ui.separator();

        let l = &mut self.draft.layers[self.selected];
        let k = l.kind;
        section(ui, tr("COLOR"));
        ui.horizontal(|ui| {
            // Three buttons share the narrow panel.
            ui.spacing_mut().button_padding.x = 7.;
            if k.has_gradient() {
                if ui
                    .selectable_label(!l.motion.palette, tr("Rainbow"))
                    .clicked()
                {
                    l.motion.palette = false;
                }
                if ui
                    .selectable_label(l.motion.palette, tr("My colors"))
                    .clicked()
                {
                    l.motion.palette = true;
                }
            }
        });
        self.colors.show(ui, l);
        ui.add_space(6.);
        if !matches!(k, Kind::Static | Kind::Battery) {
            section(ui, tr("MOTION"));
            if k == Kind::Reactive {
                ui.label(RichText::new(tr("Fade")).size(13.).color(SOFT));
                ui.horizontal(|ui| {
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
                caption(
                    ui,
                    tr(
                        "Point at a key to preview. To play on a device, use one visible effect with a fixed color across a whole zone.",
                    ),
                );
                caption(
                    ui,
                    tr("Layered effects sample selected keys while playing."),
                );
            } else if let Some(range) = k.speed() {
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
                    l.motion.period = Some((seconds * 1000.).round().max(1.) as u32);
                    l.motion.speed = None;
                }
            }
            if matches!(k, Kind::Wave | Kind::Ripple) {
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
            if matches!(k, Kind::Wave | Kind::Tidal | Kind::Fire) {
                compass(ui, &mut l.angle);
            }
            if !matches!(k, Kind::Audio | Kind::Reactive) {
                let label = if k == Kind::Wheel {
                    tr("Counterclockwise")
                } else {
                    tr("Reverse")
                };
                ui.checkbox(&mut l.reverse, label);
            }
            if matches!(k, Kind::Wave | Kind::Tidal) {
                ui.checkbox(&mut l.motion.split, tr("Start from the middle"));
            }
            if k.has_center() {
                ui.horizontal(|ui| {
                    ui.toggle_value(&mut self.canvas.center, tr("Set center"))
                        .on_hover_text(tr("Then click a point on a device"));
                    if l.motion.center != [500; 2] && ui.button(tr("Recenter")).clicked() {
                        l.motion.center = [500; 2];
                    }
                });
            }
            if matches!(k, Kind::Fire | Kind::Tidal | Kind::Audio) {
                ui.checkbox(&mut l.motion.palette, tr("More than two colors"));
            }
        }
        if matches!(k, Kind::Wave | Kind::Tidal | Kind::Ripple | Kind::Fire) {
            self.flow(ui, room);
        }
        ui.add_space(4.);
        CollapsingHeader::new(RichText::new(tr("More options")).size(13.).color(SOFT))
            .id_salt("more")
            .show(ui, |ui| self.more(ui));
    }

    fn more(&mut self, ui: &mut Ui) {
        let length = self.draft.length;
        let l = &mut self.draft.layers[self.selected];
        ui.label(RichText::new(tr("Name")).size(13.).color(SOFT));
        let mut label = layer_label(l).to_owned();
        let name = title_field(ui, &mut label, "Layer name", ui.available_width() - 12.);
        if name.changed() {
            l.name = label;
        }
        if std::mem::take(&mut self.canvas.rename) {
            name.request_focus();
        }
        slide(ui, tr("Opacity"), |ui| {
            ui.add(Slider::new(&mut l.opacity, 0..=100).suffix("%"))
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Blend")).size(13.).color(SOFT));
            ComboBox::from_id_salt("blend")
                .selected_text(blend_label(l.blend))
                .show_ui(ui, |ui| {
                    for b in Blend::ALL {
                        ui.selectable_value(&mut l.blend, b, blend_label(b));
                    }
                });
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("From")).size(13.).color(SOFT));
            ui.add(
                DragValue::new(&mut l.start)
                    .range(0..=l.end - 1)
                    .suffix(" ms"),
            );
            ui.label(RichText::new(tr("to")).size(13.).color(SOFT));
            ui.add(
                DragValue::new(&mut l.end)
                    .range(l.start + 1..=length)
                    .suffix(" ms"),
            );
        });
        if matches!(
            l.kind,
            Kind::Static | Kind::Battery | Kind::Audio | Kind::Reactive
        ) {
            return;
        }
        if l.kind == Kind::Wave {
            let mut pause = l.motion.pause as f32 / 1000.;
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("Pause between")).size(13.).color(SOFT));
                let value = DragValue::new(&mut pause)
                    .range(0.0..=60.)
                    .speed(0.05)
                    .suffix(" s");
                if ui.add(value).changed() {
                    l.motion.pause = (pause * 1000.).round() as u32;
                }
            });
        }
        ui.horizontal(|ui| {
            let mut repeat = l.motion.cycles == 0;
            if ui.checkbox(&mut repeat, tr("Repeat")).changed() {
                l.motion.cycles = if repeat { 0 } else { 1 };
            }
            if !repeat {
                ui.add(
                    DragValue::new(&mut l.motion.cycles)
                        .range(1..=100)
                        .suffix("×"),
                );
            }
            if (l.motion.period.is_some() || l.motion.speed.is_some())
                && ui
                    .button(tr("Match clip"))
                    .on_hover_text(tr("One cycle over the clip's length"))
                    .clicked()
            {
                l.motion.period = None;
                l.motion.speed = None;
            }
        });
    }
}
