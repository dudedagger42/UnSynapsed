//! Unsaved Studio lighting and the open tab, kept for the next start. Both live
//! in keys of their own, so builds without them still load the same file and
//! write them back. Nothing here plays lighting or reaches a device.
use super::timeline::{DRAFT, Draft, TAB_MEMORY};
use super::*;
use serde_json::Value;
use std::time::{Duration, Instant};

/// An edit is saved once it pauses. A failed save waits longer.
const PAUSE: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Keeper {
    kept: Option<Draft>,
    /// When to save it, if it changed.
    due: Option<Instant>,
}
impl Keeper {
    /// The lighting was saved or discarded. True if there was a copy.
    pub(super) fn forget(&mut self) -> bool {
        self.due = None;
        self.kept.take().is_some()
    }
}

impl Preferences {
    pub(super) fn tab_memory(&self) -> tabs::Memory {
        let saved = self.extensions.get(TAB_MEMORY);
        saved.map(tabs::Memory::read).unwrap_or_default()
    }

    pub(super) fn keep_draft(&mut self, draft: Option<Value>) {
        match draft {
            Some(draft) => {
                self.extensions.insert(DRAFT.into(), draft);
            }
            None => {
                self.extensions.remove(DRAFT);
            }
        }
        // The copy of an earlier build must not come back after this one.
        let memory = self.extensions.get_mut(TAB_MEMORY);
        if let Some(memory) = memory.and_then(Value::as_object_mut)
            && memory.get("studio").and_then(Draft::read).is_some()
        {
            memory.remove("studio");
        }
    }
}

impl App {
    /// Unlike a choice the user made, this fails silently.
    fn store_silently(&mut self, next: Preferences) -> bool {
        let status = std::mem::take(&mut self.msg);
        let dialog = self.desk.message.take();
        let saved = self.store_preferences(next);
        self.msg = status;
        self.desk.message = dialog;
        saved
    }

    pub(in crate::ui) fn save_tab_memory(&mut self, memory: tabs::Memory) -> bool {
        let mut next = self.desk.prefs.data.clone();
        let saved = next.extensions.entry(TAB_MEMORY.into()).or_default();
        memory.write(saved);
        self.store_silently(next)
    }

    /// Only the main library keeps its Studio for the next start.
    fn note_draft(&mut self) {
        // Lighting discarded on the way out stays discarded.
        if self.closing || self.finishing_exit || self.devices.current.is_some() {
            return;
        }
        let State {
            studio,
            data,
            draft,
            ..
        } = &mut self.desk.prefs;
        if studio.keep(data, &mut draft.kept) {
            draft.due = Some(Instant::now() + PAUSE);
        }
    }
    fn store_draft(&mut self) -> bool {
        let kept = self.desk.prefs.draft.kept.as_ref();
        let Ok(kept) = kept.map(serde_json::to_value).transpose() else {
            return false;
        };
        let mut next = self.desk.prefs.data.clone();
        next.keep_draft(kept);
        self.store_silently(next)
    }

    /// Save the copy once the edits have paused or the app is closing.
    pub(in crate::ui) fn save_draft(&mut self, ctx: &Context, now: bool) {
        self.note_draft();
        let Some(due) = self.desk.prefs.draft.due else {
            return;
        };
        let wait = due.saturating_duration_since(Instant::now());
        if !now && !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        let saved = self.store_draft();
        self.desk.prefs.draft.due = (!saved).then(|| Instant::now() + RETRY);
    }

    /// True when the open Studio lighting is safe on disk for the next start.
    /// Lighting that couldn't be opened again still needs the question.
    pub(in crate::ui) fn keep_draft(&mut self) -> bool {
        if self.devices.current.is_some() || self.ambient_draft().validate().is_err() {
            return false;
        }
        self.note_draft();
        let saved = self.store_draft();
        if saved {
            self.desk.prefs.draft.due = None;
        }
        saved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::PRODUCTS;

    fn draw(ctx: &Context, app: &mut App) {
        crate::ui::offscreen_frame(ctx, RawInput::default(), |ui| {
            app.workspace_tabs(ui, Pos2::ZERO, 1280.);
        });
    }
    fn desktop() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let file = serde_json::json!({"schema_version": 1, "welcome_complete": true});
        fs::write(dir.path().join("desktop.json"), file.to_string()).unwrap();
        dir
    }
    fn read(dir: &tempfile::TempDir) -> Value {
        serde_json::from_slice(&fs::read(dir.path().join("desktop.json")).unwrap()).unwrap()
    }
    /// An edit that only changes the draft.
    fn edit(app: &mut App, spatial: bool) {
        app.edit_ambient_preset(
            Some(crate::studio::ambient::Preset {
                region: [0, 0, 50, 100],
                spatial,
                rate: Default::default(),
                tuning: Default::default(),
                overlay: None,
            }),
            false,
        );
    }

