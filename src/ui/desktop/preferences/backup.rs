//! Local workspace backup. Unlike profile import, the review has no apply
//! action. Only saved scenes and the library enter an export job, and only
//! names from this workspace enter a restore preview.
use super::*;
use crate::{
    profile_file::backup::{self, Export, Kind, Names, Report, Status},
    ui::{
        file_browser::{self, Browser, Kind as Picker},
        games::device_name,
        imports::Pending,
    },
};
use std::path::PathBuf;

#[cfg(test)]
mod tests;

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Preparing(Pending<Export>),
    Export(Export),
    Choose,
    Reading(Pending<Report>),
    Preview(Report),
    Writing(Pending<PathBuf>),
    Written(PathBuf),
    Error(&'static str),
}

const PREPARE_ERROR: &str = "Could not prepare the backup. Check your saved items.";
const READ_ERROR: &str =
    "Could not verify this backup. Choose an intact local .unsynapsed-backup file.";
const WRITE_ERROR: &str = "Could not save the backup. Choose a writable local folder.";

fn failure(error: anyhow::Error, fallback: &'static str) -> Phase {
    use backup::Problem::*;
    Phase::Error(match backup::problem(&error) {
        Inventory => "This backup exceeds the limit for profiles, macros or lighting scenes.",
        Version => "This version of UnSynapsed cannot read that backup format.",
        TooLarge => "This backup exceeds the 16 MiB limit.",
        Malformed => fallback,
    })
}

#[derive(Default)]
pub(super) struct Panel {
    phase: Phase,
    browser: Browser,
    path: String,
    page: usize,
}

impl App {
    pub(in crate::ui) fn backup_writing(&self) -> bool {
        matches!(self.desk.prefs.backup.phase, Phase::Writing(_))
    }

    // A confirmed write must finish even when Settings is no longer visible.
    pub(in crate::ui) fn poll_backup_write(&mut self, ctx: &Context) -> Option<&'static str> {
        if !self.backup_writing() {
            return None;
        }
        let prefs = &mut self.desk.prefs;
        prefs.backup.poll(ctx, &prefs.data);
        match prefs.backup.phase {
            Phase::Error(message) => Some(message),
            _ => None,
        }
    }

    pub(super) fn backup_settings(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                let prefs = &mut self.desk.prefs;
                prefs.backup.show(
                    ui,
                    &self.library,
                    &prefs.data,
                    self.load_error.is_none() && !self.devices.desktop_unavailable,
                );
            });
        });
    }
}

impl Panel {
    fn poll(&mut self, ctx: &Context, prefs: &Preferences) {
        let next = match &self.phase {
            Phase::Preparing(task) => task
                .poll(ctx)
                .map(|result| result.map_or_else(|e| failure(e, PREPARE_ERROR), Phase::Export)),
            Phase::Reading(task) => task
                .poll(ctx)
                .map(|result| result.map_or_else(|e| failure(e, READ_ERROR), Phase::Preview)),
            Phase::Writing(task) => task
                .poll(ctx)
                .map(|result| result.map_or(Phase::Error(WRITE_ERROR), Phase::Written)),
            _ => None,
        };
        if let Some(mut phase) = next {
            if let Phase::Preview(report) = &mut phase {
                // A scene removed elsewhere may still be named by a game,
                // startup choice or shortcut. Never offer it as a free name.
                for row in &mut report.rows {
                    if row.kind == Kind::Scene
                        && row.status == Status::Included
                        && (prefs.scene_linked(&row.name)
                            || prefs.kept.names_scene(&row.name)
                            || prefs.kept.links_scene(&row.name))
                    {
                        row.status = Status::NameTaken;
                    }
                }
            }
            self.phase = phase;
        }
    }

