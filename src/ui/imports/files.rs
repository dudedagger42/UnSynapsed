//! Read and review are separate from committing to the local library.
use super::*;
use crate::catalog::PRODUCTS;
use crate::profile_file::File;
use crate::ui::{
    file_browser::{Browser, Kind},
    games::device_name,
};

#[derive(Default)]
pub(super) struct Picker {
    expected: Option<u16>,
    file: Option<File>,
    exporting: bool,
    path: String,
    browser: Browser,
}

fn open(path: PathBuf, expected: Option<u16>) -> Dialog {
    start(Phase::Reading, move || {
        anyhow::ensure!(file_browser::local(&path), "Choose a file on a local drive");
        let file = File::open(&path, expected)?;
        Ok(Transfer::File(Box::new(Picker {
            expected,
            file: Some(file),
            ..Picker::default()
        })))
    })
}

impl Picker {
    fn create(before: Library, model: u16, warnings: Vec<String>) -> Dialog {
        start(Phase::Reading, move || {
            let mut file = File::library(&before, model)?;
            file.options.warnings.extend(warnings);
            Ok(Transfer::File(Box::new(Self {
                file: Some(file),
                exporting: true,
                path: crate::storage::exports()?.display().to_string(),
                ..Self::default()
            })))
        })
    }
    fn options(ui: &mut Ui, file: &mut File) {
        let vendor = file.vendor();
        let o = &mut file.options;
        let count = o.rows.iter().filter(|c| c.enabled).count();
        ui.horizontal_wrapped(|ui| {
            if small(ui, "Select all").clicked() {
                for p in &mut o.rows {
                    p.select(true);
                }
            }
            if small(ui, "Deselect all").clicked() {
                for p in &mut o.rows {
                    p.select(false);
                }
            }
            caption(ui, format!("{count} of {} profiles", o.rows.len()));
        });
        ui.separator();
        for (index, p) in o.rows.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                if ui
                    .checkbox(&mut p.enabled, RichText::new(&p.name).strong())
                    .changed()
                {
                    p.select(p.enabled);
                }
                if p.enabled && !p.assignments.is_empty() {
                    ui.indent("macro-assignments", |ui| {
                        for m in &mut p.assignments {
                            ui.checkbox(&mut m.enabled, &m.name);
                        }
                    });
                }
            });
        }
        if o.rows.iter().any(|p| !p.assignments.is_empty()) {
            caption(
                ui,
                "Unchecked macros leave out their button assignments. Selected macros include any macros they call.",
            );
        }
        if vendor && o.rows.iter().any(|p| !p.assignments.is_empty()) {
            ui.separator();
            ui.checkbox(&mut o.timing,"Include Synapse playback delays").on_hover_text("Include short pauses added during playback, even when absent from the visible rows.");
            if o.wheel {
                ui.checkbox(&mut o.legacy, "Use older wheel codes (6 up, 7 down)")
                    .on_hover_text("Use when vertical scroll steps appear as horizontal tilt.");
            }
            if o.movement {
                ui.label("Original screen size and scale");
                ui.horizontal_wrapped(|ui| {
                    ui.add(DragValue::new(&mut o.screen[0]).range(1..=131072));
                    ui.label("×");
                    ui.add(DragValue::new(&mut o.screen[1]).range(1..=131072));
                    ui.add(
                        DragValue::new(&mut o.scale)
                            .speed(0.01)
                            .range(0.25..=8.)
                            .suffix("×"),
                    );
                });
                if o.assume_screen {
                    caption(
                        ui,
                        "Mouse movements with no recording mode use screen coordinates.",
                    );
                }
            }
        }
        for message in &o.warnings {
            ui.colored_label(Color32::LIGHT_RED, message);
        }
    }
    pub(super) fn show(&mut self, ui: &mut Ui) -> Action {
        let title = if self.exporting {
            "Export profiles"
        } else {
            "Import profiles"
        };
        heading(ui, title);
        if let Some(model) = self
            .file
            .as_ref()
            .map(|f| f.options.model)
            .or(self.expected)
        {
            ui.add(Label::new(device_name(model)).wrap());
        }
        let mut ok = false;
        let limit = (ui.ctx().content_rect().height() - 194.).clamp(122., 540.);
        ScrollArea::vertical()
            .id_salt(("file-transfer", self.file.is_some()))
            .max_height(limit)
            .show(ui, |ui| {
                if self.exporting {
                    caption(
                        ui,
                        "Save as an .unsynapsed file. The file excludes slot ownership, linked games and desktop permissions.",
                    );
                    self.browser.path_row(ui, &mut self.path, Kind::Folder, "Destination folder");
                } else if self.file.is_none() {
                    caption(ui, "Choose a .synapse4 or .unsynapsed file, or drop one onto the main window.");
                    self.browser.path_row(ui, &mut self.path, Kind::Profiles, "Profile file path");
                }
                if let Some(file) = self.file.as_mut() {
                    Self::options(ui, file);
                    let o = &file.options;
                    ok = o.rows.iter().any(|p| p.enabled) && (!o.movement || o.screen.iter().all(|n| *n > 0)) && (!self.exporting || !self.path.trim().is_empty());
                }
            });
        let picking = matches!(self.browser, Browser::Native(..));
        ui.separator();
        ui.horizontal(|ui| {
            if command(ui, "Cancel").clicked() {
                Action::Close
            } else if self.file.is_none() {
                if primary(ui, "Open", !picking && !self.path.trim().is_empty()) {
                    Action::OpenFile(file_browser::input_path(&self.path).to_owned())
                } else {
                    Action::Wait
                }
            } else if primary(
                ui,
                if self.exporting { "Export" } else { "Review" },
                ok && !picking,
            ) {
                Action::CheckFile
            } else {
                Action::Wait
            }
        })
        .inner
    }
    pub(super) fn next(
        mut self: Box<Self>,
        action: Action,
        lib: &Library,
        model: &'static Model,
    ) -> Dialog {
        match action {
            Action::OpenFile(path) => open(path, self.expected),
            Action::CheckFile if self.file.is_some() => {
                let file = self.file.take().unwrap();
                if self.exporting {
                    let dir = file_browser::input_path(&self.path).to_owned();
                    start(Phase::Writing, move || {
                        anyhow::ensure!(
                            file_browser::local(&dir)
                                && (dir.is_dir() || dir == crate::storage::exports()?),
                            "Choose an existing local folder"
                        );
                        file.export(&dir).map(Transfer::Written)
                    })
                } else {
                    let before = lib.clone();
                    start(Phase::Reading, move || {
                        Change::read(before, model, Data::Profiles(Box::new(file)), None)
                            .map(Box::new)
                            .map(Transfer::Checked)
                    })
                }
            }
            _ => Dialog::Profiles(self),
        }
    }
}

