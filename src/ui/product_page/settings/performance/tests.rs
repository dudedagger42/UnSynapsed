//! Click the real card against a scripted worker. No device is opened.
use super::*;
use crate::catalog::{
    Change,
    system::{banks::Supply, screen},
    units::Unit,
};
use crate::ui::{navigation::Screen, reconnect::workflows::editor, style};
use crate::worker::{Reply, RequestId, script::Script};
use std::time::Instant;
use unsynapsed_engine::simulation::with_library_root;

const BLADE: u16 = 0x29f;

fn setting(pid: u16, code: u8, edit: impl FnOnce(&mut serde_json::Value)) -> Setting {
    let mut v = serde_json::json!({
        "pid": pid, "battery": false, "adapter": [18, 14], "code": code,
        "fans": [{"id":1,"target":0},{"id":2,"target":0},{"id":0,"target":0},{"id":0,"target":0}],
        "limits": {"min": 34, "default": 41, "max": 52}, "levels": null, "max_fan": false
    });
    edit(&mut v);
    serde_json::from_value(v).unwrap()
}
fn custom(levels: [u8; 2], max_fan: Option<bool>) -> Setting {
    setting(BLADE, 4, |v| {
        v["limits"] = serde_json::Value::Null;
        v["levels"] = serde_json::json!(levels);
        v["max_fan"] = serde_json::json!(max_fan);
    })
}