    fn show(&mut self, ui: &mut Ui, library: &Library, prefs: &Preferences, available: bool) {
        if !matches!(self.phase, Phase::Writing(_)) {
            self.poll(ui.ctx(), prefs);
        }
        heading_with_status(ui, tr("Portable backup"), tr("BETA"));
        caption(
            ui,
            tr(
                "Export saved profiles, macros and lighting. Keep your original workspace. This beta supports restore previews only.",
            ),
        );
        if !available {
            ui.colored_label(
                Color32::LIGHT_RED,
                tr("Could not load this workspace. Export and name comparisons are unavailable."),
            );
        }
        match &self.phase {
            Phase::Idle => {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(available, Button::new(tr("Review export")))
                        .clicked()
                    {
                        let library = backup::snapshot(library);
                        let scenes = prefs.scenes.clone();
                        let studio = prefs.timelines.clone();
                        let waiting = prefs.kept.scene_count(&studio);
                        self.phase = Pending::spawn_cancellable(move |flag| {
                            backup::prepare_cancellable(library, scenes, studio, || {
                                flag.load(std::sync::atomic::Ordering::Relaxed)
                            })
                            .map(|mut export| {
                                export.report.omitted.entries.scenes += waiting;
                                export
                            })
                        })
                        .map_or(Phase::Error(PREPARE_ERROR), Phase::Preparing);
                    }
                    if command(ui, tr("Preview restore")).clicked() {
                        self.phase = Phase::Choose;
                    }
                });
                return;
            }
            Phase::Preparing(_) | Phase::Reading(_) => {
                ui.spinner();
                if command(ui, tr("Cancel")).clicked() {
                    *self = Self::default();
                }
                return;
            }
            Phase::Writing(_) => {
                ui.spinner();
                caption(ui, tr("Saving…"));
                return;
            }
            Phase::Export(export) => {
                caption(
                    ui,
                    tr(
                        "App settings, permissions, game links and onboard slots stay here. Macros that type text, launch apps, open links, run commands or switch profiles or lighting are skipped.",
                    ),
                );
                ui.label(tr(
                    "Keep this file private. It is unencrypted and can contain keystrokes.",
                ));
                summary(ui, &export.report, &mut self.page);
                if export.report.included.empty() {
                    caption(ui, tr("No portable items to export."));
                }
                if available && !export.report.included.empty() {
                    self.choose(ui, Picker::Folder, library, prefs, available);
                    return;
                }
            }
            Phase::Choose => {
                caption(
                    ui,
                    tr("Choose a local .unsynapsed-backup file up to 16 MiB."),
                );
                self.choose(ui, Picker::Backup, library, prefs, available);
                return;
            }
            Phase::Preview(report) => {
                ui.label(tr("Previewed in a temporary workspace. Your files, settings and devices are unchanged."));
                summary(ui, report, &mut self.page);
            }
            Phase::Written(path) => {
                ui.label(trf!("Exported to {0}", path.display()));
                if let Some(folder) = path.parent()
                    && command(ui, tr("Copy folder path")).clicked()
                {
                    ui.ctx().copy_text(folder.display().to_string());
                }
                if command(ui, tr("Preview restore")).clicked() {
                    self.path = path.display().to_string();
                    self.phase = Phase::Choose;
                    self.page = 0;
                    return;
                }
            }
            Phase::Error(message) => {
                ui.colored_label(Color32::LIGHT_RED, tr(message));
            }
        }
        if command(ui, tr("Close")).clicked() {
            *self = Self::default();
        }
    }

    fn choose(
        &mut self,
        ui: &mut Ui,
        mode: Picker,
        library: &Library,
        prefs: &Preferences,
        available: bool,
    ) {
        let export = mode == Picker::Folder;
        let hint = if export {
            tr("Destination folder")
        } else {
            ".unsynapsed-backup"
        };
        ui.separator();
        if file_browser::path_field(ui, &mut self.path, hint, ui.available_width()).changed() {
            self.browser.close();
        }
        if let Some(path) = self.browser.show(ui) {
            self.path = path.display().to_string();
        }
        ui.horizontal_wrapped(|ui| {
            let picking = matches!(self.browser, Browser::Native(..));
            if ui
                .add_enabled(!picking, Button::new(tr("Browse…")))
                .clicked()
            {
                self.browser.close();
                self.browser
                    .toggle(mode, Some(file_browser::input_path(&self.path)));
            }
            if command(ui, tr("Cancel")).clicked() {
                *self = Self::default();
                return;
            }
            let ready = !picking && !self.path.trim().is_empty();
            if !primary(ui, if export { tr("Export") } else { tr("Preview") }, ready) {
                return;
            }
            let path = file_browser::input_path(&self.path).to_owned();
            self.browser.close();
            self.phase = if let Phase::Export(checked) = std::mem::take(&mut self.phase) {
                Pending::spawn(move || checked.write(&path))
                    .map_or(Phase::Error(WRITE_ERROR), Phase::Writing)
            } else {
                let names = if available {
                    Names::new(library, &prefs.scenes, &prefs.timelines)
                } else {
                    Names::default()
                };
                Pending::spawn_cancellable(move |flag| {
                    backup::preview_cancellable(&path, &names, || {
                        flag.load(std::sync::atomic::Ordering::Relaxed)
                    })
                })
                .map_or(Phase::Error(READ_ERROR), Phase::Reading)
            };
        });
    }
}

