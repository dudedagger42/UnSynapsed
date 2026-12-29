use super::*;

fn keyboard() -> Editor {
    let mut e = Editor::default();
    e.draft.layers[0].target = Some(Output::Product(619));
    e
}
fn pointer(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}
fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}
fn run(ctx: &Context, editor: &mut Editor, events: Vec<Event>, modifiers: Modifiers) -> FullOutput {
    let input = RawInput {
        events: [Event::ModifiersChanged(modifiers)]
            .into_iter()
            .chain(events)
            .collect(),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1030., 1200.))),
        ..Default::default()
    };
    crate::ui::offscreen_frame(ctx, input, |ui| {
        let target = Output::Product(619);
        let zones = [(target, vec![(5, "Backlight")])].into();
        let maps = [(
            target,
            StudioMap {
                id: Some(1),
                frames: Ok(()),
                ports: None,
            },
        )]
        .into();
        editor.draw(ui, &zones, &maps, None);
    })
}
fn label(f: &FullOutput, name: &str) -> Pos2 {
    f.shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == name => Some(t.visual_bounding_rect().center()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing key {name}"))
}
fn label_last(f: &FullOutput, name: &str) -> Pos2 {
    f.shapes
        .iter()
        .rev()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == name => Some(t.visual_bounding_rect().center()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing key {name}"))
}
fn right_pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}
fn right_click(ctx: &Context, e: &mut Editor, p: Pos2) {
    let m = Modifiers::NONE;
    run(
        ctx,
        e,
        vec![Event::PointerMoved(p), right_pointer(p, true)],
        m,
    );
    run(ctx, e, vec![right_pointer(p, false)], m);
}
fn menu_action(ctx: &Context, e: &mut Editor, name: &str) {
    let m = Modifiers::NONE;
    let frame = run(ctx, e, vec![], m);
    let w = label(&frame, "W");
    right_click(ctx, e, w);
    let frame = run(ctx, e, vec![], m);
    let item = label_last(&frame, name);
    click(ctx, e, item, m);
}
fn click(ctx: &Context, e: &mut Editor, p: Pos2, m: Modifiers) {
    run(ctx, e, vec![Event::PointerMoved(p), pointer(p, true, m)], m);
    run(ctx, e, vec![pointer(p, false, m)], m);
}
fn disconnected_frame(editor: &mut Editor) -> FullOutput {
    let ctx = Context::default();
    crate::ui::configure_fonts(&ctx);
    crate::ui::offscreen_frame(
        &ctx,
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 1200.))),
            ..Default::default()
        },
        |ui| editor.draw(ui, &Zones::new(), &Maps::new(), None),
    )
}
fn picked(e: &Editor) -> Vec<u8> {
    let map = layout::find(619, 1).unwrap();
    let cells = e.canvas.picks.as_ref().map(|p| &p.cells);
    map.visible()
        .filter(|c| cells.is_some_and(|cells| cells.contains(&c.id)))
        .filter_map(|c| c.key)
        .collect()
}
fn press(ctx: &Context, e: &mut Editor, name: &str) {
    let frame = run(ctx, e, vec![], Modifiers::NONE);
    click(ctx, e, label(&frame, name), Modifiers::NONE);
}
fn selected(e: &Editor) -> Vec<u8> {
    let map = layout::find(619, 1).unwrap();
    let layer = &e.draft.layers[e.selected];
    let mask = &layer.pixels.as_ref().unwrap().cells;
    map.visible()
        .filter(|c| mask.contains(&c.id))
        .filter_map(|c| c.key)
        .collect()
}
#[test]
fn move_uses_the_connected_edition_and_keeps_offline_defaults_offline() {
    let target = Output::Product(0x226);
    let mut draft = Timeline::default();
    let mut canvas = Canvas::default();
    canvas.variants.insert(target, 3);
    let mut maps = Maps::new();
    assert_eq!(
        canvas.arrangement_map(target, &maps, &draft),
        layout::find(0x226, 3)
    );
    draft.layers[0].target = Some(target);
    draft.layers[0].pixels = Some(Selection {
        layout: 12,
        cells: layout::find(0x226, 12).unwrap().all(),
    });
    assert_eq!(
        canvas.arrangement_map(target, &maps, &draft),
        layout::find(0x226, 12)
    );
    maps.insert(
        target,
        StudioMap {
            id: Some(1),
            frames: Ok(()),
            ports: None,
        },
    );
    assert_eq!(
        canvas.arrangement_map(target, &maps, &draft),
        layout::find(0x226, 1)
    );
    assert_eq!(
        canvas.overview_map(target, &maps, &draft),
        layout::find(0x226, 12)
    );
    maps.get_mut(&target).unwrap().id = None;
    assert!(canvas.arrangement_map(target, &maps, &draft).is_none());
}

#[test]
fn legacy_visual_maps_stay_editable_without_offering_live_checks() {
    let ctx = Context::default();
    for (model, id) in [(0x0221, 1), (0x005c, 0)] {
        let target = Output::Product(model);
        let map = layout::design::find(model, id).unwrap();
        let mut editor = Editor::default();
        let layer = &mut editor.draft.layers[0];
        layer.kind = Kind::Reactive;
        let board = Board {
            target,
            id,
            layout: map,
            pixels: true,
            zones: Vec::new(),
            detail: Detail::Either,
        };
        board.set(layer, map.all());
        assert!(layer.pixels.is_some());
        let before = editor.draft.clone();
        let frame = crate::ui::offscreen_frame(
            &ctx,
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(580., 840.))),
                ..Default::default()
            },
            |ui| editor.canvas(ui, &Zones::new(), &Maps::new(), None),
        );
        let words = frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>();
        let expected = trf!(
            "{0} supports offline preview only in Studio.",
            output_name(target)
        );
        assert!(words.contains(&expected.as_str()), "{words:?}");
        assert!(!words.contains(&tr("Check lighting again")));
        assert!(editor.canvas.retry_lighting.is_none());
        assert_eq!(before, editor.draft);
    }
}

