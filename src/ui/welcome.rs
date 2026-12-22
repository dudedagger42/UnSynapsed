//! A first-run import is read-only until the user accepts the preview.
use super::*;
use crate::synapse;
use anyhow::{Result, ensure};
use imports::{Change as Review, Data, Pending};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    None,
    Skip,
    Read,
    Refresh,
    Back,
    Save,
    Done,
}

pub(super) struct Welcome {
    detected: Option<PathBuf>,
    manual: bool,
    path: String,
    browser: file_browser::Browser,
    profiles: bool,
    macros: bool,
    pending: Option<Pending<Review>>,
    review: Option<Review>,
    error: Option<String>,
}

fn is_export(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xml") || ext.eq_ignore_ascii_case("json"))
}

fn stage(
    path: &Path,
    before: Library,
    model: &'static Model,
    profiles: bool,
    macros: bool,
) -> Result<Review> {
    ensure!(profiles || macros, "Select profiles, macros or both.");
    if path.join("CURRENT").is_file() {
        Review::database(before, model, path, None, profiles, macros)
    } else {
        ensure!(
            !profiles,
            "Profiles require a Synapse 4 database folder containing CURRENT. For a macro export, select only Macros."
        );
        ensure!(
            path.is_dir() || (path.is_file() && is_export(path)),
            "Drop a macro XML or JSON file, an XML folder, or a copied Synapse database."
        );
        Review::read(
            before,
            model,
            Data::Macros(synapse::read_group(&[path.to_owned()])?),
            None,
        )
    }
}

impl Welcome {
    pub(super) fn new() -> Self {
        let detected = synapse::default_store()
            .ok()
            .filter(|p| p.join("CURRENT").is_file());
        Self {
            manual: detected.is_none(),
            detected,
            profiles: true,
            macros: true,
            path: String::new(),
            browser: Default::default(),
            pending: None,
            review: None,
            error: None,
        }
    }

    fn source(&self) -> Option<PathBuf> {
        if self.manual {
            let path = file_browser::input_path(&self.path);
            (!path.as_os_str().is_empty()).then(|| path.to_owned())
        } else {
            self.detected.clone()
        }
    }

    fn drop_file(&mut self, path: &Path) {
        self.browser.close();
        self.manual = true;
        self.error = None;
        self.path = path.to_string_lossy().into_owned();
        if is_export(path) {
            self.profiles = false;
            self.macros = true;
        }
    }

    fn read(&mut self, lib: &Library, model: &'static Model) {
        let Some(source) = self.source() else { return };
        let before = lib.clone();
        let (profiles, macros) = (self.profiles, self.macros);
        self.error = None;
        match Pending::spawn(move || stage(&source, before, model, profiles, macros)) {
            Ok(task) => self.pending = Some(task),
            Err(e) => self.error = Some(format!("Could not start import. {e}")),
        }
    }

