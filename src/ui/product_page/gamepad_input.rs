//! Opt-in, page-scoped controller snapshots. Never infer legends from
//! indices: drivers may order or combine the same physical inputs differently.
use super::{App, PRODUCTS, Product, Screen};
use crate::{
    catalog::{
        gamepad::input::{self, Failure, Reading, Session},
        units::Unit,
    },
    i18n::tr,
    ui::style::*,
};
use eframe::egui::*;
use std::time::Duration;

#[derive(Default)]
pub(super) struct Test {
    session: Option<Session>,
    last: Option<Reading>,
    error: Option<(Unit, Failure)>,
}

impl Test {
    fn unit(&self) -> Option<Unit> {
        self.session
            .as_ref()
            .map(|s| s.unit)
            .or(self.error.map(|(u, _)| u))
    }

    fn poll(&mut self, ctx: &Context) {
        let Some(session) = &mut self.session else {
            return;
        };
        match session.poll() {
            Ok(Some(reading)) => self.last = Some(reading),
            Ok(None) => (),
            Err(e) => {
                *self = Self {
                    error: Some((session.unit, e)),
                    ..Default::default()
                };
                return;
            }
        }
        ctx.request_repaint_after(Duration::from_millis(30));
    }
}

impl App {
    fn live_pad_unit(&self, ctx: &Context, pid: u16) -> Option<Unit> {
        if self.page != Screen::Product
            || self.closing
            || self.exit_after_io
            || self.stopped
            || self.product.preview
            || self.product.memory.open
            || self.product.manage
            || self.confirmation.is_some()
            || self.import_modal()
            || self.updates.modal()
            || self.onboard.is_some()
            || self.hardware.selected != Some(pid)
            || !self.product.opened(pid)
            || !self.hardware.connected.contains(&pid)
            || !input::supported(pid)
            || PRODUCTS[&pid].tabs().get(self.product.section) != Some(&"Overview")
            || !ctx.input(|i| i.focused && i.viewport().minimized != Some(true))
        {
            return None;
        }
        self.hardware
            .arrival(pid)
            .filter(|u| u.pid == pid && !u.bluetooth)
    }

    pub(in crate::ui) fn guard_pad_input(&mut self, ctx: &Context) {
        if let Some(unit) = self.product.input_test.unit()
            && self.live_pad_unit(ctx, unit.pid) != Some(unit)
        {
            self.product.input_test = Test::default();
        }
    }

    pub(super) fn controller_input_test(&mut self, ui: &mut Ui, p: &Product) {
        self.guard_pad_input(ui.ctx());
        let unit = self.live_pad_unit(ui.ctx(), p.pid);
        let test = &mut self.product.input_test;
        caption(
            ui,
            tr(
                "Shows the controls your system reports. Leaving this page or switching apps stops the test.",
            ),
        );
        ui.add_space(6.);
        if test.session.is_some() {
            if command(ui, tr("Stop test")).clicked() {
                *test = Test::default();
                return;
            }
        } else if primary(ui, tr("Start test"), unit.is_some())
            && let Some(unit) = unit
        {
            *test = match Session::start(unit) {
                Ok(session) => Test {
                    session: Some(session),
                    ..Default::default()
                },
                Err(e) => Test {
                    error: Some((unit, e)),
                    ..Default::default()
                },
            };
        }
        test.poll(ui.ctx());
        if let Some((_, error)) = test.error {
            caption(
                ui,
                match error {
                    Failure::Unavailable => tr(
                        "No controller data. Check that your system recognizes just one controller of this model.",
                    ),
                    Failure::Changed => tr("Connection changed. Check again."),
                    Failure::Access => tr("Controller input access is unavailable."),
                },
            );
        } else if let Some(sample) = &test.last {
            values(ui, sample);
        } else if test.session.is_some() {
            caption(ui, tr("Reading…"));
        } else if !self.hardware.connected.contains(&p.pid) {
            caption(ui, tr("Connect the device by USB or its receiver to test."));
        } else if self.hardware.arrival(p.pid).is_none() {
            caption(ui, tr("Reconnect one compatible USB device, then refresh."));
        } else if self.product.preview {
            caption(ui, tr("Preview"));
        }
    }
}