struct Bench {
    ctx: Context,
    app: App,
    script: Script,
    pid: u16,
    card: &'static str,
    source: Source,
    width: f32,
    draft: Preferences,
}
impl Bench {
    fn run(pid: u16, live: Setting, test: impl FnOnce(Self)) {
        let dir = tempfile::tempdir().unwrap();
        with_library_root(dir.path(), || {
            let ctx = Context::default();
            let (mut app, script) = editor(&ctx, &dir, Unit::new(pid, b"blade", 1));
            app.page = Screen::Product;
            app.hardware.select(pid);
            app.pending = None;
            while script.next_request().is_some() {}
            let mut bench = Self {
                ctx,
                app,
                script,
                pid,
                card: "Performance Modes",
                source: if live.battery {
                    Source::Battery
                } else {
                    Source::Plugged
                },
                width: 600.,
                draft: Default::default(),
            };
            bench.app.hardware.received(pid, bench.rows(live));
            bench.draw(vec![]);
            test(bench);
        });
    }
    fn rows(&self, live: Setting) -> Result<crate::catalog::Readings, String> {
        Ok(vec![
            (Control::PerformanceMode, Ok(Value::PerformanceMode(live))),
            (
                Control::SystemFans,
                Ok(Value::SystemFans([5400, 5400, u16::MAX, u16::MAX])),
            ),
        ])
    }
    fn draw(&mut self, events: Vec<Event>) -> FullOutput {
        let p = &PRODUCTS[&self.pid];
        let group = groups(&self.app, p, "Performance")
            .into_iter()
            .find(|g| g.name == self.card)
            .unwrap();
        let saved = self.app.library.products.get(&p.model).and_then(|set| {
            let prefs = set.preferences.get(&set.selected)?;
            Some(prefs.clone())
        });
        let mut form = Form {
            saved: saved.unwrap_or_default(),
            draft: std::mem::take(&mut self.draft),
            ..Default::default()
        };
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000., 1400.))),
            events,
            ..Default::default()
        };
        let (source, width, app) = (self.source, self.width, &mut self.app);
        let frame = crate::ui::offscreen_frame(&self.ctx, input, |ui| {
            supply(ui, source);
            ui.set_width(width);
            app.cooling_card(ui, p, &group, &mut form);
        });
        self.draft = form.draft;
        frame
    }
    /// The whole page, with every notice around the cards.
    fn page(&mut self) -> Vec<String> {
        let (source, app) = (self.source, &mut self.app);
        let p = &PRODUCTS[&self.pid];
        let mut frame = FullOutput::default();
        for _ in 0..3 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 1800.))),
                ..Default::default()
            };
            frame = crate::ui::offscreen_frame(&self.ctx, input, |ui| {
                supply(ui, source);
                app.setting_cards(ui, p, "Performance", false);
            });
        }
        labels(&frame).into_iter().map(|(t, _)| t).collect()
    }
    /// Let the open page read the laptop, as it does after a while.
    fn glance(&mut self) -> RequestId {
        self.app.hardware.read_at = Instant::now().checked_sub(Duration::from_secs(25));
        self.app.hardware.laptop.reads.clear();
        self.draw(vec![]);
        self.glancing()
    }
    fn glancing(&mut self) -> RequestId {
        let Some((id, Job::Glance(pid), _)) = self.script.next_request() else {
            panic!("Expected a short read")
        };
        assert_eq!(pid, self.pid);
        assert!(self.app.pending.is_none());
        id
    }
    fn glanced(&mut self, id: RequestId, full: bool, live: Setting) {
        let rows = self.rows(live);
        self.script
            .deliver(Some(id), Reply::Glance(self.pid, full, rows));
        self.app.replies();
    }
    fn failed(&mut self, id: RequestId, live: Setting, message: &str) {
        let rows = self.rows(live).unwrap();
        self.script.deliver(
            Some(id),
            Reply::RefreshedAfterError(self.pid, rows, message.into()),
        );
        self.app.replies();
    }
    fn texts(&mut self) -> Vec<(String, Rect)> {
        self.draw(vec![]);
        labels(&self.draw(vec![]))
    }
    fn says(&mut self, text: &str) -> bool {
        self.texts().iter().any(|(t, _)| t.contains(text))
    }
    /// The marked segment of each row, and whether it waits for the laptop.
    fn marks(&mut self) -> Vec<(String, bool)> {
        self.draw(vec![]);
        let frame = self.draw(vec![]);
        let labels = labels(&frame);
        frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Rect(r) if r.fill == style::accent() || r.fill == style::accent_fill() => {
                    let (name, _) = labels.iter().find(|(_, at)| r.rect.contains(at.center()))?;
                    Some((name.clone(), r.fill != style::accent()))
                }
                _ => None,
            })
            .filter(|(name, _)| !["Plugged In", "On Battery"].contains(&name.as_str()))
            // The speed slider has a box in the same color.
            .filter(|(name, _)| name.parse::<u16>().is_err())
            .collect()
    }
    fn settled(&mut self, names: &[&str]) {
        let want = names.iter().map(|n| ((*n).to_owned(), false));
        assert_eq!(self.marks(), want.collect::<Vec<_>>());
    }
    /// `nth` tells the CPU row from the GPU row.
    fn click_at(&mut self, name: &str, nth: usize) {
        let pos = self
            .texts()
            .into_iter()
            .filter(|(t, _)| t == name)
            .nth(nth)
            .unwrap_or_else(|| panic!("Missing {name}"))
            .1
            .center();
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.draw(vec![Event::PointerMoved(pos)]);
        self.draw(vec![button(true)]);
        self.draw(vec![button(false)]);
        assert!(self.app.confirmation.is_none(), "{name} asked first");
    }
    fn click(&mut self, name: &str) {
        self.click_at(name, 0);
    }
    fn quiet(&mut self) {
        self.app.drive_laptop();
        assert!(self.script.next_request().is_none());
    }
    fn change(&mut self) -> (RequestId, Setting, Setting) {
        self.app.drive_laptop();
        let Some((
            id,
            Job::Change(Change {
                control: Control::PerformanceMode,
                previous: Value::PerformanceMode(old),
                next: Value::PerformanceMode(new),
                ..
            }),
            _,
        )) = self.script.next_request()
        else {
            panic!("Expected a performance change")
        };
        old.validate_change(new).unwrap();
        self.quiet();
        (id, old, new)
    }
    fn reply(&mut self, id: RequestId, live: Setting) {
        let rows = self.rows(live);
        self.script
            .deliver(Some(id), Reply::Controls(self.pid, rows));
        self.app.replies();
    }
    fn plan(&self) -> Plan {
        let set = self.app.library.products.get(&PRODUCTS[&self.pid].model);
        let prefs = set.and_then(|set| set.preferences.get(&set.selected));
        match prefs.and_then(|p| p.get(&profile::key())) {
            Some(Preference::Cooling(plan)) => (**plan).clone(),
            _ => Plan::default(),
        }
    }
    fn save(&mut self, plan: Plan) {
        plan.validate(self.pid).unwrap();
        let mut next = self.app.library.clone();
        let set = next.products.entry(PRODUCTS[&self.pid].model).or_default();
        let name = set.selected.clone();
        set.preferences
            .entry(name)
            .or_default()
            .insert(profile::key(), Preference::Cooling(Box::new(plan)));
        assert!(self.app.update_library(next));
    }
}
fn supply(ui: &Ui, source: Source) {
    ui.data_mut(|d| {
        d.insert_temp(
            Id::new("current system supply"),
            (
                Instant::now(),
                Supply {
                    source: Some(source),
                    percent: None,
                },
            ),
        )
    });
}
fn labels(frame: &FullOutput) -> Vec<(String, Rect)> {
    frame
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) => Some((
                t.galley.text().to_owned(),
                t.galley.rect.translate(t.pos.to_vec2()),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn a_click_moves_the_marker_at_once_and_sends_one_change() {
    let live = setting(BLADE, 0, |_| ());
    Bench::run(BLADE, live, |mut b| {
        b.settled(&["Balanced", "Auto"]);
        b.click("Silent");
        assert_eq!(
            b.marks(),
            [("Silent".to_owned(), true), ("Auto".to_owned(), true)]
        );
        let (id, old, new) = b.change();
        assert_eq!((old, new.code), (live, 5));
        assert_eq!(b.plan().plugged.mode, 0, "Saved before the laptop agreed");
        b.reply(id, new);
        b.quiet();
        b.settled(&["Silent", "Auto"]);
        assert_eq!(b.plan().plugged.mode, 5);
        // The marked choice is not a new request.
        b.click("Silent");
        b.quiet();
    });
}

#[test]
fn a_refused_or_ignored_change_returns_the_marker_with_one_reason() {
    let live = setting(BLADE, 0, |_| ());
    Bench::run(BLADE, live, |mut b| {
        b.click("Silent");
        let (id, ..) = b.change();
        let message = "Unconfirmed Performance Mode edit: No reply";
        let rows = b.rows(live).unwrap();
        b.script.deliver(
            Some(id),
            Reply::RefreshedAfterError(BLADE, rows, message.into()),
        );
        b.app.replies();
        b.quiet();
        b.settled(&["Balanced", "Auto"]);
        let all = b.texts();
        let reason = "That change didn’t go through. No reply";
        assert_eq!(all.iter().filter(|(t, _)| t == reason).count(), 1);
        assert!(b.app.hardware.message.is_empty());
        assert_eq!(b.plan().plugged.mode, 0);

        // The laptop answers, but keeps its mode. Never send that twice.
        b.click("Silent");
        assert!(!b.says(reason));
        let (id, ..) = b.change();
        b.reply(id, live);
        b.quiet();
        b.settled(&["Balanced", "Auto"]);
        assert!(b.says("The laptop still reports the old setting."));

        // Without an answer, read again and keep the reason.
        b.click("Silent");
        let (id, ..) = b.change();
        b.script
            .deliver(Some(id), Reply::Controls(BLADE, Err("Unplugged".into())));
        b.app.replies();
        assert!(b.app.hardware.pending_read(BLADE));
        assert!(b.marks().is_empty());
        b.app.poll_controls(&b.ctx.clone());
        let Some((id, Job::Inspect(BLADE), _)) = b.script.next_request() else {
            panic!("Expected a read")
        };
        b.reply(id, live);
        b.quiet();
        b.settled(&["Balanced", "Auto"]);
        assert!(b.says("That change didn’t go through. Unplugged"));
    });
}

#[test]
fn the_latest_click_wins_and_other_rows_keep_their_turn() {
    Bench::run(BLADE, setting(BLADE, 0, |_| ()), |mut b| {
        b.click("Silent");
        let (id, _, silent) = b.change();
        for name in ["Custom", "Balanced", "Custom"] {
            b.click(name);
            assert_eq!(b.marks()[0], (name.to_owned(), true));
            b.quiet();
        }
        b.reply(id, silent);
        let (id, old, new) = b.change();
        assert_eq!((old.code, new.code), (5, 4));
        // Back to the mode that the laptop has just left.
        b.click("Silent");
        b.reply(id, custom([1, 1], Some(false)));
        let (id, _, new) = b.change();
        assert_eq!(new.code, 5);
        b.reply(id, silent);
        b.quiet();
        b.settled(&["Silent", "Auto"]);
    });
    Bench::run(BLADE, custom([1, 1], Some(false)), |mut b| {
        b.click_at("Low", 0);
        let (id, _, first) = b.change();
        assert_eq!(first.levels, Some([0, 1]));
        b.click_at("High", 1);
        let marks = b.marks();
        assert_eq!(marks[1], ("Low".to_owned(), true));
        assert_eq!(marks[2], ("High".to_owned(), true));
        b.reply(id, first);
        let (id, old, second) = b.change();
        assert_eq!((old, second.levels), (first, Some([0, 2])));
        b.reply(id, second);
        b.quiet();
        b.settled(&["Custom", "Low", "High", "Auto"]);
        assert_eq!(b.plan().plugged.tuning().levels, Some([0, 2]));
    });
}

#[test]
fn a_successful_mode_change_leaves_no_warning_on_the_page() {
    let live = setting(BLADE, 0, |_| ());
    Bench::run(BLADE, live, |mut b| {
        let clean = |b: &mut Bench| {
            let page = b.page();
            assert!(page.iter().any(|t| t == "Custom"), "{page:?}");
            for text in &page {
                for bad in ["verified", "Could not", "Couldn’t", "go through"] {
                    assert!(!text.contains(bad), "{text}");
                }
            }
            assert!(b.app.confirmation.is_none());
            assert!(b.app.failed_report_control(BLADE).is_none());
            assert!(b.app.hardware.message.is_empty());
        };
        clean(&mut b);
        b.click("Custom");
        let (id, _, new) = b.change();
        // The laptop reports the levels of the new mode and no limits.
        let custom = custom([3, 2], Some(false));
        assert_ne!(new, custom);
        b.reply(id, custom);
        b.quiet();
        clean(&mut b);
        b.settled(&["Custom", "Boost", "High", "Auto"]);
        b.click("Balanced");
        let (id, ..) = b.change();
        b.reply(id, live);
        b.quiet();
        clean(&mut b);
    });
}

#[test]
fn a_background_read_holds_nothing_up() {
    let live = setting(BLADE, 0, |_| ());
    Bench::run(BLADE, live, |mut b| {
        let id = b.glance();
        assert!(b.app.hardware.message.is_empty());
        b.settled(&["Balanced", "Auto"]);
        // A click here waits for the reading.
        b.click("Silent");
        assert_eq!(b.marks()[0], ("Silent".to_owned(), true));
        b.quiet();
        // Another control is sent and not refused. The worker takes turns.
        let control = Control::Brightness {
            tx: 31,
            extended: true,
            zone: 5,
        };
        b.app.send(Job::Change(Change {
            pid: BLADE,
            control,
            previous: Value::Brightness(255),
            next: Value::Brightness(56),
        }));
        let Some((other, Job::Change(sent), _)) = b.script.next_request() else {
            panic!("The other control was refused")
        };
        assert_eq!(sent.control, control);
        b.glanced(id, false, live);
        b.quiet();
        b.reply(other, live);
        assert_eq!(b.change().2.code, 5);
    });
}

#[test]
fn a_refusal_gives_way_to_newer_states_once_it_was_readable() {
    let live = setting(BLADE, 0, |_| ());
    let reason = "That change didn’t go through. No reply";
    Bench::run(BLADE, live, |mut b| {
        b.click("Silent");
        let (id, ..) = b.change();
        b.failed(id, live, "No reply");
        b.app.hardware.laptop.age_notice();
        assert!(b.says(reason), "Nothing newer is known yet");

        b.click("Silent");
        let (id, ..) = b.change();
        b.failed(id, live, "No reply");
        b.quiet();
        let id = b.glance();
        b.glanced(id, false, live);
        assert!(b.says(reason), "It was too short to read");
        b.app.hardware.laptop.age_notice();
        assert!(!b.says(reason));
        b.quiet();
    });
    // It gives way to a failed read as well.
    Bench::run(BLADE, live, |mut b| {
        b.click("Silent");
        let (id, ..) = b.change();
        b.failed(id, live, "No reply");
        b.quiet();
        let id = b.glance();
        let reply = Reply::Glance(BLADE, true, Err("Unplugged".into()));
        b.script.deliver(Some(id), reply);
        b.app.replies();
        b.app.hardware.laptop.age_notice();
        assert!(b.says("Couldn’t read the laptop. USB 029F · Unplugged"));
    });
    // A newer click is still due. The older failure leaves nothing behind.
    Bench::run(BLADE, live, |mut b| {
        b.click("Silent");
        let (id, ..) = b.change();
        b.click("Custom");
        b.failed(id, live, "No reply");
        assert!(b.app.hardware.message.is_empty());
        assert_eq!(b.change().2.code, 4);
    });
    // Only the acknowledgement was lost.
    Bench::run(BLADE, live, |mut b| {
        b.click("Silent");
        let (id, ..) = b.change();
        b.failed(id, setting(BLADE, 5, |_| ()), "No reply");
        b.quiet();
        b.settled(&["Silent", "Auto"]);
        assert!(!b.says("didn’t go through"));
        assert!(b.app.hardware.message.is_empty());
        assert_eq!(b.plan().plugged.mode, 0, "A recovery read is no save");
    });
}

#[test]
fn cpu_boost_is_an_ordinary_level_and_leaves_the_gpu_free() {
    Bench::run(BLADE, custom([3, 2], Some(false)), |mut b| {
        b.settled(&["Custom", "Boost", "High", "Auto"]);
        let boosts = b.texts().iter().filter(|(t, _)| t == "Boost").count();
        assert_eq!(boosts, 1, "The GPU has no Boost");
        for (name, nth, levels) in [
            ("Medium", 1, [3, 1]),
            ("High", 0, [2, 1]),
            ("Boost", 0, [3, 1]),
        ] {
            b.click_at(name, nth);
            let (id, _, next) = b.change();
            assert_eq!(next.levels, Some(levels));
            b.reply(id, next);
            b.quiet();
            assert_eq!(b.plan().plugged.tuning().levels, Some(levels));
        }
        b.settled(&["Custom", "Boost", "Medium", "Auto"]);
    });
    for (max, reason) in [(Some(true), "Turn off Max fan"), (None, "Couldn’t check")] {
        let live = custom([1, 1], max);
        assert!(
            refusal(live, &Choice::Level(0, 0))
                .unwrap()
                .starts_with(reason)
        );
        Bench::run(BLADE, live, |mut b| {
            for (name, nth) in [("Low", 0), ("High", 1), ("Boost", 0)] {
                b.click_at(name, nth);
                b.quiet();
            }
        });
    }
    // These models take High on one side only.
    let live = setting(0x2e0, 4, |v| {
        v["levels"] = serde_json::json!([2, 1]);
        v["max_fan"] = serde_json::Value::Null;
    });
    assert_eq!(
        refusal(live, &Choice::Level(1, 2)).as_deref(),
        Some("Only one processor can use High at a time.")
    );
    // An older save with both keeps the rest of its settings.
    let mut old = Plan::default();
    let tune = old.plugged.settings.entry(4).or_default();
    tune.levels = Some([2, 2]);
    old.plugged.settings.entry(5).or_default().fixed = Some(3000);
    assert!(old.validate(0x2e0).is_err());
    let old = Preference::Cooling(Box::new(old));
    let plan = laptop::saved_plan(0x2e0, None, |_| Some(&old));
    assert_eq!(plan.plugged.settings[&4].levels, None);
    assert_eq!(plan.plugged.settings[&5].fixed, Some(3000));
}

#[test]
fn max_fan_is_an_ordinary_choice() {
    let live = custom([1, 1], Some(false));
    for width in [360., 600.] {
        Bench::run(BLADE, live, |mut b| {
            b.width = width;
            b.settled(&["Custom", "Medium", "Medium", "Auto"]);
            b.click("Max");
            assert_eq!(b.marks()[3], ("Max".to_owned(), true));
            let (id, old, on) = b.change();
            assert_eq!(Some(on), old.start_max_fan());
            b.reply(id, on);
            b.quiet();
            b.settled(&["Custom", "Medium", "Medium", "Max"]);
            b.click("Auto");
            let (id, _, off) = b.change();
            assert_eq!(off, live);
            b.reply(id, off);
            b.quiet();
            b.settled(&["Custom", "Medium", "Medium", "Auto"]);
        });
    }
    // Another mode needs the automatic fans first. That is its own change.
    Bench::run(BLADE, custom([1, 1], Some(true)), |mut b| {
        b.click("Silent");
        assert_eq!(b.marks()[0], ("Silent".to_owned(), true));
        let (id, _, off) = b.change();
        assert_eq!((off.code, off.max_fan_on()), (4, false));
        b.reply(id, off);
        let (_, _, next) = b.change();
        assert_eq!(next.code, 5);
    });
    // It cannot start outside Custom. Other laptops do not offer it.
    Bench::run(BLADE, setting(BLADE, 0, |_| ()), |mut b| {
        b.click("Max");
        b.quiet();
        b.settled(&["Balanced", "Auto"]);
        assert!(
            refusal(setting(BLADE, 0, |_| ()), &Choice::Max)
                .unwrap()
                .starts_with("Max fan needs Custom mode")
        );
    });
    Bench::run(0x2b7, setting(0x2b7, 4, |_| ()), |mut b| {
        assert!(!b.texts().iter().any(|(t, _)| t == "Max"));
    });
}

#[test]
fn the_reported_state_has_one_marker_per_row_and_no_extra_buttons() {
    // From a Blade 16 (2023): Custom, CPU in Boost, GPU High and Max fan.
    let live = custom([3, 2], Some(true));
    Bench::run(BLADE, live, |mut b| {
        let mut plan = Plan::default();
        plan.plugged.mode = 4;
        plan.plugged.settings.entry(4).or_default().levels = Some([2, 2]);
        b.save(plan);
        b.settled(&["Custom", "Boost", "High", "Max"]);
        // These stay greyed with a reason while Max fan is on.
        for (name, nth) in [("Medium", 0), ("Low", 1), ("Boost", 0), ("Fixed", 0)] {
            b.click_at(name, nth);
            b.quiet();
        }
        b.settled(&["Custom", "Boost", "High", "Max"]);
        let all = b.texts();
        assert_eq!(all.iter().filter(|(t, _)| *t == max_stays()).count(), 1);
        for (text, r) in &all {
            assert!(r.right() <= b.width + 8., "{text} ends at {}", r.right());
            for old in ["Refresh", "Turn o", "Review", "refresh rate", "saved but"] {
                assert!(!text.contains(old), "{text}");
            }
        }
        assert_eq!(
            refusal(live, &Choice::Fixed(4100)).unwrap(),
            "Fixed fan speed works in Balanced, Silent."
        );
        // Max fan does not keep the modes or Auto from being chosen.
        for choice in [Choice::Mode(0), Choice::Mode(5), Choice::Auto] {
            assert_eq!(refusal(live, &choice), None, "{choice:?}");
        }
    });
}

#[test]
fn a_fixed_speed_starts_within_the_reported_limits() {
    Bench::run(BLADE, setting(BLADE, 0, |_| ()), |mut b| {
        b.click("Fixed");
        let (id, _, next) = b.change();
        assert_eq!(next.target(), Some(41));
        b.reply(id, next);
        b.quiet();
        b.settled(&["Balanced", "Fixed"]);
        assert_eq!(b.plan().plugged.tuning().fixed, Some(4100));
        assert!(b.says("Lower speeds can run hotter."));
    });
    // A drag in the slider is one change, sent on release.
    let fixed = setting(BLADE, 0, |v| {
        for i in 0..2 {
            v["fans"][i]["target"] = 41.into();
        }
    });
    Bench::run(BLADE, fixed, |mut b| {
        b.settled(&["Balanced", "Fixed"]);
        let bar = b
            .draw(vec![])
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Rect(r) if r.rect.height() == 6. && r.rect.width() > 150. => Some(r.rect),
                _ => None,
            })
            .expect("speed slider");
        let at = |part: f32| pos2(bar.left() + bar.width() * part, bar.center().y);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        b.draw(vec![Event::PointerMoved(at(0.4))]);
        b.draw(vec![button(at(0.4), true)]);
        for part in [0.6, 0.8, 0.98] {
            b.draw(vec![Event::PointerMoved(at(part))]);
            b.quiet();
        }
        b.draw(vec![button(at(0.98), false)]);
        let (id, old, next) = b.change();
        assert_eq!(old, fixed);
        assert!(next.target().is_some_and(|n| (50..=52).contains(&n)));
        b.reply(id, next);
        b.quiet();
        assert_eq!(
            b.plan().plugged.tuning().fixed,
            next.target().map(|n| u16::from(n) * 100)
        );
        assert!(b.draft.is_empty());
    });
    // A saved speed follows its mode once the new limits are known.
    Bench::run(BLADE, setting(BLADE, 0, |_| ()), |mut b| {
        let mut plan = Plan::default();
        let tune = plan.plugged.settings.entry(5).or_default();
        tune.control = Fan::Fixed;
        tune.fixed = Some(4500);
        b.save(plan);
        b.click("Silent");
        assert_eq!(
            b.marks(),
            [("Silent".to_owned(), true), ("Fixed".to_owned(), true)]
        );
        let (id, _, mode) = b.change();
        assert!(!mode.fixed());
        b.reply(id, setting(BLADE, 5, |_| ()));
        let (id, _, speed) = b.change();
        assert_eq!((speed.code, speed.target()), (5, Some(45)));
        b.reply(id, speed);
        b.quiet();
        b.settled(&["Silent", "Fixed"]);
    });
}