fn summary(ui: &mut Ui, report: &Report, page: &mut usize) {
    let included = report.included;
    ui.separator();
    let groups = |counts: backup::Counts| {
        [
            (tr("Profiles"), counts.profiles),
            (tr("Macros"), counts.macros),
            (tr("Lighting scenes"), counts.scenes),
        ]
    };
    ui.horizontal_wrapped(|ui| {
        for (label, count) in groups(included) {
            ui.strong(format!("{label} ({count})"));
        }
    });
    let skipped = report.omitted;
    let amber = Color32::from_rgb(243, 185, 101);
    if skipped != backup::Omissions::default() {
        ui.colored_label(amber, RichText::new(tr("Skipped")).strong());
        ui.indent("backup-omissions", |ui| {
            ui.horizontal_wrapped(|ui| {
                for (label, count) in groups(skipped.entries).into_iter().chain([
                    (tr("Button assignments"), skipped.assignments),
                    (tr("Profile options"), skipped.settings),
                ]) {
                    if count != 0 {
                        ui.colored_label(amber, format!("{label} ({count})"));
                    }
                }
            });
            if skipped.settings > 0 {
                caption(ui, tr("Skipped profile options can include app links, artwork, audio routes and unsupported settings."));
            }
            if skipped.assignments > 0 {
                caption(ui, tr("Skipped assignments use an unsupported control, an onboard macro or a macro missing from this backup."));
            }
            for pid in report.unknown_routes.iter().take(8) {
                ui.colored_label(amber, format!("{} · {pid:04X}", tr("Unknown device route")));
            }
            for id in &report.conflicting_keymaps {
                ui.colored_label(amber, trf!("Two profiles use keymap {0}. Choose another number.", id));
            }
        });
        ui.separator();
    }
    if report.rows.is_empty() {
        return;
    }
    const PAGE: usize = 6;
    let pages = report.rows.len().div_ceil(PAGE);
    if pages > 1 {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(*page > 0, Button::new(tr("Previous")))
                .clicked()
            {
                *page -= 1;
            }
            caption(ui, trf!("{0} of {1}", *page + 1, pages));
            if ui
                .add_enabled(*page + 1 < pages, Button::new(tr("Next")))
                .clicked()
            {
                *page += 1;
            }
        });
    }
    for row in report.rows.iter().skip(*page * PAGE).take(PAGE) {
        let kind = match row.kind {
            Kind::Profile(pid) if PRODUCTS.get(&pid).is_some_and(|p| p.variant == "BLE") => {
                format!("{} · {}", device_name(pid), tr("Bluetooth Low Energy"))
            }
            Kind::Profile(model) => device_name(model),
            Kind::Macro => tr("Macro").to_owned(),
            Kind::Scene => tr("Lighting").to_owned(),
        };
        ui.add(Label::new(format!("{kind} · {}", row.name)).wrap());
        let detail = match &row.status {
            Status::Included => continue,
            Status::NameTaken => tr("Name already used in this workspace").to_owned(),
            Status::Duplicate => tr("Skipped duplicate name").to_owned(),
            Status::Unsupported(id) => format!("{} · {id:04X}", tr("Unknown device")),
            Status::Missing(name) => trf!("Missing local macro “{0}”", name),
            Status::Cycle(name) => trf!("Circular macro reference to “{0}”", name),
            Status::Excluded => tr("Skipped").to_owned(),
        };
        ui.colored_label(amber, detail);
    }
}
