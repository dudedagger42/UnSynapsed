use super::*;
use crate::bindings::Step::{Delay, Down, Up, Wheel};

#[test]
fn reject_colliding_macro_names_and_preserve_local_playback() {
    let saved = vec![Sequence::default()];
    let name = saved[0].name.as_str();
    assert_eq!(name_issue(name, Some(name), &saved), None);
    assert!(name_issue(name, None, &saved).is_some());
    assert!(name_issue(&"é".repeat(50), None, &saved).is_some());
    let mut binding = Binding {
        kind: ActionKind::MacroRepeat,
        count: 2,
        value: 0,
        mods: 0,
    };
    assert_eq!(playback(&binding), "Play 2× · local name");
    binding.kind = ActionKind::MacroHeld;
    binding.value = 42;
    assert_eq!(playback(&binding), "While held · onboard slot 42");
}

#[test]
fn shift_click_range_and_keyboard_commands_work_in_the_editor() {
    let ctx = Context::default();
    let mut app = App::workspace(&ctx);
    app.open_sequence(
        Sequence {
            steps: vec![Down(4), Delay(99), Up(4), Wheel(true)],
            ..Default::default()
        },
        false,
    );
    assert!(app.dirty(), "A duplicated draft still needs a local save");
    let mut render = |mut events: Vec<Event>, modifiers| {
        events.insert(0, Event::ModifiersChanged(modifiers));
        crate::ui::offscreen_frame(
            &ctx,
            RawInput {
                events,
                screen_rect: Some(rect(Pos2::ZERO, 0., 0., 1280., 690.)),
                ..Default::default()
            },
            |ui| app.macros(ui),
        );
        (
            app.seq.steps.len(),
            app.editor.selection(app.seq.steps.len()),
        )
    };
    render(vec![], Modifiers::NONE);
    for (y, modifiers) in [(95., Modifiers::NONE), (179., Modifiers::SHIFT)] {
        let pos = pos2(700., y);
        for pressed in [true, false] {
            render(
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        pressed,
                        button: PointerButton::Primary,
                        modifiers,
                    },
                ],
                modifiers,
            );
        }
    }
    assert_eq!(render(vec![], Modifiers::NONE), (4, Some(0..3)));
    for (key, expected) in [
        (Key::D, (7, Some(3..6))),
        (Key::Z, (4, None)),
        (Key::Y, (7, None)),
    ] {
        let modifiers = Modifiers::COMMAND;
        let events = vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }];
        assert_eq!(render(events, modifiers), expected);
    }
}

#[test]
fn nested_backup_checks_and_reimports_preserve_the_child_even_after_a_collision() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("backup.json");
    let caller = Sequence {
        name: "Caller".into(),
        steps: vec![Step::Macro("Child".into())],
    };
    let child = Sequence {
        name: "Child".into(),
        steps: vec![Delay(80)],
    };
    let old = Sequence {
        name: "Child".into(),
        steps: vec![Delay(42)],
    };
    let mut library = Library::default();
    library.merge_one(old);
    assert!(library.merge(vec![caller.clone()]).is_err());
    assert_eq!(library.macros.len(), 1);
    write_backup(
        std::fs::File::create(&path)?,
        &[caller.clone(), child.clone()],
    )?;
    let incoming = synapse::read_group(std::slice::from_ref(&path))?.drafts;
    assert_eq!(Library::drafts(&path)?, incoming);
    assert_eq!(library.merge(incoming.clone())?, 2);
    assert_eq!(library.merge(incoming)?, 0);
    assert_eq!(library.macros[2].steps, [Step::Macro("Child (2)".into())]);
    assert_eq!(
        library.macros[2].playable(&library.macros)?.steps,
        [Delay(80)]
    );
    let old = Sequence {
        steps: vec![Step::LegacyMacro("Child".into())],
        ..caller
    };
    write_backup(std::fs::File::create(&path)?, &[old, child])?;
    assert!(
        Library::drafts(&path)
            .unwrap_err()
            .to_string()
            .contains("Reselect")
    );
    assert!(synapse::read_group(&[path]).is_ok());
    Ok(())
}