fn values(ui: &mut Ui, sample: &Reading) {
    ui.add_space(6.);
    if !sample.buttons.is_empty() {
        caption(ui, tr("Buttons"));
        let available = ui.available_width() + 5.;
        let capacity = ((available / 34.) as usize).max(1);
        let count = sample.buttons.len();
        let columns = count.div_ceil(count.div_ceil(capacity));
        let width = (available / columns as f32 - 5.).clamp(1., 50.);
        for (row, buttons) in sample.buttons.chunks(columns).enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.;
                for (i, &down) in buttons.iter().enumerate() {
                    let (r, _) = ui.allocate_exact_size(vec2(width, 25.), Sense::hover());
                    ui.painter()
                        .rect_filled(r, 4, if down { accent() } else { TILE });
                    text(
                        ui,
                        r.center(),
                        Align2::CENTER_CENTER,
                        row * columns + i + 1,
                        13.,
                        if down { BLACK } else { INK },
                    );
                }
            });
        }
    }
    if !sample.axes.is_empty() {
        ui.add_space(6.);
        caption(ui, tr("Axes"));
        for (i, &axis) in sample.axes.iter().enumerate() {
            let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.), Sense::hover());
            text(ui, row.left_center(), Align2::LEFT_CENTER, i + 1, 13., INK);
            let track = Rect::from_center_size(
                row.center() - vec2(13., 0.),
                vec2((row.width() - 76.).max(1.), 6.),
            );
            ui.painter().rect_filled(track, 3, TILE);
            let mut bar = track;
            bar.set_width(track.width() * axis);
            ui.painter().rect_filled(bar, 3, accent());
            text(
                ui,
                row.right_center(),
                Align2::RIGHT_CENTER,
                format!("{:.1}%", axis * 100.),
                13.,
                INK,
            );
        }
    }
    if !sample.hats.is_empty() {
        ui.add_space(6.);
        caption(ui, tr("Directional switches"));
        ui.horizontal_wrapped(|ui| {
            for (i, &hat) in sample.hats.iter().enumerate() {
                let (r, _) = ui.allocate_exact_size(vec2(59., 34.), Sense::hover());
                ui.painter().rect_filled(r, 4, TILE);
                text(
                    ui,
                    r.left_center() + vec2(12., 0.),
                    Align2::CENTER_CENTER,
                    i + 1,
                    13.,
                    INK,
                );
                let center = r.right_center() - vec2(19., 0.);
                if hat == 0 {
                    ui.painter().circle_filled(center, 3., SOFT);
                } else {
                    let angle = (f32::from(hat) - 3.) * std::f32::consts::FRAC_PI_4;
                    let vector = Vec2::angled(angle) * 18.;
                    ui.painter()
                        .arrow(center - vector / 2., vector, Stroke::new(2., accent()));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::offscreen_frame;

    fn setup(ctx: &Context, pid: u16) -> (App, Unit) {
        configure(ctx);
        let mut app = App::workspace(ctx);
        let unit = Unit::new(pid, b"pad", 1);
        app.hardware.connected.push(pid);
        app.hardware.arrivals.insert(pid, unit);
        app.open_product(pid);
        app.open_section(PRODUCTS[&pid].tabs().len() - 1);
        (app, unit)
    }

    fn has(frame: &FullOutput, label: &str) -> bool {
        frame
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == label))
    }

    fn sample() -> Reading {
        Reading {
            buttons: (0..14).map(|n| matches!(n, 0 | 1 | 6)).collect(),
            axes: vec![0.21, 0.66, 0.5, 0.5, 0.0, 0.875],
            hats: vec![2],
        }
    }

    #[test]
    fn usb_controller_overview_is_opt_in_and_offline_safe() {
        let ctx = Context::default();
        let (mut app, unit) = setup(&ctx, 0x0a15);
        let render = |app: &mut App| {
            offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(rect(Pos2::ZERO, 0., 0., 1000., 680.)),
                    ..Default::default()
                },
                |ui| app.product_page(ui),
            )
        };
        let frame = render(&mut app);
        assert!(has(&frame, tr("Start test")));
        assert!(!has(
            &frame,
            tr("This connection supports identification only.")
        ));
        assert_eq!(app.live_pad_unit(&ctx, unit.pid), Some(unit));
        assert!(!app.hardware.pending_read(unit.pid));
        assert!(app.product.input_test.session.is_none());
        app.product.input_test.session = Some(Session::simulated(unit, sample()));
        let until = std::time::Instant::now() + Duration::from_secs(3);
        while app.product.input_test.last.is_none() {
            assert!(std::time::Instant::now() < until);
            let frame = render(&mut app);
            assert!(has(&frame, tr("Stop test")));
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(has(&render(&mut app), "87.5%"));
        app.hardware.connected.clear();
        let frame = render(&mut app);
        assert!(app.product.input_test.last.is_none());
        assert!(app.product.input_test.session.is_none());
        assert!(has(
            &frame,
            tr("Connect the device by USB or its receiver to test.")
        ));
        assert_eq!(app.live_pad_unit(&ctx, unit.pid), None);
    }

    #[test]
    fn controller_state_cannot_survive_focus_loss_tab_change_or_replug() {
        let ctx = Context::default();
        let (mut app, unit) = setup(&ctx, 0x1013);
        let active = |app: &mut App, focus: bool| {
            app.product.input_test.session = Some(Session::simulated(unit, sample()));
            offscreen_frame(
                &ctx,
                RawInput {
                    focused: focus,
                    ..Default::default()
                },
                |ui| app.guard_pad_input(ui.ctx()),
            );
            app.product.input_test.unit()
        };
        assert_eq!(active(&mut app, true), Some(unit));
        assert_eq!(active(&mut app, false), None);
        assert_eq!(active(&mut app, true), Some(unit));
        app.open_section(0);
        assert!(app.product.input_test.unit().is_none());
        assert_eq!(active(&mut app, true), None);
        app.open_section(PRODUCTS[&unit.pid].tabs().len() - 1);
        app.hardware
            .arrivals
            .insert(unit.pid, Unit::new(unit.pid, b"pad", 2));
        assert_eq!(active(&mut app, true), None);
        app.hardware.arrivals.insert(unit.pid, unit);
        app.product.preview = true;
        assert_eq!(active(&mut app, true), None);
        app.product.preview = false;
        app.page = Screen::Devices;
        assert_eq!(active(&mut app, true), None);
    }

    #[test]
    fn readout_shows_only_the_supplied_controls() {
        let ctx = Context::default();
        configure(&ctx);
        let render = |sample| {
            offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(rect(Pos2::ZERO, 0., 0., 350., 680.)),
                    ..Default::default()
                },
                |ui| values(ui, &sample),
            )
        };
        let frame = render(Reading {
            buttons: vec![true, false],
            axes: vec![0.625],
            hats: vec![0, 7],
        });
        for label in ["Buttons", "Axes", "Directional switches", "62.5%"] {
            assert!(has(&frame, tr(label)), "{label}");
        }
        let frame = render(Reading {
            buttons: vec![false; 12],
            axes: vec![],
            hats: vec![],
        });
        assert!(has(&frame, "12"));
        assert!(!has(&frame, tr("Axes")));
        assert!(!has(&frame, tr("Directional switches")));
    }
}