#[test]
fn the_other_power_source_and_an_absent_laptop_only_edit_saved_values() {
    let battery = setting(BLADE, 6, |v| {
        v["battery"] = true.into();
        v["adapter"] = serde_json::Value::Null;
        v["limits"] = serde_json::Value::Null;
    });
    Bench::run(BLADE, battery, |mut b| {
        b.settled(&["Balanced", "Auto"]);
        b.click("Plugged In");
        b.click("Silent");
        b.click("Fixed");
        b.quiet();
        b.settled(&["Silent", "Fixed"]);
        assert!(b.says("Saved for when you’re plugged in."));
        let plan = b.plan();
        assert_eq!((plan.plugged.mode, plan.battery.mode), (5, 0));
        assert_eq!(plan.plugged.tuning().control, Fan::Fixed);
        assert!(!b.texts().iter().any(|(t, _)| t == "Max"));
    });
    Bench::run(BLADE, setting(BLADE, 0, |_| ()), |mut b| {
        b.app.hardware.connected.clear();
        b.click("Custom");
        b.click_at("High", 0);
        b.quiet();
        b.settled(&["Custom", "High", "Medium", "Auto"]);
        assert!(b.says("Changes are saved for next time."));
        assert_eq!(b.plan().plugged.tuning().levels, Some([2, 1]));
    });
}