    #[test]
    fn the_open_tab_its_section_and_the_studio_draft_survive_a_restart() {
        let dir = desktop();
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        app.reopen_tab();
        app.hardware.discovered(Ok(vec![0xc4]));
        app.open_performance(&PRODUCTS[&0xc4]);
        let place = app.product.position();
        draw(&ctx, &mut app);
        edit(&mut app, true);
        assert!(app.studio_dirty());
        // Nothing is written until the changes pause, or the app closes.
        assert!(app.take_tab_memory(&ctx, false).is_none());
        app.save_draft(&ctx, false);
        assert!(read(&dir).get(DRAFT).is_none());
        let memory = app.take_tab_memory(&ctx, true).unwrap();
        assert!(app.save_tab_memory(memory));
        assert!(app.take_tab_memory(&ctx, true).is_none());
        app.save_draft(&ctx, true);
        let draft = app.ambient_draft().clone();

        let mut next = App::workspace(&ctx);
        next.test_desktop(&dir);
        assert!(next.studio_dirty());
        assert!(next.ambient_draft() == &draft);
        assert!(!next.studio.test_pending() && next.pending.is_none());
        next.scan = None;
        next.reopen_tab();
        draw(&ctx, &mut next);
        assert_eq!(next.page, Screen::Dashboard);
        next.hardware.discovered(Ok(vec![0xc4]));
        next.reopen_tab();
        assert_eq!(next.page, Screen::Product);
        assert_eq!(next.product.position(), place);
        assert!(!next.studio.test_pending() && next.pending.is_none());

        // Never take the page from a user who already went somewhere.
        let mut busy = App::workspace(&ctx);
        busy.test_desktop(&dir);
        busy.go(Screen::Macro);
        busy.reopen_tab();
        busy.go(Screen::Dashboard);
        busy.hardware.discovered(Ok(vec![0xc4]));
        busy.reopen_tab();
        assert_eq!(busy.page, Screen::Dashboard);
    }

    #[test]
    fn exit_keeps_unsaved_lighting_and_only_asks_when_it_cannot() {
        let dir = desktop();
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        edit(&mut app, true);
        app.request_exit(&ctx);
        assert!(app.closing && !app.confirming_studio_exit());
        assert!(read(&dir)[DRAFT].is_object());

        // Undoing the edit also removes the copy.
        let mut next = App::workspace(&ctx);
        next.test_desktop(&dir);
        assert!(next.studio_dirty());
        next.save_draft(&ctx, true);
        next.edit_ambient_preset(None, false);
        assert!(!next.studio_dirty());
        next.save_draft(&ctx, true);
        assert!(read(&dir).get(DRAFT).is_none());

        // Another instance changed the file, so this one can't keep it.
        fs::write(
            dir.path().join("desktop.json"),
            r#"{"schema_version":1,"welcome_complete":true,"other":1}"#,
        )
        .unwrap();
        edit(&mut next, false);
        next.request_exit(&ctx);
        assert!(!next.closing && next.confirming_studio_exit());
        assert!(next.desk.message.is_none());
    }

    #[test]
    fn a_copy_from_an_earlier_build_moves_and_an_unreadable_one_stays() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        edit(&mut app, true);
        app.note_draft();
        let draft = serde_json::to_value(app.desk.prefs.draft.kept.as_ref().unwrap()).unwrap();
        let mut prefs = Preferences::default();
        let memory = serde_json::json!({"last": "home", "spots": {}, "studio": draft});
        prefs.extensions.insert(TAB_MEMORY.into(), memory);
        prefs.keep_draft(Some(draft.clone()));
        assert!(prefs.extensions[DRAFT] == draft);
        assert!(prefs.extensions[TAB_MEMORY].get("studio").is_none());
        assert_eq!(prefs.extensions[TAB_MEMORY]["last"], "home");

        prefs.extensions.get_mut(TAB_MEMORY).unwrap()["studio"] = "newer".into();
        prefs.keep_draft(None);
        assert!(!prefs.extensions.contains_key(DRAFT));
        assert_eq!(prefs.extensions[TAB_MEMORY]["studio"], "newer");
    }
}