#[test]
fn disconnected_zone_previews_keep_the_two_speaker_rings_and_the_dock_separate() {
    let target = Output::Product(0x0517);
    let dock = Output::Product(0x007e);
    let zones = offline_zones(target).unwrap();
    assert_eq!(zones, [(16, "Right"), (17, "Left")]);
    assert_eq!(offline_zone_layout(0x0517), Some(0));
    assert_eq!(offline_zones(dock).unwrap(), [(0, "All zones")]);
    let board = Board {
        target,
        id: 0,
        layout: layout::find(0x0517, 0).unwrap(),
        pixels: false,
        zones: zones.clone(),
        detail: Detail::Zones,
    };
    let mut editor = Editor::default();
    let mut right = Layer::new(Kind::Static, editor.draft.length);
    right.target = Some(target);
    right.mask.insert(16);
    right.stops.insert(0, [209, 30, 20]);
    let mut left = right.clone();
    left.mask = [17].into();
    left.stops.insert(0, [10, 223, 70]);
    let mut other = right.clone();
    other.target = Some(dock);
    other.mask.clear();
    other.stops.insert(0, [10, 45, 250]);
    editor.draft.layers = vec![other, right, left];
    editor.draft.level = 100;
    editor.selected = 1;
    let before = editor.draft.clone();
    let selected = before.selected(target);
    for cell in board.layout.visible() {
        let rgb = if cell.region == 16 {
            [209, 30, 20]
        } else {
            [10, 223, 70]
        };
        assert_eq!(board.color(&selected, cell, 0, None, None), Some(rgb));
    }
    let frame = disconnected_frame(&mut editor);
    for text in ["Offline preview", "Left", "Right", output_name(dock)] {
        label(&frame, text);
    }
    for rgb in [[209, 30, 20], [10, 223, 70], [10, 45, 250]] {
        assert!(frame.shapes.iter().any(|s| matches!(&s.shape, Shape::Rect(r) if r.fill == swatch(rgb) && r.rect.size() == vec2(24.,20.))));
    }
    assert_eq!(editor.draft, before);
    assert_eq!(editor.canvas.retry_lighting, None);
    // Identical regions across different regional shapes allow swatches,
    // but a zone-only file does not identify a keyboard geometry.
    assert_eq!(offline_zone_layout(0x0233), None);
    assert!(
        editor
            .canvas
            .arrangement_map(Output::Product(0x0233), &Maps::new(), &editor.draft)
            .is_none()
    );
    assert_eq!(
        editor
            .canvas
            .arrangement_map(target, &Maps::new(), &editor.draft),
        Some(board.layout)
    );
    assert_eq!(
        offline_zones(Output::Product(0x0233)).unwrap(),
        [(0, "All zones")]
    );
    for id in [0x0221, 0x0257, 0xffff] {
        assert!(offline_zones(Output::Product(id)).is_none());
    }
}

#[test]
fn simulated_audio_preview_uses_the_timeline_clock_for_keys_and_zones() {
    let mut editor = Editor::default();
    let target = Output::Product(0x0221);
    let map = layout::design::find(0x0221, 12).unwrap();
    let cell = map.visible().next().unwrap();
    let board = Board {
        target,
        id: 12,
        layout: map,
        pixels: true,
        zones: Vec::new(),
        detail: Detail::Either,
    };
    let mut audio = Layer::new(Kind::Audio, editor.draft.length);
    audio.motion.palette = true;
    audio.stops = [(0, [0; 3]), (1000, [130, 40, 255])].into();
    board.set(&mut audio, [cell.id].into());
    editor.draft.layers = vec![audio.clone()];
    let before = editor.draft.clone();
    editor.position = 500;
    let frame = disconnected_frame(&mut editor);
    label(&frame, "Audio Meter previews use simulated levels.");
    assert!(
        !frame
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "All zones"))
    );
    assert_eq!(editor.draft, before);
    assert_eq!(editor.canvas.retry_lighting, None);
    assert_eq!(
        board.color(&before, cell, 500, None, None),
        Some([130, 40, 255])
    );
    assert_eq!(board.color(&before, cell, 1500, None, None), Some([0; 3]));
    assert_eq!(
        board.color(&before, cell, 2500, None, None),
        Some([130, 40, 255])
    );
    let zone = Output::Product(0x007e);
    let labels = offline_zones(zone).unwrap();
    let board = Board {
        target: zone,
        id: 0,
        layout: layout::find(0x007e, 0).unwrap(),
        pixels: false,
        zones: labels.clone(),
        detail: Detail::Zones,
    };
    let cell = board.layout.visible().next().unwrap();
    audio.target = Some(zone);
    audio.pixels = None;
    editor.draft.layers = vec![audio];
    assert_eq!(
        board.color(&editor.draft, cell, 500, None, None),
        Some([130, 40, 255])
    );
    assert_eq!(
        board.color(&editor.draft, cell, 1500, None, None),
        Some([0; 3])
    );
    assert_eq!(preview_level(25, 100), 1.);
    assert_eq!(preview_level(75, 100), 0.);
}

#[test]
fn saved_led_selection_warns_only_for_a_different_map_or_unverified_frames() {
    let target = Output::Product(0x026c);
    let zones = [(target, vec![(5, "Backlight")])].into();
    let mut e = Editor::default();
    e.draft.layers[0].target = Some(target);
    e.draft.layers[0].pixels = Some(Selection {
        layout: 1,
        cells: layout::find(0x026c, 1).unwrap().all(),
    });
    let original = e.draft.clone();
    let ctx = Context::default();
    for (edition, live, warning) in [
        (1, true, None),
        (5, true, None),
        (6, true, Some("UK (6)")),
        (1, false, Some("individual LED control")),
        (5, false, Some("individual LED control")),
    ] {
        let maps = [(
            target,
            StudioMap {
                id: Some(edition),
                frames: if live {
                    Ok(())
                } else {
                    Err(FrameIssue::NoCustomFrame)
                },
                ports: None,
            },
        )]
        .into();
        let mut draw = |events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480., 900.))),
                events,
                ..Default::default()
            };
            crate::ui::offscreen_frame(&ctx, input, |ui| e.canvas(ui, &zones, &maps, None))
        };
        let out = draw(vec![]);
        let notice = out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text().contains("Preview only") => Some(t.galley.text()),
            _ => None,
        });
        assert_eq!(notice.is_some(), warning.is_some(), "{edition} {live}");
        if let Some(text) = warning {
            assert!(notice.unwrap().contains(text));
        }
        if !live {
            let p = label(&out, "Check lighting again");
            draw(vec![
                Event::PointerMoved(p),
                pointer(p, true, Modifiers::NONE),
            ]);
            draw(vec![pointer(p, false, Modifiers::NONE)]);
        }
        assert_eq!(e.canvas.retry_lighting.take(), (!live).then_some(0x026c));
        assert_eq!(e.draft, original);
    }
}