#[test]
fn a_failed_read_marks_nothing_and_is_tried_again_by_itself() {
    let live = setting(BLADE, 0, |_| ());
    Bench::run(BLADE, live, |mut b| {
        b.app.hardware.received(BLADE, Err("No reply".into()));
        assert!(b.marks().is_empty());
        assert!(b.says("Couldn’t read the laptop. No reply"));
        b.click("Silent");
        b.quiet();
        assert!(!b.app.hardware.pending_read(BLADE));
        let id = b.glance();
        b.glanced(id, true, live);
        b.settled(&["Balanced", "Auto"]);
        // A later read fails.
        let id = b.glance();
        let reply = Reply::Glance(BLADE, true, Err("No reply".into()));
        b.script.deliver(Some(id), reply);
        b.app.replies();
        assert!(b.marks().is_empty());
        assert!(b.says("Couldn’t read the laptop. USB 029F · No reply"));
        let id = b.glance();
        b.glanced(id, false, live);
        b.settled(&["Balanced", "Auto"]);
        // A new power source is read at once.
        b.source = Source::Battery;
        b.draw(vec![]);
        b.glancing();
        assert!(b.marks().is_empty());
        assert!(b.says("Power source changed. Reading again."));
    });
}

#[test]
fn a_short_read_after_a_failed_full_one_asks_for_every_control() {
    let live = setting(BLADE, 0, |_| ());
    Bench::run(BLADE, live, |mut b| {
        let id = b.glance();
        b.app.hardware.received(BLADE, Err("No reply".into()));
        b.glanced(id, false, live);
        assert!(b.app.hardware.pending_read(BLADE));
        b.app.poll_controls(&b.ctx.clone());
        let Some((id, Job::Inspect(BLADE), _)) = b.script.next_request() else {
            panic!("Expected a full read")
        };
        b.reply(id, live);
        b.settled(&["Balanced", "Auto"]);
    });
}

