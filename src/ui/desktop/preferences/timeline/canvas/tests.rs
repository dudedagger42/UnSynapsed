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
fn board_at<'a>(e: &Editor, target: Output, zones: &'a Zones, maps: &'a Maps) -> Board<'a> {
    e.canvas.board(&e.draft, target, zones, maps)
}
/// A device that isn't connected.
fn away(target: Output) -> (Zones, Maps, Timeline) {
    let mut t = Timeline::default();
    t.layers[0].target = Some(target);
    (Zones::new(), Maps::new(), t)
}
/// The effect plays on every light of every device.
fn everything(l: &Layer) -> bool {
    !l.selection_cleared()
        && l.targets().next().is_none()
        && l.pixels.is_none()
        && l.mask.is_empty()
}
fn picked(e: &Editor) -> Vec<u8> {
    let map = layout::find(619, 1).unwrap();
    let cells = e.canvas.picks.get(&Output::Product(619));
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
    let zones = Zones::new();
    let board = canvas.board(&draft, target, &zones, &maps);
    assert_eq!(Some(board.layout), layout::find(0x226, 12));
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
        layer.target = Some(target);
        layer.pixels = Some(Selection {
            layout: id,
            cells: map.all(),
        });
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
    let (none, no_maps, drawn) = away(target);
    let board = Canvas::default().board(&drawn, target, &none, &no_maps);
    assert_eq!(Some(board.layout), layout::find(0x0517, 0));
    assert!(!board.pixels && board.zones == zones);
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
    label(&frame, "Offline preview");
    for rgb in [[209, 30, 20], [10, 223, 70], [10, 45, 250]] {
        let lit = swatch(rgb);
        let shown = frame.shapes.iter().any(|s| match &s.shape {
            Shape::Rect(r) => r.fill == lit,
            Shape::Mesh(m) => m.vertices.iter().any(|v| v.color == lit),
            _ => false,
        });
        assert!(shown, "{rgb:?}");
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
    let (none, no_maps, mut drawn) = away(target);
    drawn.layers[0].pixels = Some(Selection {
        layout: 12,
        cells: map.all(),
    });
    let board = Canvas::default().board(&drawn, target, &none, &no_maps);
    let mut audio = Layer::new(Kind::Audio, editor.draft.length);
    audio.motion.palette = true;
    audio.stops = [(0, [0; 3]), (1000, [130, 40, 255])].into();
    let one = [(target, [cell.id].into())].into();
    assign(&mut audio, &one, std::slice::from_ref(&board));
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
    let (none, no_maps, drawn) = away(zone);
    let board = Canvas::default().board(&drawn, zone, &none, &no_maps);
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
        // One line below the device, and the reason in the corner.
        let notices = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text().contains("Preview only") => Some(t.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(notices.is_empty(), warning.is_none(), "{edition} {live}");
        if let Some(text) = warning {
            assert!(notices.iter().any(|n| n.contains(text)), "{notices:?}");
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
        l.copy_selection(e.canvas.cover().unwrap());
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
    assert!(e.canvas.picks.is_empty(), "nothing is left after Invert");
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
    assert!(e.canvas.picks.is_empty());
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
    assert!(e.canvas.picked_devices().eq([keys]));
    let boards = e.boards(&zones, &maps);
    let all = layout::find(619, 1).unwrap().all();
    let one = Picks::from([(keys, [*all.first().unwrap()].into())]);
    e.canvas.select(one.clone(), &boards);
    assert_eq!(e.draft, before, "selecting is not an edit");
    relight(&mut e.draft.layers[0], Op::Remove, &one, &boards);
    // It stays one effect.
    assert_eq!(e.draft.layers.len(), 1);
    e.draft.validate().unwrap();
    let here = e.draft.layers[0].on(keys).unwrap().into_owned();
    assert_eq!(here.pixels.as_ref().unwrap().cells.len(), all.len() - 1);
    let there = e.draft.layers[0].on(mouse).unwrap().into_owned();
    assert!(there.contains(0) && there.pixels.is_none());
    // Adding another device leaves this one alone.
    e.draft.layers[0] = here.clone();
    let others = boards.iter().filter(|b| b.target == mouse);
    let other: Picks = others.map(|b| (mouse, b.layout.all())).collect();
    relight(&mut e.draft.layers[0], Op::Add, &other, &boards);
    assert_eq!(e.draft.layers.len(), 1);
    assert_eq!(*e.draft.layers[0].on(keys).unwrap(), here);
    assert!(e.draft.layers[0].on(mouse).is_some());
    e.draft.validate().unwrap();
    // Turning it off on the whole device leaves only the other one.
    e.draft = before;
    let whole = Picks::from([(keys, all)]);
    relight(&mut e.draft.layers[0], Op::Remove, &whole, &boards);
    assert_eq!(e.draft.layers[0].target, Some(mouse));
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
    let boards = e.boards(&zones, &maps);
    e.canvas
        .apply_action(CanvasAction::Clear, &mut e.draft, 0, Some(keys), &boards);
    assert!(e.draft.layers[0].on(keys).is_none());
    assert!(there(&e));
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
                let board = board_at(&e, target, &zones, &maps);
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
        let board = board_at(e, target, &zones, &maps);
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
        let board = board_at(&e, target, &zones, &maps);
        let played = scenes::simulated_colors(0x0084, (0, frames), &[1, 4], &t, 430).unwrap();
        assert_eq!(played.len(), 1);
        for c in board.layout.visible().filter(|c| c.region == 4) {
            let shown = board.color(&t, c, 430, None, None);
            assert_eq!(shown, played.get(&c.id).copied());
        }
    }
}

#[test]
fn a_keyboard_with_an_unknown_layout_can_be_named_and_zones_need_no_drawing() {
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
    let mut e = Editor::default();
    let t = e.draft.clone();
    let board = board_at(&e, target, &zones, &maps);
    assert!(board.live.is_none() && board.available.len() > 1);
    let frame = crate::ui::offscreen_frame(&ctx, RawInput::default(), |ui| {
        ui.set_width(450.);
        e.canvas(ui, &zones, &maps, None);
    });
    // The user can say which one it is.
    label(&frame, "Offline preview");
    label(&frame, &layout_name(board.id));
    assert_eq!(e.draft, t);
    // Without any drawing, each zone still gets a light.
    let unknown = Output::Product(0xffff);
    let zones = Zones::from([(unknown, vec![(1, "Wheel"), (4, "Logo")])]);
    let board = board_at(&e, unknown, &zones, &maps);
    let regions: Vec<_> = board.layout.visible().map(|c| c.region).collect();
    assert_eq!(regions, [1, 4]);
    assert!(!board.pixels && board.ready);
}

#[test]
fn a_wave_on_everything_has_a_color_per_light_here_and_offline() {
    let target = Output::Product(0x0226);
    let zones = Zones::from([(target, vec![(5, "Backlight")])]);
    let (none, no_maps) = (Zones::new(), Maps::new());
    let maps = connected(target, 1, true);
    let mut e = Editor::default();
    e.draft.layers[0].change(Kind::Wave);
    let t = e.draft.selected(target);
    let expected = scenes::simulated_colors(0x0226, (1, true), &[5], &t, 430).unwrap();
    let shown = |board: Board<'_>| -> BTreeMap<_, _> {
        let lights = board.layout.visible();
        lights
            .map(|c| (c.id, board.color(&t, c, 430, None, None).unwrap()))
            .collect()
    };
    assert_eq!(shown(board_at(&e, target, &zones, &maps)), expected);
    // A design for the same keyboard while it isn't connected.
    assert_eq!(shown(board_at(&e, target, &none, &no_maps)), expected);
    // Without verified frames the keyboard has one color, here as well.
    let plain = shown(board_at(&e, target, &zones, &connected(target, 1, false)));
    assert_eq!(plain.values().collect::<BTreeSet<_>>().len(), 1);
}

#[test]
fn a_device_that_is_not_here_gets_its_own_copy_and_a_place_on_the_desk() {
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
    let maps = Maps::new();
    let boards = e.boards(&zones, &maps);
    assert_eq!(boards.len(), 3);
    for (i, a) in boards.iter().enumerate() {
        assert_eq!(a.away, a.target == away);
        assert!(boards[i + 1..].iter().all(|b| !body(a).intersects(body(b))));
    }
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
    assert_eq!(e.canvas.tool, Tool::Arrange);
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
    let (none, no_maps, drawn) = away(target);
    let board = Canvas::default().board(&drawn, target, &none, &no_maps);
    let set = |l: &mut Layer, cells| {
        assign(l, &[(target, cells)].into(), std::slice::from_ref(&board));
    };
    let mut t = Editor::default().draft;
    let l = &mut t.layers[0];
    set(l, board.layout.all());
    assert!(l.contains(0));
    assert_eq!(board.selection(l), board.layout.all());
    let live = l.clone();
    set(l, Set::new());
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
    set(l, board.layout.all());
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
#[test]
fn lights_on_two_devices_are_one_effect_in_its_simplest_form() {
    let (a, b) = (Output::Product(619), Output::Product(550));
    let zones: Zones = [(a, vec![(5, "Backlight")]), (b, vec![(5, "Backlight")])].into();
    let mut maps = connected(a, 1, true);
    maps.extend(connected(b, 1, true));
    let mut e = Editor::default();
    let boards = e.boards(&zones, &maps);
    assert_eq!(boards.len(), 2);
    let first = |i: usize| {
        let cells = boards[i].layout.visible().take(3).map(|c| c.id);
        (boards[i].target, cells.collect::<Set>())
    };
    let picks: Picks = [first(0), first(1)].into();
    let layer = &mut e.draft.layers[0];
    assign(layer, &picks, &boards);
    assert_eq!(layer.parts.len(), 2);
    assert_eq!(covered(layer, &boards), picks);
    // One device goes back to the plain form older builds can read.
    let one: Picks = [first(0)].into();
    assign(layer, &one, &boards);
    assert!(layer.parts.is_empty() && layer.pixels.is_some());
    assert_eq!(layer.target, Some(boards[0].target));
    let all: Picks = boards.iter().map(|b| (b.target, b.layout.all())).collect();
    assign(layer, &all, &boards);
    assert!(everything(layer));
    assert_eq!(covered(layer, &boards), all);
    e.draft.validate().unwrap();
}
#[test]
fn devices_are_arranged_without_overlapping() {
    let sizes = [
        (vec2(888., 400.), false),
        (vec2(130., 224.), false),
        (vec2(966., 420.), true),
        (vec2(420., 330.), false),
    ];
    let at = arrange(&sizes);
    let boxes = sizes
        .iter()
        .zip(at)
        .map(|(&(s, _), c)| Rect::from_center_size(c, s))
        .collect::<Vec<_>>();
    for (i, a) in boxes.iter().enumerate() {
        for b in &boxes[i + 1..] {
            assert!(!a.intersects(*b), "{a:?} {b:?}");
        }
    }
    assert!(boxes[2].bottom() < boxes[0].top(), "the laptop goes behind");
}
/// A keyboard and a mouse, with the desk saved the way the app does it.
struct Rig {
    ctx: Context,
    e: Editor,
    desk: desk::Places,
    saves: usize,
    here: Vec<u16>,
}
const KEYS: Output = Output::Product(619);
const MOUSE: Output = Output::Product(0xaa);
const MAT: Output = Output::Product(0xc00);
impl Rig {
    fn new() -> Self {
        let mut rig = Self {
            ctx: Context::default(),
            e: Editor::fresh(),
            desk: Default::default(),
            saves: 0,
            here: vec![619, 0xaa],
        };
        rig.settle();
        rig
    }
    fn parts(&self) -> (Zones, Maps) {
        let zones = |id| match id {
            0xaa => vec![(1, "Scroll wheel"), (4, "Logo"), (10, "Underglow")],
            _ => vec![(5, "Backlight")],
        };
        let of = |id: &u16| Output::Product(*id);
        let map = |id: &u16| layout::variants(*id).next().map(|v| (of(id), v.0));
        (
            self.here.iter().map(|id| (of(id), zones(*id))).collect(),
            self.here
                .iter()
                .filter_map(map)
                .flat_map(|(target, id)| connected(target, id, true))
                .collect(),
        )
    }
    fn frame(&mut self, events: Vec<Event>, m: Modifiers) -> FullOutput {
        let (zones, maps) = self.parts();
        let input = RawInput {
            events: [Event::ModifiersChanged(m)]
                .into_iter()
                .chain(events)
                .collect(),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 784.))),
            ..Default::default()
        };
        let prefs = Preferences::default();
        let out = crate::ui::offscreen_frame(&self.ctx, input, |ui| {
            let frame = ui.ctx().cumulative_frame_nr();
            self.e.meet_desk(&self.desk.desk, frame, &prefs);
            self.e.draw(ui, &zones, &maps, None);
        });
        let nudging = self.e.canvas.nudging;
        if std::mem::take(&mut self.e.canvas.moved) || nudging {
            self.desk.set(self.e.desk.clone(), nudging);
        }
        self.saves += usize::from(self.desk.take_changes().is_some());
        out
    }
    fn settle(&mut self) -> FullOutput {
        self.frame(vec![], Modifiers::NONE);
        self.frame(vec![], Modifiers::NONE)
    }
    fn press(&mut self, k: Key, m: Modifiers) {
        let up = Event::Key {
            key: k,
            physical_key: Some(k),
            pressed: false,
            repeat: false,
            modifiers: m,
        };
        self.frame(vec![key(k, m)], m);
        self.frame(vec![up], m);
    }
    fn center(&self, t: Output) -> Pos2 {
        let (zones, maps) = self.parts();
        let boards = self.e.boards(&zones, &maps);
        boards.iter().find(|b| b.target == t).unwrap().center
    }
    fn zoom(&self) -> f32 {
        let c = &self.e.canvas;
        if c.zoom > 0. {
            c.zoom
        } else {
            c.fit.unwrap().0
        }
    }
    /// Where the middle of a device is on screen.
    fn spot(&mut self, t: Output) -> Pos2 {
        let f = self.settle();
        let c = &self.e.canvas;
        let middle = c.fit.unwrap().1;
        floor(&f).unwrap().center() + c.pan + (self.center(t) - middle) * self.zoom()
    }
    /// The lower-left corner of the canvas, where no device is.
    fn empty(&mut self) -> Pos2 {
        let f = self.settle();
        floor(&f).unwrap().left_bottom() + vec2(14., -14.)
    }
    /// Hold Alt so that snapping can't change the distance.
    fn drag(&mut self, from: Pos2, by: Vec2, m: Modifiers) {
        self.frame(vec![Event::PointerMoved(from)], m);
        self.frame(vec![pointer(from, true, m)], m);
        for part in [0.5, 1.] {
            self.frame(vec![Event::PointerMoved(from + by * part)], m);
        }
        self.frame(vec![pointer(from + by, false, m)], m);
        self.settle();
    }
}
fn floor(f: &FullOutput) -> Option<Rect> {
    f.shapes.iter().find_map(|s| match &s.shape {
        Shape::Rect(r) if r.fill == FLOOR => Some(r.rect),
        _ => None,
    })
}
fn near(a: Vec2, b: Vec2) -> bool {
    (a - b).length() < 1.5
}
#[test]
fn moving_a_device_changes_neither_the_effect_nor_the_view() {
    let mut r = Rig::new();
    r.press(Key::M, Modifiers::NONE);
    let layer = r.e.draft.layers.clone();
    let (at, other) = (r.spot(MOUSE), r.spot(KEYS));
    let (mouse, keys) = (r.center(MOUSE), r.center(KEYS));
    let by = vec2(-60., -40.);
    r.drag(at, by, Modifiers::ALT);
    assert!(near(r.center(MOUSE) - mouse, by / r.zoom()));
    assert!(near(r.center(KEYS) - keys, Vec2::ZERO));
    assert_eq!(r.e.draft.layers, layer);
    assert_eq!(r.saves, 1);
    // The view stays put after the drop.
    assert!(near(r.spot(KEYS) - other, Vec2::ZERO));
    assert!(near(r.spot(MOUSE) - at, by));
}
#[test]
fn a_mouse_on_a_mat_goes_where_the_mat_goes() {
    let mut r = Rig::new();
    r.here = vec![619, 0xaa, 0xc00];
    r.desk.desk = [(KEYS, [-900, 0]), (MAT, [300, 0]), (MOUSE, [320, 20])].into();
    r.settle();
    r.press(Key::M, Modifiers::NONE);
    let start = r.desk.desk.clone();
    let apart = |r: &Rig| r.center(MOUSE) - r.center(MAT);
    let offset = apart(&r);
    // Hold the mat near its corner, beside the mouse.
    let (zones, maps) = r.parts();
    let boards = r.e.boards(&zones, &maps);
    let size = boards.iter().find(|b| b.target == MAT).unwrap().size();
    drop(boards);
    let corner = size * r.zoom() * 0.4;
    let (hold, keys, steps) = (r.spot(MAT) - corner, r.center(KEYS), r.e.history.len());
    r.drag(hold, vec2(-40., 30.), Modifiers::ALT);
    assert_ne!(r.desk.desk[&MAT], start[&MAT]);
    assert!(near(apart(&r), offset));
    assert!(near(r.center(KEYS) - keys, Vec2::ZERO));
    assert_eq!((r.saves, r.e.history.len()), (1, steps + 1));
    let moved = r.desk.desk.clone();
    r.press(Key::ArrowDown, Modifiers::SHIFT);
    for t in [MAT, MOUSE] {
        assert_eq!(r.desk.desk[&t][1], moved[&t][1] + 10);
    }
    r.press(Key::Z, Modifiers::COMMAND);
    r.press(Key::Z, Modifiers::COMMAND);
    assert_eq!(r.desk.desk, start);
    // The mouse is above the mat, and moves alone.
    let (at, mat) = (r.spot(MOUSE), r.center(MAT));
    r.drag(at, vec2(-15., 0.), Modifiers::ALT);
    assert!(near(r.center(MAT) - mat, Vec2::ZERO));
    assert!(!near(apart(&r), offset));
    // Off the mat, it stays behind.
    r.desk.desk.insert(MOUSE, [300, 900]);
    r.settle();
    let (hold, mouse) = (r.spot(MAT) - size * r.zoom() * 0.4, r.center(MOUSE));
    r.drag(hold, vec2(-20., 10.), Modifiers::ALT);
    assert!(near(r.center(MOUSE) - mouse, Vec2::ZERO));
}
/// The lights of the W and E keys.
fn marks() -> [Set; 2] {
    let map = layout::find(619, 1).unwrap();
    [26, 8].map(|key| {
        let cells = map.visible().filter(|c| c.key == Some(key));
        cells.map(|c| c.id).collect()
    })
}
fn lit_cells(e: &Editor) -> Set {
    e.draft.layers[0].pixels.as_ref().unwrap().cells.clone()
}
#[test]
fn clearing_turns_an_effect_off_only_on_the_selected_lights() {
    let ctx = Context::default();
    let m = Modifiers::NONE;
    let all = layout::find(619, 1).unwrap().all();
    let [w, e_key] = marks();
    for k in [Some(Key::Delete), Some(Key::Backspace), None] {
        let mut e = keyboard();
        e.draft.layers.push(Layer::new(Kind::Static, 4000));
        run(&ctx, &mut e, vec![], m);
        let clear = |e: &mut Editor| match k {
            Some(k) => {
                let mut held = key(k, m);
                let mut up = key(k, m);
                if let Event::Key { repeat, .. } = &mut held {
                    *repeat = true;
                }
                if let Event::Key { pressed, .. } = &mut up {
                    *pressed = false;
                }
                for event in [key(k, m), held, up] {
                    run(&ctx, e, vec![event], m);
                }
            }
            None => {
                let f = run(&ctx, e, vec![], m);
                click(&ctx, e, label(&f, "Clear selection"), m);
            }
        };
        let f = run(&ctx, &mut e, vec![], m);
        click(&ctx, &mut e, label(&f, "W"), m);
        clear(&mut e);
        assert_eq!(lit_cells(&e), all.difference(&w).copied().collect());
        // The lights stay selected, so a second press changes nothing.
        clear(&mut e);
        assert_eq!(picked(&e), [26]);
        assert_eq!(lit_cells(&e), all.difference(&w).copied().collect());
        assert_eq!(e.draft.layers.len(), 2, "the layer stays");
        click(&ctx, &mut e, label(&f, "E"), m);
        clear(&mut e);
        let off: Set = w.union(&e_key).copied().collect();
        assert_eq!(lit_cells(&e), all.difference(&off).copied().collect());
        e.draft.validate().unwrap();
    }
}
#[test]
fn selecting_changes_nothing_until_a_button_uses_the_selection() {
    let ctx = Context::default();
    let m = Modifiers::NONE;
    let [w, e_key] = marks();
    let mut e = keyboard();
    // The upper of two effects is open, as in the report.
    e.draft.layers.push(Layer::new(Kind::Static, 4000));
    let before = e.draft.clone();
    run(&ctx, &mut e, vec![], m);
    let f = run(&ctx, &mut e, vec![], m);
    let (kw, ke) = (label(&f, "W"), label(&f, "E"));
    click(&ctx, &mut e, kw, m);
    click(&ctx, &mut e, ke, Modifiers::SHIFT);
    // Another layer keeps the selection.
    e.selected = 1;
    run(&ctx, &mut e, vec![], m);
    assert_eq!(picked(&e), [26, 8]);
    run(&ctx, &mut e, vec![key(Key::Escape, m)], m);
    assert!(e.canvas.picks.is_empty());
    assert_eq!(e.draft, before);

    e.selected = 0;
    click(&ctx, &mut e, kw, m);
    let f = run(&ctx, &mut e, vec![], m);
    click(&ctx, &mut e, label(&f, "Only here"), m);
    assert_eq!(lit_cells(&e), w);
    click(&ctx, &mut e, ke, m);
    assert_eq!(lit_cells(&e), w);
    click(&ctx, &mut e, label(&f, "Add here"), m);
    assert_eq!(lit_cells(&e), w.union(&e_key).copied().collect());
    // A new effect goes where the lights are selected.
    click(&ctx, &mut e, label(&f, "Fire"), m);
    assert_eq!(e.draft.layers.len(), 3);
    assert_eq!(e.draft.layers[0].kind, Kind::Fire);
    assert_eq!(lit_cells(&e), e_key);
    e.draft.validate().unwrap();
}
#[test]
fn an_effect_can_be_dropped_on_a_device_the_selection_the_desk_or_a_layer() {
    let m = Modifiers::NONE;
    let mut r = Rig::new();
    let first = r.e.draft.layers[0].clone();
    let fire = |r: &mut Rig, to: Pos2| {
        let f = r.settle();
        let title = label(&f, "ADD EFFECT");
        let from = f.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "Fire" => {
                Some(t.visual_bounding_rect().center()).filter(|c| c.y > title.y)
            }
            _ => None,
        });
        let from = from.unwrap();
        r.drag(from, to - from, m);
    };
    let at = r.spot(MOUSE);
    fire(&mut r, at);
    assert_eq!(r.e.draft.layers.len(), 2);
    let top = &r.e.draft.layers[0];
    assert_eq!((top.kind, top.target), (Kind::Fire, Some(MOUSE)));
    assert_eq!(r.e.draft.layers[1], first);
    assert_eq!(r.e.history.len(), 1, "one undo step");
    // On the empty desk it plays everywhere.
    let at_desk = r.empty();
    fire(&mut r, at_desk);
    assert_eq!(r.e.draft.layers.len(), 3);
    assert!(everything(&r.e.draft.layers[0]));
    // On a selected key it takes the selection.
    let f = r.settle();
    let w = label(&f, "W");
    r.drag(w, Vec2::ZERO, m);
    fire(&mut r, w);
    let top = &r.e.draft.layers[0];
    assert_eq!(top.target, Some(KEYS));
    assert_eq!(top.pixels.as_ref().unwrap().cells, marks()[0]);
    r.press(Key::Escape, m);
    // Below the last layer, and between the rows.
    let row = label(&r.settle(), "Wave");
    fire(&mut r, row + vec2(0., 8.));
    assert_eq!(r.e.draft.layers.len(), 5);
    assert_eq!(r.e.draft.layers[3], first);
    assert_eq!((r.e.selected, r.e.draft.layers[4].kind), (4, Kind::Fire));
    assert!(everything(&r.e.draft.layers[4]));
    r.e.draft.validate().unwrap();
    // Escape cancels a drop.
    let from = label(&r.settle(), "Tidal");
    r.frame(vec![Event::PointerMoved(from), pointer(from, true, m)], m);
    r.frame(vec![Event::PointerMoved(at)], m);
    r.frame(vec![key(Key::Escape, m)], m);
    r.frame(vec![pointer(at, false, m)], m);
    assert_eq!(r.e.draft.layers.len(), 5);
}
#[test]
fn a_drag_from_a_light_selects_and_arrange_moves_by_any_part() {
    let mut r = Rig::new();
    let body = label(&r.settle(), "G");
    let before = r.center(KEYS);
    r.drag(body, vec2(50., 30.), Modifiers::NONE);
    assert_eq!(r.center(KEYS), before);
    assert_eq!(r.saves, 0);
    assert!(r.e.canvas.picks.contains_key(&KEYS));
    assert_eq!(r.e.draft.layers, Editor::blank().layers);

    let mut r = Rig::new();
    r.press(Key::M, Modifiers::NONE);
    assert_eq!(r.e.canvas.tool, Tool::Arrange);
    let body = r.spot(KEYS);
    let layers = r.e.draft.layers.clone();
    for zoom in [0.5, 2.] {
        r.e.canvas.zoom = zoom;
        // Keep the keyboard in view.
        r.e.canvas.pan = (r.e.canvas.fit.unwrap().1 - r.center(KEYS)) * zoom;
        let body = r.spot(KEYS);
        let before = r.center(KEYS);
        r.drag(body, vec2(40., 20.), Modifiers::ALT);
        assert!(
            near(r.center(KEYS) - before, vec2(40., 20.) / zoom),
            "{zoom}"
        );
    }
    let saves = r.saves;
    r.e.canvas.reset_view();
    r.settle();
    // A click chooses a device, and the empty desk moves the view.
    r.drag(body, Vec2::ZERO, Modifiers::NONE);
    let pan = r.e.canvas.pan;
    let empty = r.empty();
    r.drag(empty, vec2(30., -10.), Modifiers::NONE);
    assert!(near(r.e.canvas.pan - pan, vec2(30., -10.)));
    assert_eq!(r.saves, saves);
    assert_eq!(r.e.draft.layers, layers);
}
#[test]
fn escape_puts_a_device_back_and_then_leaves_arrange() {
    let mut r = Rig::new();
    r.press(Key::M, Modifiers::NONE);
    let body = r.spot(KEYS);
    let before = r.center(KEYS);
    let m = Modifiers::NONE;
    r.frame(vec![Event::PointerMoved(body)], m);
    r.frame(vec![pointer(body, true, m)], m);
    r.frame(vec![Event::PointerMoved(body + vec2(90., 0.))], m);
    r.frame(vec![key(Key::Escape, m)], m);
    r.frame(vec![Event::PointerMoved(body + vec2(120., 0.))], m);
    r.frame(vec![pointer(body + vec2(120., 0.), false, m)], m);
    assert_eq!(r.center(KEYS), before);
    assert_eq!((r.saves, r.e.canvas.tool), (0, Tool::Arrange));
    r.press(Key::Escape, m);
    assert_eq!(r.e.canvas.tool, Tool::Select);
}
#[test]
fn arrow_keys_move_the_chosen_device_and_save_once() {
    let mut r = Rig::new();
    r.press(Key::M, Modifiers::NONE);
    let body = r.spot(MOUSE);
    r.drag(body, vec2(30., 0.), Modifiers::ALT);
    let (saves, at) = (r.saves, r.desk.desk[&MOUSE]);
    let steps = r.e.history.len();
    r.frame(vec![key(Key::ArrowRight, Modifiers::NONE)], Modifiers::NONE);
    r.frame(vec![key(Key::ArrowRight, Modifiers::NONE)], Modifiers::NONE);
    assert_eq!(r.saves, saves, "still down");
    r.press(Key::ArrowRight, Modifiers::SHIFT);
    assert_eq!(r.desk.desk[&MOUSE], [at[0] + 12, at[1]]);
    assert_eq!(r.saves, saves + 1);
    assert_eq!(r.e.history.len(), steps + 1);
}
#[test]
fn the_desk_outlives_flow_new_lighting_and_undo() {
    let mut r = Rig::new();
    let blank = Preferences::default();
    r.e.canvas.pick(Tool::Arrange);
    let at = r.spot(MOUSE);
    r.drag(at, vec2(70., 50.), Modifiers::ALT);
    let desk = r.desk.desk.clone();
    assert_eq!(desk.len(), 2);
    assert_eq!(
        r.e.draft.positions,
        desk::flow(&desk),
        "the first one flows"
    );
    assert!(!r.e.changed(&blank), "arranging isn't an edit");
    // Undo brings back the desk and the effect in one step.
    r.press(Key::Z, Modifiers::COMMAND);
    assert!(r.desk.desk.is_empty() && r.e.draft.positions.is_empty());
    r.press(Key::Y, Modifiers::COMMAND);
    assert_eq!(r.desk.desk, desk);

    let place = r.center(MOUSE);
    r.e.draft.positions.clear();
    r.settle();
    assert_eq!(r.center(MOUSE), place);
    // Moving with Flow off leaves both Flow and the lighting alone.
    let before = r.e.draft.clone();
    r.e.canvas.pick(Tool::Arrange);
    let at = r.spot(MOUSE);
    r.drag(at, vec2(20., 0.), Modifiers::ALT);
    assert_ne!(r.desk.desk, desk);
    assert_eq!(r.e.draft, before);

    r.e.load("", Editor::blank());
    r.settle();
    assert_eq!(r.e.draft.positions, desk::flow(&r.desk.desk));
    assert!(!r.e.changed(&blank));
    // Lighting from elsewhere keeps its own arrangement until asked.
    let mut own = Editor::blank();
    own.layers[0].change(Kind::Fire);
    own.positions = [(KEYS, [0, 0]), (MOUSE, [0, -400])].into();
    r.e.load("", own.clone());
    r.settle();
    assert_eq!(r.e.draft, own);
    assert!(!r.e.follows_desk());
    // Moving a device then leaves the lighting alone, too.
    r.e.canvas.pick(Tool::Arrange);
    let at = r.spot(MOUSE);
    r.drag(at, vec2(20., 0.), Modifiers::ALT);
    assert_eq!(r.e.draft, own);
    r.e.follow_desk();
    assert!(r.e.follows_desk());
}
#[test]
fn a_move_that_leaves_the_studio_is_saved_or_dropped_never_guessed() {
    let mut r = Rig::new();
    let m = Modifiers::NONE;
    r.press(Key::M, m);
    let body = r.spot(KEYS);
    let before = r.center(KEYS);
    r.frame(vec![Event::PointerMoved(body)], m);
    r.frame(vec![pointer(body, true, m)], m);
    r.frame(vec![Event::PointerMoved(body + vec2(90., 0.))], m);
    // Another page is on screen when the button comes up.
    let away = |r: &Rig, events| {
        let input = RawInput {
            events,
            ..Default::default()
        };
        crate::ui::offscreen_frame(&r.ctx, input, |_| {});
    };
    away(&r, vec![pointer(body, false, m)]);
    away(&r, vec![Event::PointerMoved(body + vec2(200., 0.))]);
    r.settle();
    assert_eq!((r.center(KEYS), r.saves), (before, 0));
    // An arrow key that is still down holds the save only while it's seen.
    r.e.canvas.focus = Some(KEYS);
    r.frame(vec![key(Key::ArrowLeft, m)], m);
    assert_eq!(r.saves, 0);
    assert!(r.desk.take_changes().is_some());
}
#[test]
fn a_desk_arranged_elsewhere_is_followed_and_undo_keeps_it() {
    let mut r = Rig::new();
    r.e.canvas.pick(Tool::Arrange);
    let at = r.spot(MOUSE);
    r.drag(at, vec2(70., 50.), Modifiers::ALT);
    assert_eq!(r.e.history.len(), 1);
    r.e.draft.level = 55;
    r.settle();
    let other: desk::Desk = [(KEYS, [0, 0]), (MOUSE, [900, 100])].into();
    r.desk.desk.clone_from(&other);
    r.settle();
    assert_eq!(r.e.draft.positions, desk::flow(&other));
    assert_eq!(r.e.draft.level, 55);
    r.press(Key::Z, Modifiers::COMMAND);
    r.settle();
    assert_eq!(r.desk.desk, other);
    // Saved lighting keeps what was saved.
    let mut saved = Editor::blank();
    saved.positions = desk::flow(&other);
    r.e.load("Saved", saved.clone());
    r.settle();
    r.desk.desk = [(KEYS, [0, 0]), (MOUSE, [-900, 0])].into();
    r.settle();
    assert_eq!(r.e.draft, saved);
}
#[test]
fn an_unplugged_device_keeps_its_place_and_a_new_one_moves_nothing() {
    let mut r = Rig::new();
    r.e.canvas.pick(Tool::Arrange);
    let at = r.spot(MOUSE);
    r.drag(at, vec2(80., 60.), Modifiers::ALT);
    let (mouse, keys) = (r.center(MOUSE), r.center(KEYS));
    r.here = vec![619];
    r.settle();
    assert_eq!(r.center(KEYS), keys);
    r.here = vec![550, 619, 0xaa];
    r.settle();
    assert_eq!((r.center(MOUSE), r.center(KEYS)), (mouse, keys));
    let (zones, maps) = r.parts();
    let boards = r.e.boards(&zones, &maps);
    let (new, old): (Vec<_>, Vec<_>) = boards
        .iter()
        .partition(|b| b.target == Output::Product(550));
    assert!(old.iter().all(|b| !body(b).intersects(body(new[0]))));
    assert_eq!(r.saves, 1);
}
#[test]
fn shortcuts_wait_for_an_open_menu() {
    let ctx = Context::default();
    let mut e = keyboard();
    e.draft.layers.push(Layer::new(Kind::Static, 4000));
    let m = Modifiers::NONE;
    run(&ctx, &mut e, vec![], m);
    Popup::open_id(&ctx, Id::new("a menu"));
    run(&ctx, &mut e, vec![key(Key::Delete, m)], m);
    assert_eq!(e.draft.layers.len(), 2);
    let release = || Event::Key {
        key: Key::Delete,
        physical_key: Some(Key::Delete),
        pressed: false,
        repeat: false,
        modifiers: m,
    };
    run(&ctx, &mut e, vec![release()], m);
    Popup::close_all(&ctx);
    // Without a selection it deletes the layer.
    run(&ctx, &mut e, vec![key(Key::Delete, m)], m);
    assert_eq!(e.draft.layers.len(), 1);
}
/// Hold a device where it has no light.
fn bare(r: &mut Rig, t: Output) -> Pos2 {
    let middle = r.spot(t);
    let (zones, maps) = r.parts();
    let b = board_at(&r.e, t, &zones, &maps);
    let view = b.view(middle, r.zoom());
    let half = b.size() * r.zoom() * 0.5;
    for x in -9..=9 {
        for y in -9..=9 {
            let at = middle + half * vec2(x as f32, y as f32) * 0.1;
            if b.light_at(at, view).is_none() {
                return at;
            }
        }
    }
    panic!("every part of {t:?} is a light");
}
#[test]
fn a_device_moves_only_in_arrange() {
    let m = Modifiers::NONE;
    let by = vec2(30., 40.);
    for t in [MOUSE, KEYS, MAT] {
        for tool in [Tool::Select, Tool::Pen, Tool::Bucket, Tool::Clear] {
            let mut r = Rig::new();
            r.here = vec![619, 0xaa, 0xc00];
            r.settle();
            r.e.canvas.pick(tool);
            r.e.canvas.focus = Some(t);
            let layers = r.e.draft.layers.clone();
            let places = [MOUSE, KEYS, MAT].map(|t| r.center(t));
            // Beside its lights, and on one of them.
            for at in [bare(&mut r, t), r.spot(t)] {
                r.drag(at, by, m);
            }
            for k in [Key::ArrowRight, Key::ArrowDown] {
                r.press(k, m);
                r.press(k, Modifiers::SHIFT);
            }
            r.settle();
            assert_eq!([MOUSE, KEYS, MAT].map(|t| r.center(t)), places, "{tool:?}");
            assert!(r.saves == 0 && r.desk.desk.is_empty(), "{t:?} {tool:?}");
            assert_eq!(r.e.canvas.pan, Vec2::ZERO);
            assert_eq!(r.e.canvas.tool, tool);
            if tool == Tool::Select {
                assert_eq!(r.e.draft.layers, layers);
                assert!(r.e.history.is_empty());
                // A click beside the lights selects the whole device.
                let at = bare(&mut r, t);
                r.drag(at, Vec2::ZERO, m);
                assert!(r.e.canvas.picked_devices().eq([t]));
                assert_eq!(r.e.canvas.cover().unwrap().target, Some(t));
            }
        }
        let mut r = Rig::new();
        r.here = vec![619, 0xaa, 0xc00];
        r.settle();
        r.press(Key::M, m);
        let (at, before) = (bare(&mut r, t), r.center(t));
        r.drag(at, by, m);
        let went = (r.center(t) - before) * r.zoom();
        // Without Alt it can snap to a neighbor.
        assert!((went - by).length() < 16., "{t:?} {went:?}");
        assert_eq!((r.saves, r.e.history.len()), (1, 1), "{t:?}");
    }
}
/// Every tool stays readable, whatever the language and the room for it.
#[test]
fn the_canvas_tools_are_never_cut_off_or_covered() {
    use crate::i18n::Language;
    let previous = Language::current();
    let mut problems = Vec::new();
    for &language in Language::ALL {
        language.activate();
        let ctx = Context::default();
        crate::ui::style::configure(&ctx);
        crate::ui::configure_fonts(&ctx);
        for width in (300..=900).step_by(15) {
            for said in ["", "Copied effect"] {
                let mut canvas = Canvas {
                    notice: said.into(),
                    ..Default::default()
                };
                let area = Rect::from_min_size(Pos2::ZERO, vec2(width as f32, 200.));
                let input = || RawInput {
                    screen_rect: Some(area),
                    ..Default::default()
                };
                let mut frame = FullOutput::default();
                for _ in 0..2 {
                    frame = crate::ui::offscreen_frame(&ctx, input(), |ui| {
                        let mut ui = child(ui, area, "tools");
                        look::soften(&mut ui);
                        canvas.tools(&mut ui, &[], &Zones::new());
                    });
                }
                let texts = frame.shapes.iter().filter_map(|s| match &s.shape {
                    Shape::Text(t) => Some((t, t.visual_bounding_rect(), s.clip_rect)),
                    _ => None,
                });
                let texts = texts.collect::<Vec<_>>();
                for name in ["Select", "Paint", "Fill", "Arrange", "Add device", "Fit"] {
                    let found = texts.iter().find(|(t, ..)| t.galley.text() == tr(name));
                    let good = found.is_some_and(|(t, r, clip)| {
                        t.galley.rows.len() == 1
                            && !t.galley.elided
                            && clip.intersect(area).expand(1.).contains_rect(*r)
                            && texts.iter().filter(|(_, o, _)| o.intersects(*r)).count() == 1
                    });
                    if !good {
                        let seen = found.map(|(t, r, _)| (t.galley.rows.len(), *r));
                        problems.push(format!("{language:?} {width} {name} {said} {seen:?}"));
                    }
                }
            }
        }
    }
    previous.activate();
    let few = &problems[..problems.len().min(60)];
    assert!(problems.is_empty(), "{} problems: {few:#?}", problems.len());
}
#[test]
fn devices_have_their_real_proportions() {
    let keys = Output::Product(0x226);
    let mut r = Rig::new();
    r.here = vec![0x226, 0xaa, 0xc00];
    r.settle();
    let (zones, maps) = r.parts();
    let boards = r.e.boards(&zones, &maps);
    let size = |t| boards.iter().find(|b| b.target == t).unwrap().size();
    let (keyboard, mouse, mat) = (size(keys), size(MOUSE), size(MAT));
    assert!(keyboard.x > mat.x * 1.15, "{keyboard:?} {mat:?}");
    assert!(mat.x > mouse.x * 3., "{mat:?} {mouse:?}");
    assert!(keyboard.x > mouse.x * 4. && keyboard.y > mouse.y);
    // About two units for each millimeter: 448, 355 and 75 mm wide.
    for (size, real) in [(keyboard, 448.), (mat, 355.), (mouse, 75.)] {
        let scale = size.x / real;
        assert!((1.5..2.5).contains(&scale), "{size:?} {real}");
    }
}
#[test]
fn the_lights_around_a_mat_and_a_mouse_are_thin() {
    let mut r = Rig::new();
    r.here = vec![0xaa, 0xc00];
    r.settle();
    let (zones, maps) = r.parts();
    for b in r.e.boards(&zones, &maps) {
        let v = b.view(Pos2::ZERO, 1.);
        for cell in b.layout.visible() {
            if b.target == MOUSE {
                assert!(b.art.shaped(cell.id), "{:?}", cell.id);
                continue;
            }
            for strip in b.rects(cell, v) {
                let thin = strip.width().min(strip.height());
                assert!(thin < 14., "{} is {strip:?}", cell.id);
            }
        }
    }
    let maps = connected(MAT, 0, true);
    let mat = board_at(&r.e, MAT, &zones, &maps);
    // A corner is lit along both of its edges.
    assert_eq!(
        mat.rects(&mat.layout.cells[0], mat.view(Pos2::ZERO, 1.))
            .len(),
        2
    );
}
#[test]
fn a_held_delete_key_removes_one_layer() {
    let ctx = Context::default();
    let m = Modifiers::NONE;
    for k in [Key::Delete, Key::Backspace] {
        let mut e = keyboard();
        for _ in 0..3 {
            e.draft.layers.push(Layer::new(Kind::Static, 4000));
        }
        run(&ctx, &mut e, vec![], m);
        let mut held = key(k, m);
        if let Event::Key { repeat, .. } = &mut held {
            *repeat = true;
        }
        run(&ctx, &mut e, vec![key(k, m)], m);
        for _ in 0..4 {
            run(&ctx, &mut e, vec![held.clone()], m);
        }
        assert_eq!(e.draft.layers.len(), 3, "{k:?}");
        // egui counts a second press as a repeat until the key comes up.
        let mut up = key(k, m);
        if let Event::Key { pressed, .. } = &mut up {
            *pressed = false;
        }
        run(&ctx, &mut e, vec![up], m);
        run(&ctx, &mut e, vec![key(k, m)], m);
        assert_eq!(e.draft.layers.len(), 2, "{k:?}");
    }
}
#[test]
fn flow_can_be_turned_off_and_follows_the_desk_again() {
    let mut r = Rig::new();
    let desk: desk::Desk = [(KEYS, [-400, 0]), (MOUSE, [400, 0])].into();
    r.desk.desk.clone_from(&desk);
    r.e.load("", Editor::blank());
    r.settle();
    assert!(r.e.follows_desk(), "new lighting flows");
    let (zones, maps) = r.parts();
    let ctx = Context::default();
    let press = |e: &mut Editor, name: &str| {
        let mut frame = |events| {
            let input = RawInput {
                events,
                ..Default::default()
            };
            crate::ui::offscreen_frame(&ctx, input, |ui| e.flow(ui, &zones, &maps))
        };
        let m = Modifiers::NONE;
        let at = label(&frame(vec![]), name);
        frame(vec![Event::PointerMoved(at), pointer(at, true, m)]);
        frame(vec![pointer(at, false, m)]);
    };
    // The wave is at another point on the other side of the desk.
    let apart = |e: &Editor| {
        let color = |t| e.draft.selected(t).sample(750, 5, 0, None, 0.).unwrap();
        color(KEYS) != color(MOUSE)
    };
    assert!(apart(&r.e));
    press(&mut r.e, "Flow across devices");
    assert!(r.e.draft.positions.is_empty() && !apart(&r.e));
    press(&mut r.e, "Flow across devices");
    assert!(r.e.follows_desk() && apart(&r.e));
    r.e.draft.positions = [(KEYS, [0, 0]), (MOUSE, [0, -400])].into();
    press(&mut r.e, "Use my desk");
    assert!(r.e.follows_desk());
    assert_eq!(r.e.desk, desk);
}
#[test]
fn the_desk_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let start = || {
        let mut app = App::workspace(&Context::default());
        app.test_desktop(&dir);
        app
    };
    let mut r = Rig::new();
    r.press(Key::M, Modifiers::NONE);
    let at = bare(&mut r, MOUSE);
    r.drag(at, vec2(60., 50.), Modifiers::NONE);
    let desk = r.desk.desk.clone();
    assert_eq!(desk.len(), 2);
    let mut app = start();
    assert!(app.desk.places.desk.is_empty());
    assert!(app.save_desk(desk.clone()));
    let app = start();
    assert_eq!(app.desk.places.desk, desk);
    // A new session draws the same desk.
    let mut next = Rig::new();
    next.desk.desk = app.desk.places.desk.clone();
    next.settle();
    for t in [KEYS, MOUSE] {
        assert!(near(next.center(t) - r.center(t), Vec2::ZERO));
    }
}