#[test]
fn a_new_scene_explains_a_zone_only_connection_and_can_preview_individual_keys() {
    let target = Output::Product(0x0228);
    let zones = [(target, vec![(5, "Backlight")])].into();
    let issue = FrameIssue::NoCustomFrame;
    let maps = [(
        target,
        StudioMap {
            id: Some(1),
            frames: Err(issue),
            ports: None,
        },
    )]
    .into();
    let ctx = Context::default();
    let mut e = Editor::default();
    let draw = |e: &mut Editor, events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1030., 1200.))),
            events,
            ..Default::default()
        };
        crate::ui::offscreen_frame(&ctx, input, |ui| e.canvas(ui, &zones, &maps, None))
    };
    let click = |e: &mut Editor, p| {
        draw(
            e,
            vec![Event::PointerMoved(p), pointer(p, true, Modifiers::NONE)],
        );
        draw(e, vec![pointer(p, false, Modifiers::NONE)]);
    };
    draw(&mut e, vec![]);
    let out = draw(&mut e, vec![]);
    label(&out, &frame_issue(issue));
    label(&out, "Check lighting again");
    let before = e.draft.clone();
    let chosen = |e: &mut Editor, p| {
        click(e, p);
        assert_eq!(e.draft, before);
        let mut l = e.draft.layers[0].clone();
        e.canvas.picks.as_ref().unwrap().apply(&mut l);
        l
    };
    // Without single lights the only zone is the whole keyboard.
    let l = chosen(&mut e, label(&out, "W"));
    assert_eq!(l.target, Some(target));
    assert!(l.mask.is_empty() && l.pixels.is_none());
    click(&mut e, label(&out, "Offline preview"));
    let preview = draw(&mut e, vec![]);
    label(
        &preview,
        "Preview only. Could not verify individual LED control.",
    );
    let layer = chosen(&mut e, label(&preview, "W"));
    assert_eq!(e.canvas.retry_lighting, None);
    assert_eq!(layer.target, Some(target));
    let selection = layer.pixels.as_ref().unwrap();
    assert_eq!(selection.layout, 1);
    let key = layout::find(0x0228, 1)
        .unwrap()
        .visible()
        .find(|c| c.key == Some(26))
        .unwrap();
    assert_eq!(selection.cells, [key.id].into());
}