    fn poll(&mut self, ctx: &Context) {
        let Some(result) = self.pending.as_ref().and_then(|task| task.poll(ctx)) else {
            return;
        };
        self.pending = None;
        match result {
            Ok(review) => self.review = Some(review),
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    fn show(&mut self, ctx: &Context, load_error: Option<&str>) -> Action {
        self.poll(ctx);
        if self.pending.is_none() && self.review.is_none() {
            ctx.input(|i| match i.raw.dropped_files.as_slice() {
                [one] => self.drop_file(one.path()),
                [] => {}
                _ => {
                    self.error =
                        Some("Drop one file or a folder containing your XML exports.".into())
                }
            });
        }
        let mut action = Action::None;
        let available = ctx.content_rect();
        Modal::new(Id::new("welcome"))
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .corner_radius(7)
                    .inner_margin(26)
                    .stroke(Stroke::new(1., EDGE)),
            )
            .backdrop_color(Color32::from_black_alpha(172))
            .show(ctx, |ui| {
                ui.set_width((available.width() - 86.).clamp(270., 514.));
                ui.horizontal(|ui| {
                    let (icon, _) = ui.allocate_exact_size(Vec2::splat(38.), Sense::hover());
                    ui.painter().circle_filled(icon.center(), 18., GREEN);
                    text(ui, icon.center(), Align2::CENTER_CENTER, "US", 16., BLACK);
                    ui.add_space(4.);
                    ui.label(
                        RichText::new(format!("Welcome to {}", crate::APP_NAME))
                            .size(24.)
                            .color(INK),
                    );
                });
                ui.add_space(12.);
                let mut allow = false;
                ScrollArea::vertical()
                    .id_salt(("setup-body", self.review.is_some()))
                    .max_height((available.height() - 210.).max(130.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        allow = self.body(ui, load_error);
                    });
                ui.add_space(14.);
                ui.separator();
                ui.add_space(8.);
                action = self.buttons(ui, allow, load_error.is_none());
            });
        action
    }

    fn body(&mut self, ui: &mut Ui, load_error: Option<&str>) -> bool {
        let mut allow = false;
        if let Some(review) = &mut self.review {
            if !review.pending() && review.before == review.after {
                heading(ui, "No new changes");
                ui.label(
                    "Your local library is unchanged. Check the details below for skipped items.",
                );
            } else {
                heading(ui, "Review your import");
                ui.label("Only your local library will change. Your devices and the original files will stay as they are.");
            }
            ui.add_space(8.);
            Frame::new()
                .fill(BG)
                .corner_radius(4)
                .inner_margin(13)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    review.show(ui);
                });
        } else if self.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Checking profiles and macros…");
            });
            caption(ui, "Nothing has been saved yet.");
        } else {
            ui.label("Would you like to import your settings and macros from Razer Synapse 4?");
            ui.add_space(10.);
            self.choose_source(ui);
            ui.add_space(9.);
            option(
                ui,
                &mut self.profiles,
                "Device profiles",
                "Settings, button assignments and the macros they use.",
            );
            ui.add_space(6.);
            option(
                ui,
                &mut self.macros,
                "Macros",
                "Supported macros, including their names and delays.",
            );
            ui.add_space(10.);
            caption(
                ui,
                "Review skipped items before saving. Matching profiles can gain missing settings. Conflicting edits are kept in separate copies.",
            );
            allow =
                load_error.is_none() && (self.profiles || self.macros) && self.source().is_some();
        }
        if let Some(error) = load_error.or(self.error.as_deref()) {
            ui.add_space(8.);
            ui.colored_label(Color32::from_rgb(255, 178, 105), error);
        }
        allow
    }

    fn buttons(&self, ui: &mut Ui, allow: bool, can_save: bool) -> Action {
        let mut action = Action::None;
        ui.horizontal(|ui| {
            if self.pending.is_some() || self.review.is_some() {
                if command(
                    ui,
                    if self.pending.is_some() {
                        "Cancel"
                    } else {
                        "Back"
                    },
                )
                .clicked()
                {
                    action = Action::Back;
                }
            } else if command(ui, "Skip for now").clicked() {
                action = Action::Skip;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(review) = &self.review {
                    if review.pending() {
                        if primary(
                            ui,
                            "Update preview",
                            can_save && self.error.is_none() && review.can_refresh(),
                        ) {
                            action = Action::Refresh;
                        }
                    } else if review.before == review.after {
                        if primary(ui, "Done", true) {
                            action = Action::Done;
                        }
                    } else if primary(ui, "Import", can_save && self.error.is_none()) {
                        action = Action::Save;
                    }
                } else if self.pending.is_none() && primary(ui, "Review import", allow) {
                    action = Action::Read;
                }
            });
        });
        action
    }

    fn choose_source(&mut self, ui: &mut Ui) {
        if let Some(path) = &self.detected {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(GREEN, "Synapse 4 database found")
                    .on_hover_text(path.display().to_string());
                ui.separator();
                if ui
                    .link(
                        RichText::new(if self.manual {
                            "Use detected database"
                        } else {
                            "Use a backup"
                        })
                        .underline(),
                    )
                    .clicked()
                {
                    self.browser.close();
                    self.manual = !self.manual;
                    self.error = None;
                }
            });
        } else {
            caption(ui, "No local Synapse 4 database detected.");
        }
        if self.manual {
            caption(
                ui,
                "Drop a copied database folder or a macro export (XML or JSON), or paste its path.",
            );
            if self.browser.import_row(ui, &mut self.path) {
                self.error = None;
                if is_export(file_browser::input_path(&self.path)) {
                    self.profiles = false;
                    self.macros = true;
                }
            }
        }
    }
}

