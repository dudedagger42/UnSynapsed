//! Collect facts for a bug report, show them, then let the user save them.
//! The app never uploads anything.
use super::*;
use crate::report;

#[derive(Default)]
pub(super) enum Report {
    #[default]
    Closed,
    /// Waiting for the worker to finish what it does now.
    Waiting(Option<u16>),
    Reading(Option<u16>, RequestId),
    Ready {
        pid: Option<u16>,
        text: String,
        note: Option<Result<String, String>>,
    },
    Failed(Option<u16>, String),
}
enum Action {
    Close,
    Retry,
    Save,
    Issue,
}

impl Report {
    pub(super) fn open(&self) -> bool {
        !matches!(self, Self::Closed)
    }
    fn pid(&self) -> Option<u16> {
        match self {
            Self::Closed => None,
            Self::Waiting(pid) | Self::Reading(pid, _) | Self::Failed(pid, _) => *pid,
            Self::Ready { pid, .. } => *pid,
        }
    }
    /// A report the user closed or replaced meanwhile is dropped.
    pub(super) fn received(&mut self, id: Option<RequestId>, result: Result<String, String>) {
        if let Self::Reading(pid, wanted) = *self
            && id == Some(wanted)
        {
            *self = match result {
                Ok(text) => Self::Ready {
                    pid,
                    text,
                    note: None,
                },
                Err(e) => Self::Failed(pid, e),
            };
        }
    }
    pub(super) fn stopped(&mut self, reason: &str) {
        if let Self::Waiting(pid) | Self::Reading(pid, _) = *self {
            *self = Self::Failed(pid, reason.into());
        }
    }
    fn contents(&mut self, ui: &mut Ui) -> Option<Action> {
        let mut action = None;
        ui.set_width((ui.ctx().content_rect().width() - 80.).clamp(280., 640.));
        heading(ui, tr("Report a problem"));
        match self {
            Self::Closed => {}
            Self::Waiting(_) | Self::Reading(..) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("Checking your devices. This can take about a minute."));
                });
                caption(
                    ui,
                    tr("The app only reads. Your devices keep their settings."),
                );
                if command(ui, tr("Cancel")).clicked() {
                    action = Some(Action::Close);
                }
            }
            Self::Failed(_, error) => {
                ui.colored_label(Color32::LIGHT_RED, notice(error.as_str()));
                ui.horizontal(|ui| {
                    if primary(ui, tr("Try again"), true) {
                        action = Some(Action::Retry);
                    }
                    if command(ui, tr("Close")).clicked() {
                        action = Some(Action::Close);
                    }
                });
            }
            Self::Ready { text, note, .. } => {
                caption(
                    ui,
                    tr(
                        "Check the text, save it, then attach the file to a GitHub issue. The app sends nothing.",
                    ),
                );
                let height = (ui.ctx().content_rect().height() - 280.).clamp(120., 420.);
                Frame::new()
                    .fill(Color32::from_gray(14))
                    .inner_margin(10)
                    .show(ui, |ui| {
                        ScrollArea::both()
                            .id_salt("report-text")
                            .max_height(height)
                            .auto_shrink([false; 2])
                            .show(ui, |ui| {
                                ui.add(
                                    Label::new(RichText::new(text.as_str()).monospace().size(12.))
                                        .wrap_mode(TextWrapMode::Extend)
                                        .selectable(true),
                                );
                            });
                    });
                match note {
                    Some(Ok(done)) => {
                        ui.colored_label(accent(), done.as_str());
                    }
                    Some(Err(e)) => {
                        ui.colored_label(Color32::LIGHT_RED, notice(e.as_str()));
                    }
                    None => {}
                }
                ui.horizontal_wrapped(|ui| {
                    if primary(ui, tr("Save"), true) {
                        action = Some(Action::Save);
                    }
                    if command(ui, tr("Copy")).clicked() {
                        ui.ctx().copy_text(text.clone());
                        *note = Some(Ok(tr("Copied.").into()));
                    }
                    if command(ui, tr("Open GitHub issue"))
                        .on_hover_text(tr("Opens your browser. Drag the saved file onto the page."))
                        .clicked()
                    {
                        action = Some(Action::Issue);
                    }
                    if command(ui, tr("Close")).clicked() {
                        action = Some(Action::Close);
                    }
                });
            }
        }
        action
    }
}