#[test]
fn select_toggle_paint_undo_and_bucket_follow_rendered_keys() {
    let ctx = Context::default();
    let mut e = keyboard();
    let plain = Modifiers::NONE;
    run(&ctx, &mut e, vec![], plain);
    let f = run(&ctx, &mut e, vec![], plain);
    let (w, a, d) = (label(&f, "W"), label(&f, "A"), label(&f, "D"));
    let before = e.draft.clone();
    click(&ctx, &mut e, w, plain);
    assert_eq!(picked(&e), [26]);
    click(&ctx, &mut e, a, Modifiers::COMMAND);
    assert_eq!(picked(&e), [26, 4]);
    click(&ctx, &mut e, a, Modifiers::COMMAND);
    assert_eq!(picked(&e), [26]);
    assert_eq!(e.draft, before);
    press(&ctx, &mut e, "Only here");
    assert_eq!(selected(&e), [26]);
    run(&ctx, &mut e, vec![key(Key::P, plain)], plain);
    assert_eq!(e.canvas.tool, Tool::Pen);
    run(
        &ctx,
        &mut e,
        vec![Event::PointerMoved(a), pointer(a, true, plain)],
        plain,
    );
    run(&ctx, &mut e, vec![Event::PointerMoved(d)], plain);
    run(&ctx, &mut e, vec![pointer(d, false, plain)], plain);
    assert_eq!(selected(&e), [26, 4, 22, 7]);
    run(
        &ctx,
        &mut e,
        vec![key(Key::Z, Modifiers::COMMAND)],
        Modifiers::COMMAND,
    );
    assert_eq!(selected(&e), [26]);
    run(&ctx, &mut e, vec![key(Key::B, plain)], plain);
    assert_eq!(e.canvas.tool, Tool::Bucket);
    click(&ctx, &mut e, d, plain);
    assert_eq!(selected(&e), [26, 4, 22, 7]);
}
#[test]
fn selecting_changes_no_effect_until_a_button_or_a_new_effect_uses_it() {
    let ctx = Context::default();
    let mut e = keyboard();
    let plain = Modifiers::NONE;
    run(&ctx, &mut e, vec![], plain);
    let f = run(&ctx, &mut e, vec![], plain);
    let (w, a) = (label(&f, "W"), label(&f, "A"));
    let before = e.draft.clone();
    for name in ["All", "Invert"] {
        press(&ctx, &mut e, "Select group");
        press(&ctx, &mut e, name);
        assert_eq!(e.draft, before, "{name}");
    }
    assert!(e.canvas.picks.is_none(), "nothing is left after Invert");
    click(&ctx, &mut e, w, plain);
    press(&ctx, &mut e, "Only here");
    assert_eq!(selected(&e), [26]);
    click(&ctx, &mut e, a, plain);
    assert_eq!(selected(&e), [26]);
    press(&ctx, &mut e, "Add here");
    assert_eq!(selected(&e), [26, 4]);
    // Delete turns the effect off there and never removes the layer too.
    e.draft.layers.push(Layer::new(Kind::Static, 4000));
    for _ in 0..3 {
        run(&ctx, &mut e, vec![key(Key::Delete, plain)], plain);
        assert_eq!(selected(&e), [26]);
        assert_eq!(e.draft.layers.len(), 2);
    }
    // A new effect lands on the selection.
    press(&ctx, &mut e, "Wave");
    assert_eq!(e.draft.layers.len(), 3);
    assert_eq!(e.draft.layers[e.selected].kind, Kind::Wave);
    assert_eq!(selected(&e), [4]);
    run(&ctx, &mut e, vec![key(Key::Escape, plain)], plain);
    assert!(e.canvas.picks.is_none());
    e.draft.validate().unwrap();
}
#[test]
fn effects_can_be_dragged_to_the_selection_the_device_or_a_layer() {
    let ctx = Context::default();
    let mut e = keyboard();
    let plain = Modifiers::NONE;
    run(&ctx, &mut e, vec![], plain);
    let f = run(&ctx, &mut e, vec![], plain);
    let (w, a) = (label(&f, "W"), label(&f, "A"));
    let drag = |e: &mut Editor, name: &str, to: Pos2| {
        let f = run(&ctx, e, vec![], plain);
        let from = label(&f, name);
        run(
            &ctx,
            e,
            vec![Event::PointerMoved(from), pointer(from, true, plain)],
            plain,
        );
        run(
            &ctx,
            e,
            vec![Event::PointerMoved(from.lerp(to, 0.5))],
            plain,
        );
        run(&ctx, e, vec![Event::PointerMoved(to)], plain);
        run(&ctx, e, vec![pointer(to, false, plain)], plain);
    };
    click(&ctx, &mut e, w, plain);
    drag(&mut e, "Wave", w);
    assert_eq!(e.draft.layers.len(), 2);
    assert_eq!(e.draft.layers[0].kind, Kind::Wave);
    assert_eq!(selected(&e), [26]);
    // Outside the selection it covers the whole device.
    drag(&mut e, "Fire", a);
    let layer = &e.draft.layers[0];
    assert_eq!(layer.kind, Kind::Fire);
    assert_eq!(layer.target, Some(Output::Product(619)));
    assert!(layer.pixels.is_none() && !layer.selection_cleared());
    assert_eq!(picked(&e), [26], "the selection stays");
    // On a layer it takes that place in the list.
    let f = run(&ctx, &mut e, vec![], plain);
    let row = label(&f, "Gradient") + vec2(0., 6.);
    drag(&mut e, "Static", row);
    let kinds: Vec<_> = e.draft.layers.iter().map(|l| l.kind).collect();
    assert_eq!(
        kinds,
        [Kind::Fire, Kind::Wave, Kind::Gradient, Kind::Static]
    );
    assert_eq!(e.selected, 3);
    // Letting go beside every target adds nothing.
    drag(&mut e, "Starlight", pos2(1025., 1195.));
    assert_eq!(e.draft.layers.len(), 4);
    e.draft.validate().unwrap();
}
#[test]
fn a_change_on_one_device_keeps_the_effect_on_the_others() {
    let (keys, mouse) = (Output::Product(619), Output::Product(0x005c));
    let zones = Zones::from([
        (keys, vec![(5, "Backlight")]),
        (mouse, vec![(0, "All zones")]),
    ]);
    let maps = Maps::from([(
        keys,
        StudioMap {
            id: Some(1),
            frames: Ok(()),
            ports: None,
        },
    )]);
    let mut e = Editor::default();
    let plain = Modifiers::NONE;
    let before = e.draft.clone();
    e.aim_device(keys, plain, &zones, &maps);
    assert_eq!(e.canvas.picked_device(), Some(keys));
    e.aim(
        keys,
        Some(layout::find(619, 1).unwrap().visible().next().unwrap().id),
        Op::Set,
        &zones,
        &maps,
    );
    assert_eq!(e.draft, before, "selecting is not an edit");
    let count = layout::find(619, 1).unwrap().all().len();
    e.turn_off_here(&zones, &maps);
    // It stays one effect.
    assert_eq!(e.draft.layers.len(), 1);
    e.draft.validate().unwrap();
    let here = e.draft.layers[0].on(keys).unwrap().into_owned();
    assert_eq!(here.pixels.as_ref().unwrap().cells.len(), count - 1);
    let there = e.draft.layers[0].on(mouse).unwrap().into_owned();
    assert!(there.contains(0) && there.pixels.is_none());
    // Adding another device leaves this one alone.
    e.draft.layers[0] = here.clone();
    e.aim_device(mouse, plain, &zones, &maps);
    e.add_here(&zones, &maps);
    assert_eq!(e.draft.layers.len(), 1);
    assert_eq!(*e.draft.layers[0].on(keys).unwrap(), here);
    assert!(e.draft.layers[0].on(mouse).is_some());
    e.draft.validate().unwrap();
    // Painting on one device leaves the other one alone too.
    let board = e.board_at(keys, &zones, &maps).unwrap();
    let mut layer = e.draft.layers[0].clone();
    let one = Set::from([*here.pixels.as_ref().unwrap().cells.first().unwrap()]);
    let other = layer.parts[&mouse].clone();
    board.set(&mut layer, one.clone());
    assert_eq!(board.selection(&layer), one);
    assert_eq!(layer.parts[&mouse], other);
    for cells in [Set::new(), Set::new(), one.clone()] {
        board.set(&mut layer, cells);
        assert!(layer.on(mouse).is_some() && !layer.selection_cleared());
    }
    assert_eq!(layer.parts.len(), 2);
    assert_eq!(board.selection(&layer), one);
    // Turning it off on the whole device leaves only the other one.
    e.draft = before;
    e.turn_off_here(&zones, &maps);
    let targets: Vec<_> = e.draft.layers.iter().map(|l| l.target).collect();
    assert_eq!(targets, [Some(keys)]);
    e.draft.validate().unwrap();
}
#[test]
fn tools_and_clear_change_an_effect_on_everything_only_on_the_device_in_view() {
    let ctx = Context::default();
    let (keys, mouse) = (Output::Product(619), Output::Product(0x005c));
    let zones = Zones::from([
        (keys, vec![(5, "Backlight")]),
        (mouse, vec![(0, "All zones")]),
    ]);
    let maps = Maps::new();
    let everywhere = Editor::default().draft.layers[0].clone();
    assert!(everywhere.targets().next().is_none());
    let start = |tool| {
        let mut e = Editor::default();
        e.canvas.focus_target(keys);
        e.canvas.tool = tool;
        e
    };
    let frame = |e: &mut Editor, events| {
        crate::ui::offscreen_frame(
            &ctx,
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(700., 700.))),
                events,
                ..Default::default()
            },
            |ui| e.canvas(ui, &zones, &maps, None),
        )
    };
    let there = |e: &Editor| {
        e.draft.validate().unwrap();
        let l = &e.draft.layers[0];
        let l = l.on(mouse).expect("the other device keeps the effect");
        l.enabled() && l.contains(0)
    };
    let m = Modifiers::NONE;
    for tool in [Tool::Pen, Tool::Bucket, Tool::Clear] {
        let mut e = start(tool);
        frame(&mut e, vec![]);
        let shown = frame(&mut e, vec![]);
        let at = label(&shown, "W");
        frame(&mut e, vec![Event::PointerMoved(at), pointer(at, true, m)]);
        frame(&mut e, vec![pointer(at, false, m)]);
        assert_ne!(e.draft.layers[0], everywhere);
        assert!(there(&e));
    }
    // Clear in the menu, without selected lights.
    let mut e = start(Tool::Select);
    let board = e.board_at(keys, &zones, &maps).unwrap();
    e.canvas
        .apply_action(CanvasAction::Clear, &mut e.draft, 0, &board, &zones);
    assert!(e.draft.layers[0].on(keys).is_none());
    assert!(there(&e));
}
#[test]
fn an_effect_dropped_on_a_card_lights_that_device_and_beside_them_all_devices() {
    let ctx = Context::default();
    let (keys, mouse) = (Output::Product(0x226), Output::Product(0x005c));
    let zones = Zones::from([
        (keys, vec![(5, "Backlight")]),
        (mouse, vec![(0, "All zones")]),
    ]);
    let maps = Maps::new();
    let mut e = Editor::default();
    let frame = |e: &mut Editor, events| {
        crate::ui::offscreen_frame(
            &ctx,
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(700., 700.))),
                events,
                ..Default::default()
            },
            |ui| e.canvas(ui, &zones, &maps, None),
        )
    };
    let m = Modifiers::NONE;
    let shown = frame(&mut e, vec![]);
    let card = label(&shown, output_name(keys));
    for (to, target) in [(card, Some(keys)), (pos2(350., 60.), None)] {
        // The first layer covers every device, so all of them are shown.
        let count = e.draft.layers.len();
        e.selected = count - 1;
        let from = pos2(690., 690.);
        frame(
            &mut e,
            vec![Event::PointerMoved(from), pointer(from, true, m)],
        );
        eframe::egui::DragAndDrop::set_payload(&ctx, Kind::Wave);
        frame(&mut e, vec![Event::PointerMoved(to)]);
        frame(&mut e, vec![pointer(to, false, m)]);
        assert_eq!(e.draft.layers.len(), count + 1);
        assert_eq!(e.draft.layers[0].kind, Kind::Wave);
        assert_eq!(e.draft.layers[0].target, target);
    }
}
#[test]
fn reactive_can_be_added_previewed_and_edited_without_opening_the_keyboard() {
    let ctx = Context::default();
    let mut e = keyboard();
    let m = Modifiers::NONE;
    run(&ctx, &mut e, vec![], m);
    let frame = run(&ctx, &mut e, vec![], m);
    click(&ctx, &mut e, label(&frame, "Reactive"), m);
    assert_eq!(e.draft.layers[e.selected].kind, Kind::Reactive);
    let frame = run(&ctx, &mut e, vec![], m);
    let w = label(&frame, "W");
    let before = e.draft.clone();
    run(&ctx, &mut e, vec![Event::PointerMoved(w)], m);
    let (target, cell, _, _) = e.canvas.pulse.unwrap();
    assert_eq!(target, Output::Product(619));
    assert!(
        layout::find(619, 1)
            .unwrap()
            .visible()
            .any(|c| c.id == cell && c.key == Some(26))
    );
    assert_eq!(e.draft, before);
    click(&ctx, &mut e, w, m);
    press(&ctx, &mut e, "Only here");
    assert_eq!(selected(&e), [26]);
    let frame = run(&ctx, &mut e, vec![], m);
    click(&ctx, &mut e, label(&frame, "Fast"), m);
    assert_eq!(e.draft.layers[e.selected].motion.period, Some(500));
    let frame = run(&ctx, &mut e, vec![], m);
    click(&ctx, &mut e, label(&frame, "Everything"), m);
    assert!(e.draft.layers[e.selected].pixels.is_none());
    let frame = run(&ctx, &mut e, vec![], m);
    click(&ctx, &mut e, label(&frame, "Random color"), m);
    assert!(e.draft.layers[e.selected].motion.random_color);
    e.draft.validate().unwrap();
}
#[test]
fn invalid_maps_and_visual_ids_do_not_reach_hardware() {
    let mut d = keyboard().draft;
    let l = &mut d.layers[0];
    l.pixels = Some(Selection {
        layout: 1,
        cells: [u16::MAX].into(),
    });
    assert!(d.validate().is_err());
    d.layers[0].pixels.as_mut().unwrap().cells = layout::find(619, 1).unwrap().all();
    d.validate().unwrap();
    let mut next = d.layers[0].clone();
    next.pixels.as_mut().unwrap().layout = 3;
    d.layers.push(next);
    assert!(d.validate().is_err());
    d.layers.pop();
    d.layers[0].target = None;
    assert!(d.validate().is_err());
}
#[test]
fn arrangement_is_scoped_and_survives_saving_a_timeline() {
    let mut d = Timeline::default();
    d.layers[0].kind = Kind::Wave;
    d.positions.insert(Output::Mouse, [0, 0]);
    d.positions.insert(Output::Dock, [230, 0]);
    let round: Timeline = serde_json::from_slice(&serde_json::to_vec(&d).unwrap()).unwrap();
    let color = |out| round.selected(out).sample(750, 1, 0, None, 0.).unwrap();
    assert_ne!(color(Output::Mouse), color(Output::Dock));
    assert_eq!(color(Output::Mouse), color(Output::Product(619)));
}