fn option(ui: &mut Ui, value: &mut bool, label: &str, detail: &str) {
    Frame::new()
        .fill(BG)
        .corner_radius(4)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.checkbox(value, RichText::new(label).size(16.).color(INK));
            ui.indent(label, |ui| caption(ui, detail));
        });
}

impl App {
    pub(super) fn welcome_screen(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.welcome.take() else {
            return;
        };
        match dialog.show(ctx, self.load_error.as_deref()) {
            Action::None => {}
            Action::Read => {
                dialog.read(&self.library, route(self.pid).model);
                ctx.request_repaint();
            }
            Action::Refresh => {
                let review = dialog.review.take().unwrap();
                match Pending::spawn(move || review.refresh()) {
                    Ok(task) => dialog.pending = Some(task),
                    Err(e) => dialog.error = Some(format!("Could not update preview. {e}")),
                }
                ctx.request_repaint();
            }
            Action::Back => {
                dialog.pending = None;
                dialog.review = None;
                dialog.error = None;
            }
            Action::Done | Action::Skip => {
                self.finish_welcome();
                return;
            }
            Action::Save => {
                let review = dialog.review.as_ref().unwrap();
                if review.pending()
                    || review.before != self.library
                    || route(self.pid).model.key != review.model.key
                {
                    dialog.error =
                        Some("Your library changed. Go back and review the import again.".into());
                } else if let Err(e) = self.commit_library(review.after.clone()) {
                    dialog.error = Some(format!("Could not save the import. {e:#}"));
                } else {
                    self.restore_imported_profiles(&review.before);
                    if review.before.macros.is_empty()
                        && !self.library.macros.is_empty()
                        && !self.dirty()
                    {
                        self.first_macro();
                    }
                    if self.finish_welcome() {
                        self.info("Import complete. Your selections were saved locally. Device settings are unchanged.");
                    }
                    return;
                }
            }
        }
        self.welcome = Some(dialog);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_xml_offscreen_keeps_matching_names_and_reviews_reuse_before_saving() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        for name in ["First", "Second"] {
            let xml = format!(
                "<Macro><Name>{name}</Name><Version>4</Version><MacroEvents><MacroEvent><Type>0</Type><Number>0.025</Number></MacroEvent></MacroEvents></Macro>"
            );
            std::fs::write(dir.path().join(format!("{name}.xml")), xml)?;
        }
        let preview = stage(
            dir.path(),
            Library::default(),
            route(WIRED).model,
            false,
            true,
        )?;
        assert_eq!(preview.after.macros.len(), 2);
        let mut welcome = Welcome {
            detected: None,
            manual: true,
            path: String::new(),
            browser: Default::default(),
            profiles: false,
            macros: true,
            pending: None,
            review: Some(preview),
            error: None,
        };
        let ctx = Context::default();
        let mut frame = |events| {
            let mut action = Action::None;
            let output = crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(rect(Pos2::ZERO, 0., 0., 920., 630.)),
                    events,
                    ..Default::default()
                },
                |ui| action = welcome.show(ui.ctx(), None),
            );
            assert!(action == Action::None);
            output
                .shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    Shape::Text(t) => Some((
                        t.galley.text().to_owned(),
                        t.visual_bounding_rect().center(),
                    )),
                    _ => None,
                })
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        for _ in 0..3 {
            frame(vec![]);
        }
        let names = frame(vec![]);
        assert!(names.contains_key("Keep “Second”") && names.contains_key("Import"));
        let pos = names["Reuse “First”"];
        frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(vec![Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            }]);
        }
        let names = frame(vec![]);
        assert!(names.contains_key("Update preview") && !names.contains_key("Import"));
        let review = welcome.review.take().unwrap().refresh()?;
        assert_eq!(review.after.macros.len(), 1);
        assert_eq!(review.after.macros[0].name, "First");
        assert!(review.before.macros.is_empty());
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }
}