#[test]
fn battery_saver_is_greyed_where_its_firmware_is_unchecked() {
    const PID: u16 = 0x2c6;
    let reason = "Battery Saver is unavailable.";
    let battery = |code: u8| {
        setting(PID, code, |v| {
            v["battery"] = true.into();
            v["adapter"] = serde_json::Value::Null;
            v["limits"] = serde_json::Value::Null;
            v["max_fan"] = serde_json::Value::Null;
        })
    };
    let live = battery(6);
    assert!(refusal(live, &Choice::Mode(3)).unwrap().starts_with(reason));
    assert_eq!(refusal(battery(3), &Choice::Mode(0)), None);
    Bench::run(PID, live, |mut b| {
        b.settled(&["Balanced"]);
        b.click("Battery Saver");
        b.quiet();
        b.settled(&["Balanced"]);
        // Saved values offer it no more than the laptop does.
        b.app.hardware.connected.clear();
        b.click("On Battery");
        b.click("Battery Saver");
        assert_eq!(b.plan().battery.mode, 0);
    });
    // An older save can hold it. Following does not start with that.
    let plugged = setting(PID, 0, |v| {
        v["adapter"] = serde_json::json!([17, 17]);
        v["max_fan"] = serde_json::Value::Null;
    });
    Bench::run(PID, plugged, |mut b| {
        assert!(!b.says(reason));
        let mut plan = Plan::default();
        plan.battery.mode = 3;
        b.save(plan);
        assert!(b.says(reason));
        b.click("Follow power changes");
        b.quiet();
    });
}