#[test]
fn gamer_room_default_overview_cards_do_not_overlap() {
    for extent in [220., 420., 800., 1280.] {
        for count in 1..=4 {
            let half = overview_half_extent(extent, count, 145.);
            let spacing = (extent - 2. * half - 12.) / count as f32;
            assert!(spacing >= 2. * half + 5.9);
        }
    }
}

#[test]
fn ambient_palette_entry_requests_the_live_editor_without_adding_a_capture_instruction() {
    let ctx = Context::default();
    let mut e = keyboard();
    let plain = Modifiers::NONE;
    run(&ctx, &mut e, vec![], plain);
    let frame = run(&ctx, &mut e, vec![], plain);
    let before = e.draft.clone();
    assert!(!e.rack.open_ambient);
    click(&ctx, &mut e, label(&frame, tr("Ambient Awareness")), plain);
    assert!(e.rack.open_ambient);
    assert_eq!(e.draft, before);
}

fn connected(target: Output, id: u8, frames: bool) -> Maps {
    Maps::from([(
        target,
        StudioMap {
            id: Some(id),
            frames: if frames {
                Ok(())
            } else {
                Err(FrameIssue::NoCustomFrame)
            },
            ports: None,
        },
    )])
}

#[test]
fn the_canvas_shows_what_the_device_shows_for_every_effect() {
    // A Blade 16, the first Firefly, a Huntsman Elite and a BlackWidow V4
    // Tenkeyless on its receiver take single lights, like a Basilisk V3 Pro,
    // the Hanbo cooler and Nommo speakers. The others only zones.
    for (pid, model, id, frames, ids) in [
        (0x029f, 0x029f, 1, true, &[5][..]),
        (0x0c00, 0x0c00, 0, true, &[5][..]),
        (0x0226, 0x0226, 1, true, &[5][..]),
        (0x02d5, 0x02d7, 1, true, &[5][..]),
        (0x00ab, 0x00aa, 0, true, &[1, 4, 10][..]),
        (0x0f35, 0x0f35, 0, true, &[4, 129, 130][..]),
        (0x055a, 0x055a, 0, true, &[16, 17][..]),
        (0x055c, 0x055c, 0, true, &[16, 17][..]),
        (0x026c, 0x026c, 1, false, &[5][..]),
        (0x02b7, 0x02b7, 1, false, &[5][..]),
    ] {
        let target = Output::Product(model);
        let zones = Zones::from([(target, ids.iter().map(|&id| (id, "Zone")).collect())]);
        let maps = connected(target, id, frames);
        for kind in [
            Kind::Static,
            Kind::Breathing,
            Kind::Spectrum,
            Kind::Gradient,
            Kind::Wave,
            Kind::Wheel,
            Kind::Ripple,
            Kind::Starlight,
            Kind::Fire,
            Kind::Tidal,
        ] {
            let mut e = Editor::default();
            e.draft.layers[0].change(kind);
            assert!(e.draft.matrix_layout().is_none());
            for (angle, ms) in [
                (330, 0),
                (330, 430),
                (330, 1700),
                (0, 430),
                (90, 430),
                (180, 430),
                (270, 430),
            ] {
                e.draft.layers[0].angle = angle;
                let t = e.draft.selected(target);
                let board = e.board_at(target, &zones, &maps).unwrap();
                let shown: BTreeMap<_, _> = board
                    .layout
                    .visible()
                    .map(|c| (c.id, board.color(&t, c, ms, None, None).unwrap()))
                    .collect();
                let played = scenes::simulated_colors(pid, (id, frames), ids, &t, ms).unwrap();
                assert_eq!(shown, played, "{pid:04X} {kind:?} {angle} at {ms} ms");
                let colors: BTreeSet<_> = shown.values().collect();
                if kind == Kind::Wave {
                    // Along the rows or columns, whole lines share a color.
                    let some = (shown.len() / 2).min(8);
                    let many = colors.len() > some;
                    assert!(angle != 330 || many == frames, "{pid:04X} at {ms} ms");
                } else if !kind.varies_by_position() {
                    assert_eq!(colors.len(), 1, "{pid:04X} {kind:?} at {ms} ms");
                }
            }
        }
    }
}

