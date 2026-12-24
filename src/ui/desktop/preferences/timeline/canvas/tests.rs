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
        let maps = [(target, (1, true, None))].into();
        let room = Room {
            zones: &zones,
            maps: &maps,
            devices: &[],
            battery: None,
            blocked: None,
            rivals: None,
            live: false,
            prefs: &Preferences::default(),
            desk: &desk::Desk::new(),
        };
        editor.draw(ui, &room);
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
fn click(ctx: &Context, e: &mut Editor, p: Pos2, m: Modifiers) {
    run(ctx, e, vec![Event::PointerMoved(p), pointer(p, true, m)], m);
    run(ctx, e, vec![pointer(p, false, m)], m);
}
fn keys_of(mask: &Set) -> Vec<u8> {
    let map = layout::find(619, 1).unwrap();
    map.visible()
        .filter(|c| mask.contains(&c.id))
        .filter_map(|c| c.key)
        .collect()
}
/// The keys that the effect covers.
fn covers(e: &Editor) -> Vec<u8> {
    let layer = &e.draft.layers[e.selected];
    keys_of(&layer.pixels.as_ref().unwrap().cells)
}
fn selected(e: &Editor) -> Vec<u8> {
    let picks = e.canvas.picks.get(&Output::Product(619));
    picks.map(keys_of).unwrap_or_default()
}
#[test]
fn saved_led_selection_warns_only_for_a_different_map_or_unverified_frames() {
    let target = Output::Product(0x026c);
    let mut e = Editor::default();
    e.draft.layers[0].target = Some(target);
    e.draft.layers[0].pixels = Some(Selection {
        layout: 1,
        cells: layout::find(0x026c, 1).unwrap().all(),
    });
    let zones = [(target, vec![(5, "Backlight")])].into();
    for (edition, live, ready) in [
        (1, true, true),
        (5, true, true),
        (6, true, false),
        (1, false, false),
        (5, false, false),
    ] {
        let maps = [(target, (edition, live, None))].into();
        let boards = e.boards(&zones, &maps);
        assert_eq!(boards.len(), 1);
        // The saved lights stay visible either way.
        assert!(boards[0].pixels && boards[0].id == 1, "{edition} {live}");
        assert_eq!(boards[0].ready, ready, "{edition} {live}");
    }
}
#[test]
fn select_toggle_paint_undo_and_bucket_follow_rendered_keys() {
    let ctx = Context::default();
    let mut e = keyboard();
    let plain = Modifiers::NONE;
    run(&ctx, &mut e, vec![], plain);
    let f = run(&ctx, &mut e, vec![], plain);
    let (w, a, d) = (label(&f, "W"), label(&f, "A"), label(&f, "D"));
    click(&ctx, &mut e, w, plain);
    assert_eq!(selected(&e), [26]);
    click(&ctx, &mut e, a, Modifiers::COMMAND);
    assert_eq!(selected(&e), [26, 4]);
    click(&ctx, &mut e, a, Modifiers::COMMAND);
    assert_eq!(selected(&e), [26]);
    assert_eq!(e.draft, keyboard().draft, "selecting is not an edit");
    assert!(e.history.is_empty());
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
    assert_eq!(covers(&e), [4, 22, 7]);
    assert!(selected(&e).is_empty());
    run(
        &ctx,
        &mut e,
        vec![key(Key::Z, Modifiers::COMMAND)],
        Modifiers::COMMAND,
    );
    assert_eq!(e.draft, keyboard().draft);
    click(&ctx, &mut e, a, plain);
    run(&ctx, &mut e, vec![key(Key::B, plain)], plain);
    assert_eq!(e.canvas.tool, Tool::Bucket);
    click(&ctx, &mut e, d, plain);
    assert_eq!(covers(&e), [26, 4, 22, 7]);
    click(&ctx, &mut e, d, Modifiers::ALT);
    assert!(nothing(&e.draft.layers[0]));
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
    assert_eq!(selected(&e), [26]);
    let frame = run(&ctx, &mut e, vec![], m);
    click(&ctx, &mut e, label(&frame, "Fast"), m);
    assert_eq!(e.draft.layers[e.selected].motion.period, Some(500));
    let frame = run(&ctx, &mut e, vec![], m);
    click(&ctx, &mut e, label(&frame, "Only here"), m);
    assert_eq!(covers(&e), [26]);
    let frame = run(&ctx, &mut e, vec![], m);
    click(&ctx, &mut e, label(&frame, "Everything"), m);
    assert!(e.draft.layers[e.selected].pixels.is_none());
    let frame = run(&ctx, &mut e, vec![], m);
    click(&ctx, &mut e, label(&frame, "Random color"), m);
    assert!(e.draft.layers[e.selected].motion.random_color);
    e.draft.validate().unwrap();
}
#[test]
fn a_box_across_two_devices_lights_both_and_an_empty_click_lights_everything() {
    let (a, b) = (Output::Product(619), Output::Product(550));
    let zones: Zones = [(a, vec![(5, "Backlight")]), (b, vec![(5, "Backlight")])].into();
    let maps: Maps = [(a, (1, true, None)), (b, (1, true, None))].into();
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
    assert_eq!(picked(layer, &boards), picks);
    // One device goes back to the plain form older builds can read.
    let one: Picks = [first(0)].into();
    assign(layer, &one, &boards);
    assert!(layer.parts.is_empty() && layer.pixels.is_some());
    assert_eq!(layer.target, Some(boards[0].target));
    let all: Picks = boards.iter().map(|b| (b.target, b.layout.all())).collect();
    assign(layer, &all, &boards);
    assert!(layer.target.is_none() && layer.parts.is_empty() && layer.pixels.is_none());
    assert!(picked(layer, &boards).is_empty());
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
            e: Editor::default(),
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
        let map = |id: &u16| {
            layout::variants(*id)
                .next()
                .map(|v| (of(id), (v.0, true, None)))
        };
        (
            self.here.iter().map(|id| (of(id), zones(*id))).collect(),
            self.here.iter().filter_map(map).collect(),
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
        let mut asks = Vec::new();
        let out = crate::ui::offscreen_frame(&self.ctx, input, |ui| {
            asks = self.e.draw(
                ui,
                &Room {
                    zones: &zones,
                    maps: &maps,
                    devices: &[],
                    battery: None,
                    blocked: None,
                    rivals: None,
                    live: false,
                    prefs: &Preferences::default(),
                    desk: &self.desk.desk,
                },
            );
        });
        for ask in asks {
            if let Ask::Desk(desk, hold) = ask {
                self.desk.set(desk, hold);
            }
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
        let floor = f.shapes.iter().find_map(|s| match &s.shape {
            Shape::Rect(r) if r.fill == FLOOR => Some(r.rect),
            _ => None,
        });
        let c = &self.e.canvas;
        let middle = c.fit.unwrap().1;
        floor.unwrap().center() + c.pan + (self.center(t) - middle) * self.zoom()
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
fn near(a: Vec2, b: Vec2) -> bool {
    (a - b).length() < 1.5
}
#[test]
fn moving_a_device_changes_neither_the_effect_nor_the_view() {
    let mut r = Rig::new();
    r.press(Key::A, Modifiers::NONE);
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
    r.press(Key::A, Modifiers::NONE);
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
        assert_eq!(selected(&e), [26]);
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
    assert_eq!(selected(&e), [26, 8]);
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
    fire(&mut r, pos2(270., 640.));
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
    // Also over the eye at the start of the row.
    fire(&mut r, pos2(30., row.y + 8.));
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
fn painting_keeps_other_devices_and_delete_never_guesses() {
    let m = Modifiers::NONE;
    let mut r = Rig::new();
    r.e.draft.layers[0].target = Some(MOUSE);
    r.e.draft.layers.push(Layer::new(Kind::Static, 4000));
    let mouse = r.e.draft.layers[0].clone();
    let w = label(&r.settle(), "W");
    // The selected key isn't lit by this effect, so there is nothing to clear.
    r.drag(w, Vec2::ZERO, m);
    r.press(Key::Delete, m);
    assert_eq!(r.e.draft.layers[0], mouse);
    assert_eq!(r.e.draft.layers.len(), 2);
    r.press(Key::P, m);
    assert!(!r.e.any_picks());
    r.press(Key::Delete, m);
    assert_eq!(r.e.draft.layers.len(), 2);
    r.drag(w, Vec2::ZERO, m);
    let parts = &r.e.draft.layers[0].parts;
    assert!(parts.contains_key(&MOUSE) && parts.contains_key(&KEYS));
}
#[test]
fn the_line_between_layers_and_effects_can_be_dragged() {
    let m = Modifiers::NONE;
    let mut r = Rig::new();
    let title = |r: &mut Rig| label(&r.settle(), "ADD EFFECT");
    let start = title(&mut r);
    let grip = start - vec2(0., 16.);
    r.drag(grip, vec2(0., -80.), m);
    let up = title(&mut r);
    assert!((start.y - up.y - 80.).abs() < 8., "{start:?} {up:?}");
    // It stops before either side is gone, and a new lighting keeps it.
    r.drag(up - vec2(0., 16.), vec2(0., 900.), m);
    let low = title(&mut r);
    assert!(low.y > start.y && low.y < 784., "{low:?}");
    r.e.load("", Editor::blank());
    assert_eq!(title(&mut r), low);
    assert!(r.e.history.is_empty(), "not an edit");
}
#[test]
fn a_body_moves_in_arrange_but_selects_lights_in_select() {
    let mut r = Rig::new();
    let body = r.spot(KEYS);
    let before = r.center(KEYS);
    r.drag(body, vec2(50., 30.), Modifiers::NONE);
    assert_eq!(r.center(KEYS), before);
    assert_eq!(r.saves, 0);
    assert!(r.e.canvas.has_picks(KEYS));
    assert_eq!(r.e.draft.layers, Editor::blank().layers);

    let mut r = Rig::new();
    r.press(Key::A, Modifiers::NONE);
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
    r.drag(pos2(270., 640.), vec2(30., -10.), Modifiers::NONE);
    assert!(near(r.e.canvas.pan - pan, vec2(30., -10.)));
    assert_eq!(r.saves, saves);
    assert_eq!(r.e.draft.layers, layers);
}
#[test]
fn escape_puts_a_device_back_and_then_leaves_arrange() {
    let mut r = Rig::new();
    r.press(Key::A, Modifiers::NONE);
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
    r.press(Key::A, Modifiers::NONE);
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
    r.e.canvas.pick(Tool::Arrange);
    let f = r.settle();
    r.drag(label(&f, "Use my desk"), Vec2::ZERO, Modifiers::NONE);
    assert!(r.e.follows_desk());
}
#[test]
fn a_move_that_leaves_the_studio_is_saved_or_dropped_never_guessed() {
    let mut r = Rig::new();
    let m = Modifiers::NONE;
    r.press(Key::A, m);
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