#[test]
fn leaving_the_laptop_tells_that_following_has_stopped() {
    let live = setting(BLADE, 0, |_| ());
    let ended = "Following power changes has stopped.";
    for sent in [false, true] {
        Bench::run(BLADE, live, |mut b| {
            let rule = status(Plan::default(), live, false);
            b.app.hardware.fan_rules.insert(BLADE, rule);
            b.click("Silent");
            let Some((id, Job::Cooling(_), _)) = b.script.next_request() else {
                panic!("Expected the session to stop")
            };
            b.app.hardware.fan_rules.clear();
            b.reply(id, live);
            if sent {
                b.app.drive_laptop();
                assert!(b.script.next_request().is_some());
            }
            b.app.msg.clear();
            b.app.hardware.select(0x237);
            b.quiet();
            assert_eq!(b.app.msg.ends_with(ended), !sent, "{}", b.app.msg);
            // It is said once.
            b.app.msg.clear();
            b.quiet();
            assert!(b.app.msg.is_empty());
        });
    }
}

fn status(plan: Plan, setting: Setting, curve: bool) -> Status {
    Status {
        plan,
        profile: "Default".into(),
        setting,
        temps: Default::default(),
        readings: None,
        curve,
        pad_rpm: None,
    }
}

#[test]
fn a_choice_while_following_restarts_the_session_with_it() {
    let live = setting(BLADE, 0, |_| ());
    Bench::run(BLADE, live, |mut b| {
        b.app
            .hardware
            .fan_rules
            .insert(BLADE, status(Plan::default(), live, false));
        assert!(b.says("Following power changes with “Default”."));
        b.click("Silent");
        let Some((id, Job::Cooling(stop), _)) = b.script.next_request() else {
            panic!("Expected the session to stop")
        };
        assert!(stop.plan.is_none());
        b.reply(id, live);
        b.app.drive_laptop();
        let Some((id, Job::Cooling(start), _)) = b.script.next_request() else {
            panic!("Expected the session to start again")
        };
        let Some((Policy::Follow(plan), before)) = start.plan else {
            panic!("Expected the saved settings")
        };
        assert_eq!((plan.plugged.mode, before), (5, live));
        let silent = setting(BLADE, 5, |_| ());
        b.reply(id, silent);
        assert_eq!(b.marks()[0], ("Silent".to_owned(), true));
        b.app
            .hardware
            .fan_rules
            .insert(BLADE, status(plan, silent, false));
        b.quiet();
        b.settled(&["Silent", "Auto"]);
        assert_eq!(b.plan().plugged.mode, 5);
    });
}

#[test]
fn a_session_that_cannot_start_again_says_so_and_stays_off() {
    let live = setting(BLADE, 0, |_| ());
    let ended = "Following power changes has stopped.";
    let restart = |b: &mut Bench| {
        let rule = status(Plan::default(), live, false);
        b.app.hardware.fan_rules.insert(BLADE, rule);
        b.click("Silent");
        let Some((id, Job::Cooling(_), _)) = b.script.next_request() else {
            panic!("Expected the session to stop")
        };
        b.app.hardware.fan_rules.clear();
        b.reply(id, live);
        b.app.drive_laptop();
        let Some((id, Job::Cooling(_), _)) = b.script.next_request() else {
            panic!("Expected the session to start again")
        };
        id
    };
    Bench::run(BLADE, live, |mut b| {
        let id = restart(&mut b);
        b.failed(id, live, "No reply");
        b.quiet();
        b.settled(&["Balanced", "Auto"]);
        assert!(b.says(&format!("That change didn’t go through. No reply. {ended}")));
        b.quiet();
    });
    // A slow start is not a failure. Its time counts from the reply.
    Bench::run(BLADE, live, |mut b| {
        let id = restart(&mut b);
        b.app.drive_laptop();
        std::thread::sleep(Duration::from_millis(2100));
        b.app.drive_laptop();
        b.reply(id, live);
        b.quiet();
        assert_eq!(b.marks()[0], ("Silent".to_owned(), true));
        assert!(!b.says("didn’t go through"));
        // The session never shows up.
        std::thread::sleep(Duration::from_millis(2100));
        b.quiet();
        assert!(b.says(ended));
        b.settled(&["Balanced", "Auto"]);
    });
    // Max fan ends it for good. That is a success, but not a silent one.
    let live = custom([1, 1], Some(false));
    Bench::run(BLADE, live, |mut b| {
        let mut plan = Plan::default();
        plan.plugged.mode = 4;
        let rule = status(plan, live, false);
        b.app.hardware.fan_rules.insert(BLADE, rule);
        b.click("Max");
        let Some((id, Job::Cooling(_), _)) = b.script.next_request() else {
            panic!("Expected the session to stop")
        };
        b.app.hardware.fan_rules.clear();
        b.reply(id, live);
        let (id, _, on) = b.change();
        b.reply(id, on);
        b.quiet();
        assert!(b.says(ended));
        assert!(!b.says("didn’t go through"));
    });
}