#[test]
fn the_canvas_shows_the_same_moment_as_the_device() {
    use crate::catalog::{scenes::Panel, units::Unit};
    use unsynapsed_engine::simulation::{Blade, with_control_links};
    let ctx = Context::default();
    let mut app = App::workspace(&ctx);
    app.test_auto_apply(false);
    let (pid, target) = (Blade::PID, Output::Product(Blade::PID));
    let unit = Unit::new(pid, b"keyboard", 1);
    let routes = Default::default();
    let blade = Blade::default();
    let probe = || Panel::probe(pid, &routes);
    let panel = with_control_links(vec![blade.link()], probe).unwrap();
    app.hardware.connected = vec![pid];
    app.hardware.arrivals.insert(pid, unit);
    app.studio.test_panel(pid, unit, panel);
    let zones = app.studio_zones();
    let maps = connected(target, 1, true);
    let draft = &mut app.desk.prefs.studio.draft;
    draft.level = 100;
    draft.layers[0].change(Kind::Wave);
    draft.layers[0].angle = 330;

    // The moment the page shows for this device.
    let moment = |app: &mut App| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 740.))),
            ..Default::default()
        };
        crate::ui::offscreen_frame(&ctx, input, |ui| app.studio_editor(ui));
        let e = &app.desk.prefs.studio;
        e.moments.get(&target).copied().unwrap_or(e.position)
    };
    let mut bank = scenes::Bank::default();
    let play = |app: &mut App, bank: &mut scenes::Bank| {
        let program = crate::ui::studio::saved_playback(&app.desk.prefs.studio.draft);
        app.play_studio("Wave".into(), &program, vec![target], [].into(), false);
        let group = app.test_request();
        with_control_links(vec![blade.link()], || {
            bank.start(&group, &routes, &[(pid, unit)].into())
        })
        .unwrap();
        app.test_played(bank.clocks().collect());
    };
    let matches = |app: &mut App, bank: &mut scenes::Bank| {
        let from = moment(app);
        bank.tick().unwrap();
        let mut to = moment(app);
        let e = &app.desk.prefs.studio;
        if to < from {
            to += e.draft.length;
        }
        assert!(to - from < e.draft.length / 2, "too slow to compare");
        let t = e.draft.selected(target);
        let board = e.board_at(target, &zones, &maps).unwrap();
        let cells: Vec<_> = board.layout.visible().collect();
        let sent: Vec<_> = cells.iter().map(|c| blade.color(c.leds[0])).collect();
        (from..=to).any(|ms| {
            let ms = ms % e.draft.length;
            let shown = |c: &Cell| board.color(&t, c, ms, None, None).unwrap();
            cells.iter().zip(&sent).all(|(c, rgb)| shown(c) == *rgb)
        })
    };

    // The canvas moves long before Apply.
    let opened = moment(&mut app);
    std::thread::sleep(Duration::from_millis(1100));
    assert_ne!(moment(&mut app), opened);
    play(&mut app, &mut bank);
    // Its own clock, which began at opening, shows other colors.
    let clocks = std::mem::take(&mut app.studio.clocks);
    assert!(!matches(&mut app, &mut bank));
    app.studio.clocks = clocks;
    assert!(matches(&mut app, &mut bank));
    std::thread::sleep(Duration::from_millis(400));
    assert!(matches(&mut app, &mut bank));

    // Another length and speed only count once they play.
    let draft = &mut app.desk.prefs.studio.draft;
    draft.layers[0].motion.period = Some(2300);
    app.desk.prefs.studio.resize(5200);
    assert!(app.studio_clocks(&app.desk.prefs.studio.draft).is_empty());
    moment(&mut app);
    assert!(app.desk.prefs.studio.moments.is_empty());
    play(&mut app, &mut bank);
    assert!(matches(&mut app, &mut bank));

    // A paused canvas rests, and Apply isn't needed to go on.
    app.desk.prefs.studio.paused = true;
    let rests = moment(&mut app);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(moment(&mut app), rests);
    app.desk.prefs.studio.paused = false;
    assert!(matches(&mut app, &mut bank));
}

#[test]
fn zones_without_an_effect_keep_theirs_in_the_canvas_and_on_the_device() {
    let target = Output::Product(0x0084);
    let zones = Zones::from([(target, vec![(1, "Wheel"), (4, "Logo")])]);
    for frames in [false, true] {
        let maps = connected(target, 0, frames);
        let mut e = Editor::default();
        let l = &mut e.draft.layers[0];
        l.change(Kind::Wave);
        l.target = Some(target);
        l.mask = [4].into();
        let t = e.draft.selected(target);
        let board = e.board_at(target, &zones, &maps).unwrap();
        let played = scenes::simulated_colors(0x0084, (0, frames), &[1, 4], &t, 430).unwrap();
        assert_eq!(played.len(), 1);
        for c in board.layout.visible().filter(|c| c.region == 4) {
            let shown = board.color(&t, c, 430, None, None);
            assert_eq!(shown, played.get(&c.id).copied());
        }
    }
}

#[test]
fn a_wave_on_everything_has_a_color_per_light_in_the_overview_and_offline() {
    let ctx = Context::default();
    let target = Output::Product(0x0226);
    let zones = Zones::from([(target, vec![(5, "Backlight")])]);
    let maps = connected(target, 1, true);
    let mut e = Editor::default();
    e.draft.layers[0].change(Kind::Wave);
    let t = e.draft.clone();
    let painted = |zones: &Zones, maps: &Maps, t: &Timeline| {
        let mut canvas = Canvas::default();
        let frame = crate::ui::offscreen_frame(&ctx, RawInput::default(), |ui| {
            ui.set_width(450.);
            canvas.overview(ui, t, zones, maps, (430, None), &BTreeMap::new());
        });
        let mut colors = Vec::new();
        for s in &frame.shapes {
            match &s.shape {
                Shape::Mesh(m) => colors.extend(m.vertices.iter().map(|v| v.color)),
                Shape::Rect(r) => colors.push(r.fill),
                _ => {}
            }
        }
        colors
    };
    let expected: Vec<_> = scenes::simulated_colors(0x0226, (1, true), &[5], &t, 430)
        .unwrap()
        .into_values()
        .map(|rgb| swatch(rgb).gamma_multiply(t.level as f32 / 100.))
        .collect();
    let here = painted(&zones, &maps, &t);
    assert!(expected.iter().all(|c| here.contains(c)));
    // A design for the same keyboard while it isn't connected.
    let mut design = t.clone();
    design.layers[0].target = Some(target);
    let away = painted(&Zones::new(), &Maps::new(), &design);
    assert!(expected.iter().all(|c| away.contains(c)));
    // Without verified frames the keyboard has one color, here as well.
    let plain = painted(&zones, &connected(target, 1, false), &t);
    assert!(!expected.iter().all(|c| plain.contains(c)));
}