#[test]
fn single_export_round_trips_unicode_and_unfinished_edits() {
    let seq = Sequence {
        name: "Élan / 例".into(),
        steps: vec![Down(4), Delay(17)],
    };
    assert!(seq.encode().is_err());
    let dir = tempfile::tempdir().unwrap();
    let backup = dir.path().join("one.json");
    write_backup(
        std::fs::File::create(&backup).unwrap(),
        std::slice::from_ref(&seq),
    )
    .unwrap();
    let decoded = synapse::read_group(&[backup]).unwrap().drafts;
    assert_eq!(decoded, vec![seq.clone()]);
    let mut library = Library::default();
    library.macros.push(Sequence {
        name: seq.name.clone(),
        steps: vec![Wheel(true)],
    });
    assert_eq!(library.merge(decoded.clone()).unwrap(), 1);
    assert_eq!(library.merge(decoded).unwrap(), 0);
    assert_eq!(library.macros[1].name, format!("{} (2)", seq.name));
    assert_eq!(library.macros[1].steps, seq.steps);
    let mut bytes = vec![];
    assert!(
        write_backup(
            &mut bytes,
            &[Sequence {
                name: " ".into(),
                steps: vec![]
            }]
        )
        .is_err()
    );
    assert!(bytes.is_empty());
}

#[test]
fn reverse_selection_moves_duplicates_and_deletes_as_a_unit() {
    let mut editor = Editor::default();
    let mut seq = Sequence {
        steps: vec![Wheel(true), Down(4), Delay(10), Up(4), Wheel(false)],
        ..Default::default()
    };
    let before = seq.clone();
    editor.click_row(3, false, seq.steps.len());
    editor.click_row(1, true, seq.steps.len());
    assert_eq!(editor.selection(5), Some(1..4));
    editor.remember(seq.clone());
    editor.row_action(&mut seq.steps, RowAction::Earlier);
    assert_eq!(editor.selection(5), Some(0..3));
    assert_eq!(&seq.steps[..3], &before.steps[1..4]);
    editor.row_action(&mut seq.steps, RowAction::Later);
    assert_eq!(seq, before);
    editor.row_action(&mut seq.steps, RowAction::Duplicate);
    assert_eq!(editor.selection(8), Some(4..7));
    assert!(seq.encode().is_ok());
    let duplicated = seq.clone();
    editor.undo_redo(&mut seq, false);
    assert_eq!(seq, before);
    assert_eq!(editor.selection(5), None);
    editor.undo_redo(&mut seq, true);
    assert_eq!(seq, duplicated);
    editor.set_range(4..7);
    editor.row_action(&mut seq.steps, RowAction::Delete);
    assert_eq!(seq, before);
    editor.click_row(3, false, seq.steps.len());
    editor.click_row(1, true, seq.steps.len());
    editor.insert_steps(&mut seq, vec![Delay(123)]);
    assert_eq!(seq.steps[4], Delay(123));
    assert_eq!(editor.selection(6), Some(4..5));
}

#[test]
fn bulk_delay_changes_preserve_input_order_and_boundaries() {
    use Step::RandomDelay;
    let events = [
        Delay(40),
        Down(4),
        Up(4),
        Delay(10),
        Wheel(false),
        Delay(125),
    ];
    let mut edit = DelayEdit::default();
    assert_eq!(
        edit.transform(&events),
        [
            Delay(100),
            Down(4),
            Up(4),
            Delay(100),
            Wheel(false),
            Delay(100)
        ]
    );
    edit.fill = true;
    assert_eq!(
        edit.transform(&events[1..5]),
        [Down(4), Delay(100), Up(4), Delay(100), Wheel(false)]
    );
    edit.mode = Timing::Scale;
    edit.percent = 150;
    assert_eq!(
        edit.transform(&events),
        [
            Delay(60),
            Down(4),
            Up(4),
            Delay(15),
            Wheel(false),
            Delay(188)
        ]
    );
    assert_eq!(edit.transform(&[Delay(u32::MAX)]), [Delay(u32::MAX)]);
    edit.mode = Timing::Random;
    edit.random = [5, 1];
    let changed = edit.transform(&events);
    assert_eq!(changed.len(), 7);
    assert_eq!(
        changed
            .iter()
            .filter(|s| matches!(s, RandomDelay(1, 5)))
            .count(),
        4
    );
    edit.mode = Timing::Scale;
    assert_eq!(
        edit.transform(&[RandomDelay(10, 5000)]),
        [RandomDelay(15, 5000)]
    );
    edit.mode = Timing::Freeze;
    assert_eq!(
        edit.transform(&[Delay(20), RandomDelay(45, 45)]),
        [Delay(20), Delay(45)]
    );
    assert_eq!(
        edit.transform(&changed)
            .iter()
            .filter(|s| matches!(s, Delay(1..=5)))
            .count(),
        4
    );
    edit.mode = Timing::Remove;
    assert_eq!(edit.transform(&changed), [Down(4), Up(4), Wheel(false)]);
}