#[test]
fn a_curve_runs_from_the_strip_until_another_choice() {
    const PID: u16 = 0x2e0;
    let live = setting(PID, 0, |v| {
        v["adapter"] = serde_json::json!([17, 17]);
        v["max_fan"] = serde_json::Value::Null;
    });
    Bench::run(PID, live, |mut b| {
        b.card = "Fan Control";
        b.settled(&["Auto"]);
        b.click("Curve");
        let Some((id, Job::Cooling(start), _)) = b.script.next_request() else {
            panic!("Expected a session")
        };
        let Some((Policy::Follow(plan), _)) = start.plan else {
            panic!("Expected the curve")
        };
        assert_eq!(plan.plugged.tuning().control, Fan::Curve);
        b.reply(id, live);
        b.app
            .hardware
            .fan_rules
            .insert(PID, status(plan, live, true));
        b.quiet();
        assert_eq!(b.marks()[0], ("Curve".to_owned(), false));
        b.click("Auto");
        let Some((id, Job::Cooling(stop), _)) = b.script.next_request() else {
            panic!("Expected the session to stop")
        };
        assert!(stop.plan.is_none());
        b.app.hardware.fan_rules.clear();
        b.reply(id, live);
        b.quiet();
        b.settled(&["Auto"]);
        assert_eq!(b.plan().plugged.tuning().control, Fan::Auto);
    });
}

fn display(b: &mut Bench, events: Vec<Event>) -> Vec<(String, Rect)> {
    let p = &PRODUCTS[&BLADE];
    let (source, app) = (b.source, &mut b.app);
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 600.))),
        events,
        ..Default::default()
    };
    labels(&crate::ui::offscreen_frame(&b.ctx, input, |ui| {
        supply(ui, source);
        app.display_card(ui, p, screens::DISPLAY);
    }))
}
#[test]
fn the_display_page_reads_by_itself() {
    Bench::run(BLADE, setting(BLADE, 0, |_| ()), |mut b| {
        display(&mut b, vec![]);
        let shown = display(&mut b, vec![]);
        assert!(shown.iter().any(|(t, _)| t == "Reading the laptop…"));
        assert!(!shown.iter().any(|(t, _)| t.contains("Refresh")));
        b.app.hardware.read_at = Instant::now().checked_sub(Duration::from_secs(25));
        display(&mut b, vec![]);
        let Some((_, Job::GlanceScreen(BLADE), _)) = b.script.next_request() else {
            panic!("Expected a display read")
        };
        assert!(b.app.pending.is_none());
    });
}

#[test]
fn a_refresh_rate_shows_at_once_and_waits_for_its_turn() {
    Bench::run(BLADE, setting(BLADE, 0, |_| ()), |mut b| {
        let view = |rate| {
            Ok(Box::new(screen::View {
                pid: BLADE,
                panel: screen::Panel::simulated(&[60_000, 120_000, 240_000], rate),
                battery: false,
                testing: None,
            }))
        };
        let rate = |b: &mut Bench| {
            display(b, vec![]);
            let all = display(b, vec![]);
            let line = all.iter().find(|(t, _)| t.starts_with("2560 × 1600"));
            line.unwrap().0.rsplit("  ·  ").next().unwrap().to_owned()
        };
        let pick = |b: &mut Bench, name: &str| {
            let all = display(b, vec![]);
            let pos = all.iter().find(|(t, _)| t == name).unwrap().1.center();
            display(b, vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                let click = Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                display(b, vec![click]);
            }
        };
        let sent = |b: &mut Bench| {
            b.app.drive_laptop();
            let Some((id, Job::Screen(request), _)) = b.script.next_request() else {
                panic!("Expected a display change")
            };
            (id, request.action)
        };
        let read = |b: &mut Bench| {
            let Some((id, Job::GlanceScreen(BLADE), _)) = b.script.next_request() else {
                panic!("Expected a display read")
            };
            id
        };
        b.app.hardware.screen = Some(view(240_000));
        assert_eq!(rate(&mut b), "240 Hz");
        b.app.hardware.read_at = Instant::now().checked_sub(Duration::from_secs(25));
        display(&mut b, vec![]);
        let id = read(&mut b);
        pick(&mut b, "120 Hz");
        assert_eq!(rate(&mut b), "120 Hz");
        b.quiet();
        // However long the read takes, the click is not lost.
        b.script
            .deliver(Some(id), Reply::ScreenStatus(BLADE, view(240_000)));
        b.app.replies();
        assert_eq!(rate(&mut b), "120 Hz");
        let (id, action) = sent(&mut b);
        assert_eq!(action, screen::Action::Try(120_000));
        assert_eq!(rate(&mut b), "120 Hz");
        let refused = Reply::ScreenStatus(BLADE, Err("Mode refused".into()));
        b.script.deliver(Some(id), refused);
        b.app.replies();
        assert_eq!(rate(&mut b), "240 Hz");
        let says = |b: &mut Bench, text: &str| {
            let all = display(b, vec![]);
            all.iter().any(|(t, _)| t == text)
        };
        let reason = "That change didn’t go through. Mode refused";
        assert!(says(&mut b, reason));
        let id = read(&mut b);
        b.script
            .deliver(Some(id), Reply::ScreenStatus(BLADE, view(240_000)));
        b.app.replies();
        assert!(says(&mut b, reason));
        b.app.hardware.laptop.age_notice();
        assert!(!says(&mut b, reason));
        // A confirmed choice stays without a message.
        pick(&mut b, "60 Hz");
        let (id, _) = sent(&mut b);
        b.script
            .deliver(Some(id), Reply::ScreenStatus(BLADE, view(60_000)));
        b.app.replies();
        assert_eq!(rate(&mut b), "60 Hz");
        b.quiet();
    });
}

#[test]
fn performance_reading_expires_only_after_a_known_power_transition() {
    for battery in [false, true] {
        assert!(!source_changed(battery, None));
        assert!(!source_changed(battery, Some(Source::Shared)));
        assert_eq!(source_changed(battery, Some(Source::Plugged)), battery);
        assert_eq!(source_changed(battery, Some(Source::Battery)), !battery);
    }
}