#[test]
fn room_overview_shows_zone_swatches_without_guessing_a_keyboard_layout() {
    let ctx = Context::default();
    let target = Output::Product(0x226);
    let zones = Zones::from([(target, vec![(5, "Backlight")])]);
    let maps = Maps::from([(
        target,
        StudioMap {
            id: None,
            frames: Ok(()),
            ports: None,
        },
    )]);
    let mut canvas = Canvas::default();
    let t = Timeline::default();
    assert!(canvas.overview_map(target, &maps, &t).is_none());
    let selected = t.selected(target);
    let rgb = selected.sample(0, 5, 0, None, 0.).unwrap();
    let expected = swatch(rgb).gamma_multiply(selected.level as f32 / 100.);
    let frame = crate::ui::offscreen_frame(&ctx, RawInput::default(), |ui| {
        ui.set_width(450.);
        canvas.overview(ui, &t, &zones, &maps, (0, None), &BTreeMap::new());
    });
    assert!(
        frame
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Rect(r)
        if r.fill==expected && r.rect.width()>6. && s.clip_rect.contains_rect(r.rect)))
    );
    assert_eq!(t, Timeline::default());
}

#[test]
fn quick_selections_follow_the_single_device_visible_on_the_canvas() {
    let mut editor = keyboard();
    let zones = Zones::from([(Output::Product(619), vec![]), (Output::Mouse, vec![])]);
    let maps = Maps::new();
    assert!(editor.quick_board(&zones, &maps).is_some());
    editor.canvas.tool = Tool::Move;
    assert!(editor.quick_board(&zones, &maps).is_none());
    editor.canvas.tool = Tool::Select;
    editor.canvas.focus_target(Output::Product(619));
    editor.draft.layers[0].target = None;
    let board = editor.quick_board(&zones, &maps).unwrap();
    assert_eq!(board.target, Output::Product(619));
}

#[test]
fn a_device_that_is_not_here_gets_its_own_copy_and_zoom_reaches_every_device() {
    let (here, away) = (Output::Product(619), Output::Product(0x0226));
    let mut e = Editor::default();
    let first = e.draft.layers[0].clone();
    // Without any device, the effect itself moves there.
    e.design_for(away, &Zones::new());
    assert_eq!(e.draft.layers.len(), 1);
    assert_eq!(e.draft.layers[0].target, Some(away));
    e.draft.validate().unwrap();
    // A connected device keeps what it plays.
    e.draft.layers = vec![first.clone()];
    let zones = Zones::from([(here, vec![(5, "Backlight")]), (Output::Mouse, vec![])]);
    e.design_for(away, &zones);
    assert_eq!(e.draft.layers.len(), 2);
    assert_eq!(e.draft.layers[0].target, Some(away));
    assert_eq!(e.draft.layers[1], first);
    // One device in view: Fit shows all of them again.
    e.canvas.focus_target(here);
    assert!(!e.canvas.overview_visible(true));
    e.canvas.fit_all();
    assert!(e.canvas.overview_visible(true));
}

#[test]
fn canvas_tools_have_short_names_and_clear_selection_removes_lights() {
    let ctx = Context::default();
    let mut e = keyboard();
    let plain = Modifiers::NONE;
    run(&ctx, &mut e, vec![], plain);
    let frame = run(&ctx, &mut e, vec![], plain);
    for name in ["Select", "Paint", "Fill", "Arrange", "Add device", "Fit"] {
        let _ = label(&frame, name);
    }
    let w = label(&frame, "W");
    click(&ctx, &mut e, w, plain);
    press(&ctx, &mut e, "Only here");
    assert_eq!(selected(&e), [26]);
    run(&ctx, &mut e, vec![key(Key::C, plain)], plain);
    assert_eq!(e.canvas.tool, Tool::Clear);
    let frame = run(&ctx, &mut e, vec![], plain);
    let w = label(&frame, "W");
    click(&ctx, &mut e, w, plain);
    let layer = &e.draft.layers[e.selected];
    assert!(layer.pixels.is_none());
    assert!(layer.selection_cleared());
    assert!(!layer.contains(0));
    assert!(!layer.contains(5));
    assert_eq!(
        e.draft.validate().unwrap_err().to_string(),
        "Select one or more lights on the device map."
    );
    // The existing Selector shortcut still works.
    run(&ctx, &mut e, vec![key(Key::S, plain)], plain);
    assert_eq!(e.canvas.tool, Tool::Select);
}

#[test]
fn the_lighting_menu_lists_the_canvas_shortcuts() {
    let ctx = Context::default();
    let mut e = keyboard();
    let plain = Modifiers::NONE;
    run(&ctx, &mut e, vec![], plain);
    let frame = run(&ctx, &mut e, vec![], plain);
    click(&ctx, &mut e, label(&frame, "☰"), plain);
    press(&ctx, &mut e, "Canvas shortcuts");
    run(&ctx, &mut e, vec![], plain);
    let frame = run(&ctx, &mut e, vec![], plain);
    for row in SHORTCUTS {
        let _ = label(&frame, &shortcut_label(row));
    }
}

#[test]
fn right_click_canvas_opens_synapse_menu_and_move_mode_exits_on_escape() {
    let ctx = Context::default();
    let mut e = keyboard();
    let plain = Modifiers::NONE;
    let frame = run(&ctx, &mut e, vec![], plain);
    let w = label(&frame, "W");
    right_click(&ctx, &mut e, w);
    let frame = run(&ctx, &mut e, vec![], plain);
    for name in [
        "Copy Selected Effect",
        "Paste",
        "Arrange",
        "Reset to Default",
        "Clear Selection",
        "Refresh",
    ] {
        let _ = label(&frame, name);
    }
    let item = label_last(&frame, "Arrange");
    click(&ctx, &mut e, item, plain);
    assert_eq!(e.canvas.tool, Tool::Move);
    run(&ctx, &mut e, vec![key(Key::Escape, plain)], plain);
    assert_eq!(e.canvas.tool, Tool::Select);
}