fn saved_models(lib: &Library) -> Vec<(String, u16)> {
    let mut devices = lib
        .products
        .iter()
        .filter(|(_, p)| !p.entries.is_empty())
        .map(|(m, _)| *m)
        .chain(lib.profiles.iter().filter_map(|p| match p.target {
            Target::Mouse => Some(WIRED),
            Target::Dock => Some(DOCK),
            Target::V2 => None,
        }))
        .map(|m| (device_name(m), m))
        .collect::<Vec<_>>();
    devices.sort();
    devices.dedup();
    devices
}

impl App {
    pub(in crate::ui) fn export_snapshot(
        &mut self,
        lib: Library,
        model: u16,
        warnings: Vec<String>,
    ) {
        if !self.import_modal() {
            self.imports.dialog = Some(Picker::create(lib, model, warnings));
        }
    }

    pub(in crate::ui) fn profile_file_buttons(&mut self, ui: &mut Ui, pid: Option<u16>) -> bool {
        let model = pid.and_then(|pid| PRODUCTS.get(&pid).map(|p| p.model));
        if self.load_error.is_some() {
            return false;
        }
        let choices = saved_models(&self.library);
        let mut export = None;
        let import = command(ui, "Import file…").clicked();
        if let Some(m) = model {
            if choices.iter().any(|(_, id)| *id == m) && command(ui, "Export…").clicked() {
                export = Some(m);
            }
        } else if !choices.is_empty() {
            ui.menu_button("Export…", |ui| {
                ScrollArea::vertical().max_height(276.).show(ui, |ui| {
                    for (name, m) in choices {
                        if ui.selectable_label(false, name).clicked() {
                            export = Some(m);
                            ui.close();
                        }
                    }
                });
            });
        }
        if self.import_modal() {
            return false;
        }
        self.imports.dialog = Some(if import {
            Dialog::Profiles(Box::new(Picker {
                expected: model,
                ..Picker::default()
            }))
        } else if let Some(m) = export {
            Picker::create(self.library.clone(), m, vec![])
        } else {
            return false;
        });
        self.desk.more = false;
        true
    }

    pub(in crate::ui) fn drop_profiles(&mut self, files: &[PathBuf]) {
        if self.load_error.is_some() {
            self.imports.deferred = false;
            return;
        }
        if self.import_modal() {
            return;
        }
        self.imports.dialog = Some(if let [path] = files {
            open(path.clone(), None)
        } else {
            Dialog::Message("Drop one profile file at a time.".into())
        });
    }
}