#[test]
fn manual_speed_hint_names_the_reason_that_applies() {
    for pid in [0x29f, 0x2c5] {
        for m in cooling::modes(pid).iter().filter(|m| !m.pad) {
            let plugged = automatic_only(pid, m, false);
            assert_eq!(plugged.is_none(), m.fixed, "{pid:04X} {}", m.name);
            if let Some(text) = plugged.filter(|_| m.shown(false)) {
                assert_eq!(text, "Fixed fan speed works in Balanced, Silent.");
            }
            assert_eq!(
                automatic_only(pid, m, true).unwrap(),
                "Fans are automatic on battery."
            );
        }
    }
}

#[test]
fn editing_one_level_keeps_the_level_the_laptop_reports_for_the_other() {
    let m = cooling::modes(BLADE).iter().find(|m| m.levels).unwrap();
    for (saved, live, pair) in [
        (Some([0, 1]), Some([2, 2]), [0, 1]),
        (None, Some([0, 2]), [0, 2]),
        (None, Some([3, 2]), [3, 2]),
        (None, Some([2, 3]), [1, 1]),
        (None, None, [1, 1]),
    ] {
        assert_eq!(starting_levels(m, saved, live), pair);
    }
    let mut plan = Plan::default();
    plan.plugged.settings.entry(4).or_default().levels = Some([1, 1]);
    Choice::Level(0, 1).record(&mut plan.plugged, custom([0, 2], Some(false)));
    assert_eq!(plan.plugged.mode, 4);
    assert_eq!(plan.plugged.tuning().levels, Some([1, 2]));
}

fn view(saved: &Plan, reading: Reading) -> View<'_> {
    View {
        pid: BLADE,
        full: true,
        battery: false,
        profile: "Default",
        saved,
        reading,
        following: None,
        refused: None,
    }
}
#[test]
fn one_line_describes_the_connection_and_then_the_laptop() {
    let plan = Plan::default();
    let says = |reading| note(&view(&plan, reading)).unwrap_or_default();
    for (reading, text) in [
        (Reading::Offline, "Changes are saved for next time."),
        (Reading::Busy, "Reading the laptop…"),
        (Reading::Stale, "Power source changed. Reading again."),
        (
            Reading::Failed("USB 029F · No reply".into()),
            "Couldn’t read the laptop. USB 029F · No reply",
        ),
        (
            Reading::Ready(custom([1, 1], Some(false))),
            "Fixed fan speed works in Balanced, Silent.",
        ),
        (Reading::Ready(setting(BLADE, 0, |_| ())), ""),
        (
            Reading::Ready(setting(BLADE, 0, |v| v["limits"] = serde_json::Value::Null)),
            "Couldn’t read fan limits. Only Auto is available.",
        ),
        (
            Reading::Ready(setting(BLADE, 4, |v| {
                v["adapter"] = serde_json::json!([7, 14]);
            })),
            "Adapter 100 W, 250 W recommended. Only Balanced with automatic fans is available.",
        ),
    ] {
        assert_eq!(says(reading), text);
    }
    assert!(says(Reading::Ready(custom([2, 2], None))).starts_with("Couldn’t check Max fan"));
    // This Blade accepts off in any mode. Others need Custom mode.
    for (pid, text) in [
        (0x29f, "Max fan is on. The fans run at full speed"),
        (0x2b7, "Max fan is on. To turn it off"),
    ] {
        let live = setting(pid, 0, |v| v["max_fan"] = true.into());
        let mut view = view(&plan, Reading::Ready(live));
        view.pid = pid;
        let line = note(&view).unwrap_or_default();
        assert!(line.starts_with(text), "{line}");
    }
    for (levels, text) in [
        ([3, 2], "Fixed fan speed works in"),
        ([2, 3], "A custom power override is active."),
        ([3, 3], "A custom power override is active."),
    ] {
        assert!(says(Reading::Ready(custom(levels, Some(false)))).starts_with(text));
    }
    let mut other = view(&plan, Reading::Ready(custom([1, 1], Some(true))));
    other.battery = true;
    assert_eq!(
        note(&other).as_deref(),
        Some("Saved for when you’re on battery.")
    );
    let mut refused = view(&plan, Reading::Ready(custom([3, 1], Some(true))));
    refused.refused = Some("Why");
    assert_eq!(note(&refused).as_deref(), Some("Why"));
}

#[test]
fn following_mentions_saved_values_that_it_does_not_use() {
    let plan = Plan::default();
    let live = custom([3, 2], Some(true));
    let status = status(plan.clone(), live, false);
    let mut active = plan.clone();
    active.plugged.mode = 4;
    let mut other = plan.clone();
    other.battery.settings.entry(6).or_default();
    for (saved, text) in [
        (&plan, "“Default”."),
        (&active, "“Default”."),
        (&other, "start again to use your changes."),
    ] {
        let mut v = view(saved, Reading::Ready(live));
        v.following = Some(&status);
        assert!(note(&v).unwrap().ends_with(text));
        v.full = false;
        assert_eq!(note(&v), Some(max_stays()));
    }
    let now = custom([1, 1], Some(false));
    let curve = Status {
        curve: true,
        ..status
    };
    assert_eq!(running(now, Some(&curve)), Some(FanRow::Curve));
    assert_eq!(running(live, Some(&curve)), Some(FanRow::Max));
    assert_eq!(running(now, None), Some(FanRow::Auto));
    assert_eq!(running(custom([1, 1], None), None), None);
}

#[test]
fn fan_readout_adds_temperatures_only_when_known() {
    let rpm = [5400, 5300, u16::MAX, u16::MAX];
    assert_eq!(readout(rpm, [None; 2]), "CPU 5400 RPM · GPU 5300 RPM");
    assert_eq!(
        readout(rpm, [Some(614), None]),
        "CPU 5400 RPM at 61°C · GPU 5300 RPM"
    );
}