#[test]
fn context_menu_actions_copy_paste_reset_clear_and_refresh() {
    let ctx = Context::default();
    let mut e = keyboard();

    e.draft.layers[0].kind = Kind::Wave;
    menu_action(&ctx, &mut e, "Copy Selected Effect");
    assert_eq!(e.canvas.clipboard.len(), 1);
    assert_eq!(e.canvas.clipboard[0].kind, Kind::Wave);
    assert_eq!(e.canvas.notice, "Copied effect");

    e.draft.layers[0].kind = Kind::Static;
    menu_action(&ctx, &mut e, "Paste");
    assert_eq!(e.draft.layers[0].kind, Kind::Wave);
    assert_eq!(e.draft.layers[0].target, Some(Output::Product(619)));
    assert_eq!(e.canvas.notice, "Pasted onto selection");

    e.draft.layers[0].opacity = 40;
    e.draft.layers[0].angle = 30;
    e.draft.layers[0].motion.period = Some(500);
    menu_action(&ctx, &mut e, "Reset to Default");
    assert_eq!(e.draft.layers[0].opacity, 100);
    assert_eq!(e.draft.layers[0].angle, 0);
    assert_eq!(e.draft.layers[0].motion.period, None);
    assert_eq!(e.canvas.notice, "Reset effect");

    menu_action(&ctx, &mut e, "Clear Selection");
    let layer = &e.draft.layers[e.selected];
    assert!(layer.pixels.is_none());
    assert!(layer.selection_cleared());
    assert!(!layer.contains(0));
    menu_action(&ctx, &mut e, "Paste");
    assert!(e.draft.layers[e.selected].selection_cleared());
    e.draft.layers[e.selected].select_all();
    e.draft.validate().unwrap();

    menu_action(&ctx, &mut e, "Refresh");
    assert_eq!(e.canvas.retry_lighting, Some(619));
}

#[test]
fn right_click_menu_does_not_swallow_drag_select_or_paint_strokes() {
    let ctx = Context::default();
    let mut e = keyboard();
    let plain = Modifiers::NONE;
    run(&ctx, &mut e, vec![], plain);
    let frame = run(&ctx, &mut e, vec![], plain);
    let (w, a, d) = (label(&frame, "W"), label(&frame, "A"), label(&frame, "D"));
    let before = e.draft.clone();
    right_click(&ctx, &mut e, w);
    assert_eq!(e.draft, before);
    run(&ctx, &mut e, vec![key(Key::Escape, plain)], plain);
    run(&ctx, &mut e, vec![], plain);
    // Drag-select from W to A still works after the menu closes.
    run(&ctx, &mut e, vec![Event::PointerMoved(w)], plain);
    run(&ctx, &mut e, vec![pointer(w, true, plain)], plain);
    run(&ctx, &mut e, vec![Event::PointerMoved(a)], plain);
    run(&ctx, &mut e, vec![pointer(a, false, plain)], plain);
    assert!(picked(&e).contains(&26));
    assert_eq!(e.draft, before);
    press(&ctx, &mut e, "Only here");
    // A paint stroke from A to D still adds lights.
    run(&ctx, &mut e, vec![key(Key::P, plain)], plain);
    run(&ctx, &mut e, vec![Event::PointerMoved(a)], plain);
    run(&ctx, &mut e, vec![pointer(a, true, plain)], plain);
    run(&ctx, &mut e, vec![Event::PointerMoved(d)], plain);
    run(&ctx, &mut e, vec![pointer(d, false, plain)], plain);
    assert!(selected(&e).contains(&7));
}

#[test]
fn shade_slider_changes_the_active_color_live() {
    let ctx = Context::default();
    let mut e = keyboard();
    let plain = Modifiers::NONE;
    e.draft.layers[0].kind = Kind::Static;
    let base = e.draft.layers[0].gradient(0);
    run(&ctx, &mut e, vec![], plain);
    let frame = run(&ctx, &mut e, vec![], plain);
    let shade = label(&frame, "Shade");
    let pos = pos2(shade.x + 70., shade.y);
    run(
        &ctx,
        &mut e,
        vec![Event::PointerMoved(pos), pointer(pos, true, plain)],
        plain,
    );
    run(&ctx, &mut e, vec![pointer(pos, false, plain)], plain);
    let shaded_color = e.draft.layers[e.selected].gradient(0);
    assert_ne!(shaded_color, base);
    let frame = run(&ctx, &mut e, vec![], plain);
    let shade = label(&frame, "Shade");
    let left = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "Shade" => Some(t.visual_bounding_rect().right()),
            _ => None,
        })
        .unwrap();
    let far_left = pos2(left + 10., shade.y);
    run(
        &ctx,
        &mut e,
        vec![
            Event::PointerMoved(far_left),
            pointer(far_left, true, plain),
        ],
        plain,
    );
    run(&ctx, &mut e, vec![pointer(far_left, false, plain)], plain);
    let darker = e.draft.layers[e.selected].gradient(0);
    assert!(
        darker.iter().zip(shaded_color).all(|(&d, l)| d < l),
        "{darker:?} {shaded_color:?}"
    );
    e.draft.validate().unwrap();
}

#[test]
fn clear_is_distinct_from_a_real_zone_zero_in_the_editor_and_saved_scenes() {
    let target = Output::Product(0x007e);
    let zones = offline_zones(target).unwrap();
    assert_eq!(zones, [(0, "All zones")]);
    let board = Board {
        target,
        id: 0,
        layout: layout::find(0x007e, 0).unwrap(),
        pixels: false,
        zones: zones.clone(),
        detail: Detail::Zones,
    };
    let mut t = Editor::default().draft;
    let l = &mut t.layers[0];
    board.set(l, board.layout.all());
    assert_eq!(l.mask, [0].into());
    assert!(l.contains(0));
    assert_eq!(board.selection(l), board.layout.all());
    let live = l.clone();
    board.set(l, Set::new());
    assert!(board.selection(l).is_empty());
    assert!(!l.contains(0));
    assert!(l.editor_visible());
    // A second, active layer still lets the user play and save this scene.
    t.layers.push(live.clone());
    t.validate().unwrap();
    let mut saved = serde_json::to_value(&t).unwrap();
    assert_eq!(saved["layers"][0]["visible"], false);
    assert!(saved["layers"][1].get("cleared_visibility").is_none());
    let mut loaded: Timeline = serde_json::from_value(saved.clone()).unwrap();
    loaded.validate().unwrap();
    assert_eq!(loaded.layers[1], live);
    let l = &mut loaded.layers[0];
    assert!(board.selection(l).is_empty());
    assert!(!l.enabled());
    board.set(l, board.layout.all());
    assert_eq!(*l, live);
    *l.editor_visible_mut() = false;
    l.clear_selection();
    l.clear_selection();
    l.select_all();
    assert!(!l.enabled());
    // Older readers ignore the new field. They must never illuminate all zones.
    saved["layers"][0]
        .as_object_mut()
        .unwrap()
        .remove("cleared_visibility");
    let old: Timeline = serde_json::from_value(saved).unwrap();
    assert!(!old.layers[0].contains(0));
    assert!(!old.layers[0].contains(5));
    assert!(old.layers[1].contains(0));
}