impl App {
    pub(super) fn report_problem(&mut self, pid: Option<u16>) {
        self.report = Report::Waiting(pid);
    }
    pub(super) fn report_dialog(&mut self, ctx: &Context) {
        if let Report::Waiting(pid) = self.report {
            if self.stopped {
                self.report
                    .stopped("Device access stopped. Reopen UnSynapsed.");
            } else if self.pending.is_none() {
                self.send(Job::Report(Box::new(report::Facts {
                    app: crate::app_version(),
                    pid,
                    game_lighting: Some(self.game_lighting_enabled()),
                    names: self.private_names(),
                    ..Default::default()
                })));
                if let Some(id) = self.pending {
                    self.report = Report::Reading(pid, id);
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if !self.report.open() {
            return;
        }
        let modal = Modal::new(Id::new("report-problem")).show(ctx, |ui| self.report.contents(ui));
        let pid = self.report.pid();
        match modal.inner {
            Some(Action::Close) => self.report = Report::Closed,
            Some(Action::Retry) => self.report_problem(pid),
            Some(Action::Save) => {
                if let Report::Ready { text, note, .. } = &mut self.report {
                    *note = Some(
                        report::save(text, pid)
                            .map(|path| trf!("Saved to {0}", path.display()))
                            .map_err(|e| format!("{e:#}")),
                    );
                }
            }
            Some(Action::Issue) => self.open_website(report::issue_url(pid)),
            None if modal.should_close() => self.report = Report::Closed,
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn texts(app: &mut App, ctx: &Context) -> Vec<String> {
        let mut out = vec![];
        for _ in 0..3 {
            out = crate::ui::offscreen_frame(
                ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(920., 630.))),
                    ..Default::default()
                },
                |ui| app.report_dialog(&ui.ctx().clone()),
            )
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        }
        out
    }
    fn ids() -> (RequestId, RequestId) {
        let id = |n: u64| -> RequestId { crate::worker::test_request_id(n) };
        (id(1), id(2))
    }
    #[test]
    fn the_report_is_shown_before_it_can_be_saved() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let (old, id) = ids();
        app.report = Report::Reading(Some(0x2d7), id);
        let shown = texts(&mut app, &ctx);
        assert!(shown.iter().any(|t| t.starts_with("Checking")), "{shown:?}");
        assert!(!shown.iter().any(|t| t == "Save"));
        app.report.received(Some(old), Ok("An older report".into()));
        app.report.received(None, Ok("Nobody asked".into()));
        assert!(matches!(app.report, Report::Reading(..)));
        app.report
            .received(Some(id), Ok("SUMMARY\nAll good".into()));
        let shown = texts(&mut app, &ctx);
        for label in ["Save", "Copy", "Open GitHub issue", "Close"] {
            assert!(shown.iter().any(|t| t == label), "{label} {shown:?}");
        }
        assert!(shown.iter().any(|t| t.contains("All good")));
        // A late answer never reopens a closed dialog.
        app.report = Report::Closed;
        app.report.received(Some(id), Ok("late".into()));
        assert!(!app.report.open());
        app.report = Report::Waiting(None);
        app.report.stopped("No worker");
        assert!(texts(&mut app, &ctx).iter().any(|t| t == "Try again"));
    }
    #[test]
    fn names_the_user_chose_are_collected() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.library.onboard.insert(2, "Night Raid".into());
        assert!(app.private_names().contains(&"Night Raid".to_owned()));
    }
}
