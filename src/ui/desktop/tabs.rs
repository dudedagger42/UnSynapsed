//! The window strip follows the dashboard inventory, including devices
//! reached through a paired receiver. Keep an offline editor reachable
//! while it is open. Overflow never competes with the window buttons.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

/// The dashboard tab has no key of its own.
const HOME: &str = "home";
/// Changes to the open tab and its section are saved once they pause.
const PAUSE: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_secs(10);

/// Where the user was in each tab, also while its device is away.
#[derive(Clone, Default, PartialEq, Eq)]
pub(in crate::ui) struct Memory {
    last: String,
    spots: BTreeMap<String, Spot>,
}
#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
struct Spot {
    page: usize,
    /// The section, view and layer of a device page.
    device: [usize; 3],
    macro_tab: usize,
    /// The open view of the Studio.
    room: usize,
}
impl Memory {
    /// Other builds share this part of the file. Skip what can't be read.
    pub(super) fn read(saved: &serde_json::Value) -> Self {
        let spots = saved.get("spots").and_then(|v| v.as_object());
        Self {
            last: saved["last"].as_str().unwrap_or_default().into(),
            spots: spots
                .into_iter()
                .flatten()
                .filter_map(|(key, v)| Some((key.clone(), Spot::deserialize(v).ok()?)))
                .collect(),
        }
    }
    /// Keep everything else that another build saved beside it.
    pub(super) fn write(&self, saved: &mut serde_json::Value) {
        if !saved.is_object() {
            *saved = serde_json::json!({});
        }
        saved["last"] = self.last.clone().into();
        if !saved["spots"].is_object() {
            saved["spots"] = serde_json::json!({});
        }
        for (key, spot) in &self.spots {
            saved["spots"][key.as_str()] = serde_json::json!(spot);
        }
    }
}

// Closing a window tab never disconnects a device or clears its editor.
// This state travels with the window, including while a second unit is active.
#[derive(Default)]
pub(in crate::ui) struct Visibility {
    pub(super) closed: BTreeSet<String>,
    changed: bool,
    /// Every tab that was ever arranged, also while its device is away.
    /// Empty until the first drag. A new tab goes to the end.
    pub(super) order: Vec<String>,
    moved: bool,
    drag: Option<Drag>,
    menu: Menu,
    memory: Memory,
    /// When to save the memory, if it changed.
    due: Option<Instant>,
    /// The tab to open again after a start, and since when it is awaited.
    reopen: Option<(String, Instant)>,
}

/// The tab being dragged, and how far from its left edge it was grabbed.
struct Drag {
    key: String,
    grab: f32,
    /// The last pointer position. It is unknown outside the window.
    x: f32,
    /// The tabs in the bar when the drag began, with their widths. They stay
    /// until the drop, so that no tab moves into or out of the overflow.
    shown: Vec<(Option<String>, f32)>,
    /// The order to return to if the dragged tab goes away.
    before: Vec<String>,
}
impl Drag {
    fn split(&self, items: Vec<Item>) -> (Vec<Item>, Vec<Item>) {
        let mut visible = vec![];
        let mut hidden = vec![];
        for mut item in items {
            if let Some((_, width)) = self.shown.iter().find(|(key, _)| *key == item.key) {
                item.width = *width;
                visible.push(item);
            } else {
                hidden.push(item);
            }
        }
        (visible, hidden)
    }
}
/// Where the tab menu opened, and the tab that was right-clicked.
#[derive(Default)]
struct Menu {
    at: Option<Pos2>,
    tab: Option<(String, String)>,
}
enum Change {
    Reopen(String, Open),
    Close(String),
    All,
}
fn module_key(page: Screen) -> String {
    format!("module-{}", page as usize)
}
fn unit_key(unit: crate::catalog::units::Unit, model: u16) -> String {
    format!("unit-{}-{model:04x}", unit.folder())
}
fn menu_id() -> Id {
    Id::new("tab-menu")
}

impl Visibility {
    pub(super) fn restore_all(&mut self) {
        self.changed |= !self.closed.is_empty();
        self.closed.clear();
    }

    pub(in crate::ui) fn take_changes(&mut self) -> Option<BTreeSet<String>> {
        std::mem::take(&mut self.changed).then(|| self.closed.clone())
    }
    pub(in crate::ui) fn take_order(&mut self) -> Option<Vec<String>> {
        // Save once, after the tab was dropped.
        (self.drag.is_none() && std::mem::take(&mut self.moved)).then(|| self.order.clone())
    }
    /// The dashboard has no key and always comes first.
    fn sort(&self, items: &mut [Item]) {
        items.sort_by_key(|item| {
            item.key.as_ref().map(|key| {
                let at = self.order.iter().position(|k| k == key);
                at.unwrap_or(usize::MAX)
            })
        });
    }
    /// Put a tab right after another one, or first. `all` has every tab in
    /// its present order, so closed ones keep their neighbors. Tabs in the
    /// overflow go last. Otherwise one could take the place of the moved tab.
    fn move_after(&mut self, all: Vec<String>, key: &str, after: Option<&str>, hidden: &[Item]) {
        for known in all {
            if !self.order.contains(&known) {
                self.order.push(known);
            }
        }
        self.order.retain(|k| k != key);
        let at = after
            .and_then(|after| self.order.iter().position(|k| k == after))
            .map_or(0, |i| i + 1);
        self.order.insert(at, key.into());
        self.order
            .sort_by_key(|k| hidden.iter().any(|item| item.key.as_ref() == Some(k)));
        self.moved = true;
    }
    /// Open the tab menu under the pointer, for one tab or for the whole bar.
    pub(super) fn open_menu(&mut self, ui: &Ui, tab: Option<(String, String)>) {
        // Below the bar, so that the other tabs stay visible.
        let y = ui.max_rect().top() + 41.;
        self.menu = Menu {
            at: ui.ctx().pointer_interact_pos().map(|p| pos2(p.x, y)),
            tab,
        };
        Popup::open_id(ui.ctx(), menu_id());
        ui.ctx().request_repaint();
    }
    fn open(&mut self, key: &str) {
        self.changed |= self.closed.remove(key);
    }
    fn close(&mut self, key: String) {
        self.changed |= self.closed.insert(key);
    }
    fn visible(&mut self, item: &Item) -> bool {
        let Some(key) = &item.key else { return true };
        if item.selected {
            // Opening from the dashboard, a shortcut, or history restores the tab.
            self.changed |= self.closed.remove(key);
            true
        } else {
            !self.closed.contains(key)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Open {
    #[cfg(target_os = "linux")]
    Raptor(usize),
    Module(Screen),
    Device(u16),
    Physical(units::Destination),
}
struct Item {
    destination: Open,
    key: Option<String>,
    text: String,
    icon: &'static str,
    selected: bool,
    width: f32,
}
impl Item {
    fn module(page: Screen, name: &str, icon: &'static str, width: f32, selected: bool) -> Self {
        Self {
            destination: Open::Module(page),
            key: (page != Screen::Dashboard).then(|| module_key(page)),
            text: name.into(),
            icon,
            selected,
            width,
        }
    }
    fn dedicated(page: Screen, name: &str, selected: bool) -> Self {
        let (icon, width) = if page == Screen::Pairing {
            ("usb", 176.)
        } else {
            ("mouse", 131.)
        };
        Self::module(page, &name.to_uppercase(), icon, width, selected)
    }
    fn device(pid: u16, selected: bool) -> Self {
        let p = &PRODUCTS[&pid];
        Self {
            destination: Open::Device(pid),
            key: Some(format!("device-{:04x}", p.model)),
            text: p.name.to_uppercase(),
            icon: p.family,
            selected,
            width: 0.,
        }
    }
    fn physical(unit: crate::catalog::units::Unit, pid: u16, text: String, selected: bool) -> Self {
        let mut item = Self::device(pid, selected);
        item.destination = Open::Physical(units::Destination::Device(unit, pid));
        item.key = Some(unit_key(unit, PRODUCTS[&pid].model));
        item.text = text;
        item
    }
    #[cfg(target_os = "linux")]
    fn stand(usb: &crate::catalog::display::Target, selected: bool) -> Self {
        let mut item = Self::device(crate::catalog::display::FAST, selected);
        item.key = Some(format!("stand-{}", usb.usb));
        item
    }
}

/// Room for the button after the last tab.
const PLUS: f32 = 36.;

fn split(items: Vec<Item>, available: f32) -> (Vec<Item>, Vec<Item>) {
    const MORE: f32 = 42.;
    const COMPACT: f32 = 250.;
    let total = items.iter().map(|t| t.width.min(COMPACT) + 3.).sum::<f32>();
    let room = if total > available {
        (available - MORE).max(0.)
    } else {
        available
    };
    let limit = COMPACT.min((room - 3.).max(1.));
    // Reserve a visible place for the selected tab wherever it sits.
    let mut left = room
        - items
            .iter()
            .filter(|t| t.selected)
            .map(|t| t.width.min(limit) + 3.)
            .sum::<f32>();
    let mut visible = vec![];
    let mut hidden = vec![];
    for item in items {
        let needed = item.width.min(limit) + 3.;
        if item.selected || needed <= left {
            if !item.selected {
                left -= needed;
            }
            visible.push(item);
        } else {
            hidden.push(item);
        }
    }
    // Spend spare space on complete device names, without pushing a
    // second tab into overflow to make room for a long title.
    for item in &mut visible {
        let compact = item.width.min(limit);
        item.width = item.width.min(compact + left.max(0.));
        left -= item.width - compact;
    }
    (visible, hidden)
}

impl App {
    pub(in crate::ui) fn close_active_tab(&mut self, key: String) {
        if self.defer_assignment(assignment::Leave::CloseTab(key.clone())) {
            return;
        }
        self.go(Screen::Dashboard);
        if self.page == Screen::Dashboard || self.devices.returning_home() {
            self.desk.tabs.close(key);
        }
    }

    pub(super) fn restore_tabs(&mut self, memory: Memory, reopen: bool) {
        if let Some(spot) = memory.spots.get(&module_key(Screen::Macro)) {
            self.editor.view = spot.macro_tab.min(1);
        }
        if let Some(spot) = memory.spots.get(&module_key(Screen::GamerRoom)) {
            self.return_to_room_view(spot.room);
        }
        self.desk.tabs.reopen =
            (reopen && !memory.last.is_empty()).then(|| (memory.last.clone(), Instant::now()));
        self.desk.tabs.memory = memory;
    }

    /// Remember the place in the open tab.
    fn note_tab(&mut self, key: Option<String>) {
        if self.desk.tabs.reopen.is_some()
            || key.is_none() && self.page.group() != Workspace::Dashboard
        {
            return;
        }
        let key = key.unwrap_or_else(|| HOME.into());
        let spot = Spot {
            page: self.page as usize,
            device: self
                .product
                .position()
                .filter(|_| self.page == Screen::Product)
                .map_or([0; 3], |p| p.place()),
            macro_tab: if self.page == Screen::Macro {
                self.editor.view
            } else {
                0
            },
            room: if self.page.in_studio() {
                usize::from(self.room_scroll_key())
            } else {
                0
            },
        };
        let tabs = &mut self.desk.tabs;
        if tabs.memory.last != key || tabs.memory.spots.get(&key) != Some(&spot) {
            tabs.memory.spots.insert(key.clone(), spot);
            tabs.memory.last = key;
            tabs.due = Some(Instant::now() + PAUSE);
        }
    }

    /// What to save, once the changes have paused or the app is closing.
    pub(in crate::ui) fn take_tab_memory(&mut self, ctx: &Context, now: bool) -> Option<Memory> {
        let wait = self
            .desk
            .tabs
            .due?
            .saturating_duration_since(Instant::now());
        if !now && !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return None;
        }
        self.desk.tabs.due = None;
        Some(self.desk.tabs.memory.clone())
    }
    pub(in crate::ui) fn retry_tab_memory(&mut self) {
        self.desk.tabs.due = Some(Instant::now() + RETRY);
    }

    fn device_key(&self, pid: u16) -> String {
        let model = PRODUCTS[&pid].model;
        if let Some((unit, _)) = self.devices.current {
            return unit_key(unit, model);
        }
        if let Some(screen) = Screen::dedicated(pid) {
            return module_key(screen);
        }
        #[cfg(target_os = "linux")]
        if pid == crate::catalog::display::FAST
            && let Some(usb) = &self.hardware.raptor
        {
            return format!("stand-{}", usb.usb);
        }
        format!("device-{model:04x}")
    }
    /// The last place in the tab of a catalog device.
    pub(in crate::ui) fn remembered_device(&self, pid: u16) -> Option<product_page::Position> {
        let spot = self.desk.tabs.memory.spots.get(&self.device_key(pid))?;
        (spot.page == Screen::Product as usize)
            .then(|| product_page::Position::remembered(pid, spot.device))
    }
    /// The last page in the tab of a device with its own editor.
    pub(in crate::ui) fn remembered_editor(&self, pid: u16, first: Screen) -> Screen {
        self.remembered_page(&self.device_key(pid), first)
    }
    fn remembered_page(&self, key: &str, first: Screen) -> Screen {
        let spot = self.desk.tabs.memory.spots.get(key);
        spot.and_then(|spot| Screen::from_id(spot.page))
            .filter(|page| page.group() == first.group())
            .unwrap_or(first)
    }

    /// After a start, open the last tab as soon as its device is there. This
    /// only navigates. Stop waiting once the user went anywhere.
    pub(in crate::ui) fn reopen_tab(&mut self) {
        let Some((key, since)) = self.desk.tabs.reopen.clone() else {
            return;
        };
        if self.page != Screen::Dashboard
            || self.devices.current.is_some()
            || self.welcome.is_some()
            || self.wifi.open
        {
            self.desk.tabs.reopen = None;
            return;
        }
        if key == HOME {
            self.desk.tabs.reopen = None;
            self.go(self.remembered_page(HOME, Screen::Dashboard));
            return;
        }
        let idle = self.pending.is_none() && self.confirmation.is_none();
        let found = self
            .all_items()
            .into_iter()
            .find(|item| item.key.as_ref() == Some(&key))
            .map(|item| item.destination)
            .filter(|destination| match destination {
                // Its library can't open while this one has unsaved changes.
                Open::Physical(_) => idle && !self.dirty() && !self.studio_dirty(),
                // Its editor needs the settings from the mouse.
                Open::Module(Screen::Customize) => idle && self.online,
                _ => true,
            });
        if let Some(destination) = found {
            self.desk.tabs.reopen = None;
            self.open_tab(destination);
        } else if since.elapsed() > Duration::from_secs(15)
            || self.scan.is_none() && idle && since.elapsed() > Duration::from_secs(5)
        {
            self.desk.tabs.reopen = None;
        }
    }

    /// Open a tab where the user left it.
    fn open_tab(&mut self, destination: Open) {
        match destination {
            #[cfg(target_os = "linux")]
            Open::Raptor(index) => self.open_raptor(index),
            Open::Physical(dest) => self.change_device(dest),
            // The open tab leads back to its first page. So does the
            // dashboard of the main library from a duplicate device.
            Open::Module(page)
                if page.group() == self.page.group()
                    || page == Screen::Dashboard && self.devices.current.is_some() =>
            {
                self.go(page)
            }
            Open::Module(Screen::Dashboard) => {
                self.go(self.remembered_page(HOME, Screen::Dashboard))
            }
            Open::Module(page) => self.go(self.remembered_page(&module_key(page), page)),
            Open::Device(pid) => {
                if self.page != Screen::Product || !self.product.opened(pid) {
                    self.open_product(pid)
                }
            }
        }
    }

    fn window_items(&mut self) -> Vec<Item> {
        let mut items = self.all_items();
        self.desk.tabs.sort(&mut items);
        let open = items.iter().find(|item| item.selected);
        self.note_tab(open.and_then(|item| item.key.clone()));
        items.retain(|item| self.desk.tabs.visible(item));
        items
    }

    /// Every tab that could be shown now, including hidden ones.
    fn all_items(&self) -> Vec<Item> {
        let group = self.page.group();
        let mut items = vec![
            Item::module(
                Screen::Dashboard,
                crate::APP_NAME,
                "home",
                132.,
                group == Workspace::Dashboard,
            ),
            Item::module(
                Screen::GamerRoom,
                tr("STUDIO"),
                "layers",
                104.,
                group == Workspace::Studio,
            ),
            Item::module(
                Screen::Macro,
                tr("MACRO"),
                "macro",
                97.,
                group == Workspace::Macros,
            ),
            Item::module(
                Screen::Games,
                tr("LINKED GAMES"),
                "games",
                144.,
                group == Workspace::Games,
            ),
            Item::module(
                Screen::Settings,
                tr("SETTINGS"),
                "gear",
                112.,
                group == Workspace::Settings,
            ),
        ];
        let active = self
            .product
            .position()
            .filter(|_| group == Workspace::Product)
            .map(|v| v.pid);
        for card in &self.devices.cards {
            let selected = self.devices.current.is_some_and(|(u, _)| u == card.unit)
                && (active == Some(card.pid)
                    || Screen::dedicated(card.pid).is_some_and(|screen| screen.group() == group));
            items.push(Item::physical(card.unit, card.pid, card.title(), selected));
        }
        let tiles = if self.devices.current.is_some() {
            self.devices
                .primary
                .iter()
                .map(|&pid| Tile::Product(pid, None))
                .collect()
        } else {
            device_tiles(&self.hardware)
        };
        for tile in tiles {
            let pid = match tile {
                #[cfg(target_os = "linux")]
                Tile::Raptor(index) => {
                    let pid = crate::catalog::display::FAST;
                    let usb = &self.hardware.raptors.usb[index];
                    let selected =
                        active == Some(pid) && self.hardware.raptor.as_ref() == Some(usb);
                    let mut item = Item::stand(usb, selected);
                    item.destination = Open::Raptor(index);
                    item.text = raptor_title(index);
                    items.push(item);
                    continue;
                }
                Tile::Product(pid, _) => pid,
                Tile::Module(_) | Tile::Unit(..) => continue,
            };
            let Some(p) = PRODUCTS.get(&pid).filter(|p| p.variant != "Shared") else {
                continue;
            };
            if self.devices.current.is_some() {
                let mut item = Item::device(pid, false);
                if let Some(screen) = Screen::dedicated(pid) {
                    item.key = Some(module_key(screen));
                }
                item.destination = Open::Physical(units::Destination::Primary(Some(pid)));
                items.push(item);
            } else if let Some(screen) = Screen::dedicated(pid) {
                items.push(Item::dedicated(screen, p.name, screen.group() == group));
            } else {
                let target = active
                    .filter(|id| PRODUCTS[id].model == p.model)
                    .unwrap_or(pid);
                #[cfg(target_os = "linux")]
                if target == crate::catalog::display::FAST
                    && let [usb] = self.hardware.raptors.usb.as_slice()
                {
                    items.push(Item::stand(usb, active == Some(target)));
                    continue;
                }
                items.push(Item::device(target, active == Some(target)));
            }
        }
        // Retain a tab for a disconnected device only while its editor is open.
        if !items.iter().any(|item| item.selected) {
            if let Some((unit, number)) = self.devices.current {
                // A disconnected unit loses its card but keeps its editor.
                // Never reopen or close the primary tab on its behalf.
                let pid = active
                    .or_else(|| {
                        (group == Workspace::Mouse)
                            .then(|| route(self.pid).model.cable())
                            .flatten()
                            .map(|c| c.pid)
                    })
                    .unwrap_or(unit.pid);
                let text = format!("{} ({number})", PRODUCTS[&pid].name.to_uppercase());
                // Keep the editor for the old connection until the user opens
                // the reconnected unit from the dashboard.
                let offline = Item::physical(unit, pid, text, true);
                items.retain(|item| item.key != offline.key);
                items.push(offline);
            } else if let Some(id) = active {
                items.push(Item::device(id, true));
            } else if group == Workspace::Dock {
                items.push(Item::dedicated(
                    Screen::Pairing,
                    self.profile_device_name(Target::Dock),
                    true,
                ));
            } else if group == Workspace::Mouse {
                items.push(Item::dedicated(
                    Screen::Customize,
                    self.profile_device_name(Target::Mouse),
                    true,
                ));
            }
        }
        items
    }

    /// Draw the menu of closed tabs while it is open. The change is applied
    /// after the bar is drawn, because closing the open tab leaves its page.
    fn tab_menu(&mut self, ui: &mut Ui, plus: &Response, keyboard: bool) -> Option<Change> {
        if !Popup::is_id_open(ui.ctx(), menu_id()) {
            return None;
        }
        let closed = &self.desk.tabs.closed;
        let rows = self
            .all_items()
            .into_iter()
            .filter_map(|item| Some((item.key?, item.text, item.destination)))
            .filter(|(key, ..)| closed.contains(key))
            .collect::<Vec<_>>();
        let menu = &self.desk.tabs.menu;
        let anchor = menu
            .at
            .map_or(PopupAnchor::ParentRect(plus.rect), PopupAnchor::Position);
        let shown = Popup::new(menu_id(), ui.ctx().clone(), anchor, ui.layer_id())
            .open_memory(None)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(232.);
                let mut change = None;
                if let Some((key, name)) = &menu.tab
                    && !closed.contains(key)
                {
                    if ui.button(trf!("Close {0}", name)).clicked() {
                        change = Some(Change::Close(key.clone()));
                    }
                    ui.separator();
                }
                let away = closed.len() > rows.len();
                if away {
                    caption(
                        ui,
                        tr("Closed tabs of disconnected devices are not listed."),
                    );
                } else if rows.is_empty() {
                    caption(ui, tr("All tabs are open."));
                }
                let several = away || rows.len() > 1;
                ScrollArea::vertical().max_height(320.).show(ui, |ui| {
                    for (i, (key, name, destination)) in rows.into_iter().enumerate() {
                        let row = ui.selectable_label(false, name);
                        if i == 0 && keyboard {
                            row.request_focus();
                        }
                        if row.clicked() {
                            change = Some(Change::Reopen(key, destination));
                        }
                    }
                });
                if several {
                    ui.separator();
                    if ui.selectable_label(false, tr("Reopen all")).clicked() {
                        change = Some(Change::All);
                    }
                }
                if change.is_some() {
                    ui.close();
                }
                change
            });
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            plus.request_focus();
        }
        shown?.inner
    }

    /// Move the dragged tab as soon as it passes the middle of a neighbor.
    /// Returns its key and left edge while it follows the pointer.
    fn drag_tab(
        &mut self,
        ui: &Ui,
        tabs: &mut Vec<Item>,
        hidden: &[Item],
        start: f32,
    ) -> Option<(String, f32)> {
        let drag = self.desk.tabs.drag.as_mut()?;
        let from = tabs.iter().position(|t| t.key.as_ref() == Some(&drag.key));
        let Some(from) = from else {
            // The tab went away, for example with its device.
            self.desk.tabs.order = std::mem::take(&mut drag.before);
            self.desk.tabs.moved = false;
            self.desk.tabs.drag = None;
            ui.ctx().request_repaint();
            return None;
        };
        let (down, pointer) = ui.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos()));
        if !down {
            self.desk.tabs.drag = None;
            ui.ctx().request_repaint();
            return None;
        }
        if let Some(pointer) = pointer {
            drag.x = pointer.x;
        }
        let (key, edge) = (drag.key.clone(), drag.x - drag.grab);
        let item = tabs.remove(from);
        let fixed = tabs.iter().take_while(|t| t.key.is_none()).count();
        let wide = |list: &[Item]| list.iter().map(|t| t.width + 3.).sum::<f32>();
        let left = edge.clamp(start + wide(&tabs[..fixed]), start + wide(tabs));
        let mut x = start;
        let to = tabs
            .iter()
            .take_while(|t| {
                let middle = x + t.width / 2.;
                x += t.width + 3.;
                t.key.is_none() || middle < left
            })
            .count();
        tabs.insert(to, item);
        if to != from {
            let mut all = self.all_items();
            self.desk.tabs.sort(&mut all);
            let all = all.into_iter().filter_map(|t| t.key).collect();
            let after = to.checked_sub(1).and_then(|i| tabs[i].key.as_deref());
            self.desk.tabs.move_after(all, &key, after, hidden);
        }
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        ui.ctx().request_repaint();
        Some((key, left))
    }

    pub(super) fn workspace_tabs(&mut self, ui: &mut Ui, o: Pos2, w: f32) -> f32 {
        let mut items = self.window_items();
        let font = FontId::proportional(12.);
        for item in &mut items {
            let width = ui
                .painter()
                .layout_no_wrap(item.text.clone(), font.clone(), INK)
                .size()
                .x;
            let padding = if item.key.is_some() { 74. } else { 55. };
            item.width = item.width.max(width.ceil() + padding);
        }
        let mut x = 7.;
        let (mut visible, hidden) = match &self.desk.tabs.drag {
            Some(drag) => drag.split(items),
            None => split(items, (w - x - 182. - PLUS).max(0.)),
        };
        let dragged = self.drag_tab(ui, &mut visible, &hidden, o.x + x);
        let shown: Vec<_> = visible.iter().map(|t| (t.key.clone(), t.width)).collect();
        let mut action = None;
        let mut closing = None;
        let mut menu = None;
        let mut places = Vec::new();
        for item in visible {
            let width = item.width;
            places.push((item, x));
            x += width + 3.;
        }
        if let Some((key, left)) = &dragged
            && let Some(i) = places.iter().position(|(t, _)| t.key.as_ref() == Some(key))
        {
            // Drawn last, so that it stays above the tabs it passes.
            let (item, _) = places.remove(i);
            places.push((item, left - o.x));
        }
        let end = x;
        for (item, x) in places {
            let b = rect(o, x, 6., item.width, 35.);
            let mut body = b;
            let close = item.key.as_ref().map(|_| {
                body.max.x = (b.right() - 26.).max(b.left());
                hit(
                    ui,
                    Rect::from_min_max(body.right_top(), b.right_bottom()),
                    ("close-tab", item.destination),
                )
            });
            let mut response = hit(ui, body, ("tab", item.destination));
            if let Some(key) = &item.key {
                response = response.interact(Sense::click_and_drag());
                if response.drag_started_by(PointerButton::Primary)
                    && let Some(at) = ui.input(|i| i.pointer.press_origin())
                {
                    self.desk.tabs.drag = Some(Drag {
                        key: key.clone(),
                        grab: at.x - b.left(),
                        x: at.x,
                        shown: shown.clone(),
                        before: self.desk.tabs.order.clone(),
                    });
                }
            }
            let name = item.text.clone();
            response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &name));
            if let Some(close) = &close {
                close.widget_info(|| {
                    WidgetInfo::labeled(WidgetType::Button, true, trf!("Close {0}", name))
                });
            }
            if response.secondary_clicked()
                || close.as_ref().is_some_and(Response::secondary_clicked)
            {
                menu = Some(item.key.clone().map(|key| (key, name)));
            }
            let hovering = response.hovered() || close.as_ref().is_some_and(Response::hovered);
            if item.selected {
                ui.painter().rect_filled(b, 5, accent());
                ui.painter()
                    .rect_filled(b.shrink2(vec2(0.7, 1.2)).translate(vec2(0., 0.3)), 5, BG);
                ui.painter()
                    .rect_filled(rect(o, x, 34., b.width(), 8.), 0, BG);
            } else if hovering {
                ui.painter().rect_filled(b, 5, PANEL);
            }
            let c = o + vec2(x + 23., 23.);
            match item.destination {
                #[cfg(target_os = "linux")]
                Open::Raptor(_) => self.artwork.device_symbol(ui, item.icon, c, 21.),
                Open::Device(_) | Open::Physical(_) => {
                    self.artwork.device_symbol(ui, item.icon, c, 21.)
                }
                Open::Module(_) => self.artwork.symbol(ui, item.icon, c, 21.),
            }
            let color = if response.hovered() { accent() } else { INK };
            let title = input_line(ui, &item.text, 12., (body.width() - 47.).max(1.), color);
            let at = o + vec2(x + 43., 23. - title.size().y / 2.);
            ui.painter().with_clip_rect(body).galley(at, title, color);
            if let Some(close) = close {
                let c = close.rect.center() - vec2(1.5, 0.);
                let on = close.hovered() || close.has_focus();
                if on {
                    ui.painter().circle_filled(c, 9., Color32::from_gray(70));
                }
                let color = if on { INK } else { SOFT };
                for y in [-3.5, 3.5] {
                    let d = vec2(3.5, y);
                    ui.painter()
                        .line_segment([c - d, c + d], Stroke::new(1.35, color));
                }
                if close.clicked() || close.middle_clicked() || response.middle_clicked() {
                    closing = item.key.map(|key| (key, item.selected));
                }
                close.on_hover_text(trf!("Close {0}", item.text));
            }
            if response.clicked() {
                action = Some(item.destination);
            }
            response.on_hover_text(if item.destination == Open::Module(Screen::Dashboard) {
                tr("UnSynapsed • Local dashboard").into()
            } else {
                item.text
            });
        }
        x = end;
        if !hidden.is_empty() {
            let mut menu = child(ui, rect(o, x, 6., 41., 35.), "overflow-products");
            menu.menu_button(RichText::new("•••").size(14.), |ui| {
                ui.set_max_width(420.);
                ScrollArea::vertical().max_height(396.).show(ui, |ui| {
                    for item in hidden {
                        ui.horizontal(|ui| {
                            let row = ui.selectable_label(false, &item.text);
                            if row.clicked() {
                                action = Some(item.destination);
                                ui.close();
                            }
                            if let Some(key) = item.key
                                && (ui
                                    .small_button("×")
                                    .on_hover_text(trf!("Close {0}", item.text))
                                    .clicked()
                                    || row.middle_clicked())
                            {
                                closing = Some((key, false));
                                ui.close();
                            }
                        });
                    }
                });
            })
            .response
            .on_hover_text(tr("More tabs"));
            x += 42.;
        }
        let plus = hit(ui, rect(o, x, 8., 30., 30.), "choose-tabs");
        plus.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tr("Reopen a tab")));
        let color = if plus.hovered() || plus.has_focus() {
            accent()
        } else {
            SOFT
        };
        for d in [vec2(5.5, 0.), vec2(0., 5.5)] {
            let c = plus.rect.center();
            ui.painter()
                .line_segment([c - d, c + d], Stroke::new(1.5, color));
        }
        x += PLUS;
        let keyboard = plus.clicked() && !ui.input(|i| i.pointer.any_click());
        if plus.clicked() {
            self.desk.tabs.menu = Menu::default();
            Popup::toggle_id(ui.ctx(), menu_id());
        }
        let change = self.tab_menu(ui, &plus, keyboard);
        // Open after drawing: a click outside an open menu closes it first.
        if let Some(tab) = menu {
            self.desk.tabs.open_menu(ui, tab);
        }
        plus.on_hover_text(tr("Reopen a tab"));
        match change {
            Some(Change::Reopen(key, destination)) => {
                self.desk.tabs.open(&key);
                action = Some(destination);
            }
            Some(Change::Close(key)) => {
                let selected = self
                    .all_items()
                    .iter()
                    .any(|i| i.selected && i.key.as_ref() == Some(&key));
                closing = Some((key, selected));
            }
            Some(Change::All) => self.desk.tabs.restore_all(),
            None => {}
        }
        if let Some((key, selected)) = closing {
            if selected {
                self.close_active_tab(key);
            } else {
                self.desk.tabs.close(key);
            }
            ui.ctx().request_repaint();
            return x;
        }
        if let Some(destination) = action {
            self.desk.tabs.reopen = None;
            self.open_tab(destination);
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn workspace() -> App {
        let ctx = Context::default();
        App::workspace(&ctx)
    }
    #[test]
    fn clicking_the_cross_hides_only_that_tab_and_reopening_it_is_remembered() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let mut frame = |events| {
            let mut close = Pos2::ZERO;
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(rect(Pos2::ZERO, 0., 0., 1280., 600.)),
                    events,
                    ..Default::default()
                },
                |ui| {
                    app.workspace_tabs(ui, Pos2::ZERO, 1280.);
                    let id = |page| ui.id().with(("close-tab", Open::Module(page)));
                    assert!(ctx.read_response(id(Screen::Dashboard)).is_none());
                    if let Some(r) = ctx.read_response(id(Screen::Macro)) {
                        close = r.rect.center();
                    }
                },
            );
            close
        };
        let pos = frame(vec![]);
        assert_ne!(pos, Pos2::ZERO);
        frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        assert_eq!(app.page, Screen::Dashboard);
        let closed = app.desk.tabs.take_changes().unwrap();
        let mut restored = workspace();
        restored.desk.tabs.closed = closed;
        assert_eq!(restored.window_items().len(), 4);
        assert!(restored.desk.tabs.take_changes().is_none());
        restored.go(Screen::Macro);
        assert_eq!(restored.window_items().len(), 5);
        assert!(restored.desk.tabs.take_changes().unwrap().is_empty());
        restored.go(Screen::Dashboard);
        assert_eq!(restored.window_items().len(), 5);
    }

    /// Draw the bar once and return every text with its position.
    fn bar(ctx: &Context, app: &mut App, w: f32, events: Vec<Event>) -> (Vec<(String, Rect)>, f32) {
        let mut x = 0.;
        let out = crate::ui::offscreen_frame(
            ctx,
            RawInput {
                screen_rect: Some(rect(Pos2::ZERO, 0., 0., w, 630.)),
                events,
                ..Default::default()
            },
            |ui| x = app.workspace_tabs(ui, Pos2::ZERO, w),
        );
        let texts = out.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Text(t) => Some((t.galley.text().to_owned(), s.shape.visual_bounding_rect())),
            _ => None,
        });
        (texts.collect(), x)
    }
    fn click(ctx: &Context, app: &mut App, pos: Pos2, button: PointerButton) {
        bar(ctx, app, 1280., vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let event = Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            };
            bar(ctx, app, 1280., vec![event]);
        }
        // A new popup measures itself before it is drawn.
        for _ in 0..2 {
            bar(ctx, app, 1280., vec![]);
        }
    }
    fn find(ctx: &Context, app: &mut App, text: &str) -> Option<Pos2> {
        let (texts, _) = bar(ctx, app, 1280., vec![]);
        Some(texts.iter().find(|(t, _)| t == text)?.1.center())
    }
    fn key(key: Key) -> Vec<Event> {
        [true, false]
            .map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            })
            .into()
    }

    #[test]
    fn the_plus_lists_only_closed_tabs_and_opens_the_chosen_one() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.hardware.discovered(Ok(vec![0xc0]));
        let plus = |app: &mut App| pos2(bar(&ctx, app, 1280., vec![]).1 - 21., 23.);
        let at = plus(&mut app);
        click(&ctx, &mut app, at, PointerButton::Primary);
        assert!(find(&ctx, &mut app, "All tabs are open.").is_some());
        click(&ctx, &mut app, at, PointerButton::Primary);

        let device = Item::device(0xc0, false);
        app.desk.tabs.close(device.key.clone().unwrap());
        app.desk.tabs.close(module_key(Screen::Macro));
        app.desk.tabs.close(module_key(Screen::Games));
        assert!(find(&ctx, &mut app, "MACRO").is_none());
        let at = plus(&mut app);
        click(&ctx, &mut app, at, PointerButton::Primary);
        assert!(find(&ctx, &mut app, &device.text).is_some());
        let row = find(&ctx, &mut app, "MACRO").unwrap();
        click(&ctx, &mut app, row, PointerButton::Primary);
        assert_eq!(app.page, Screen::Macro);
        assert!(!Popup::is_id_open(&ctx, menu_id()));
        assert!(!app.desk.tabs.closed.contains(&module_key(Screen::Macro)));
        assert_eq!(app.desk.tabs.closed.len(), 2);

        let at = plus(&mut app);
        click(&ctx, &mut app, at, PointerButton::Primary);
        let all = find(&ctx, &mut app, "Reopen all").unwrap();
        click(&ctx, &mut app, all, PointerButton::Primary);
        assert!(app.desk.tabs.closed.is_empty());
        assert_eq!(app.page, Screen::Macro);
    }

    #[test]
    fn dragging_a_tab_moves_it_without_opening_it_and_the_order_is_kept() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.hardware.discovered(Ok(vec![0xc0]));
        // A closed tab keeps its place among the others.
        app.desk.tabs.close(module_key(Screen::Games));
        let names = |app: &mut App| {
            let items = app.window_items();
            items.into_iter().map(|i| i.text).collect::<Vec<_>>()
        };
        let before = names(&mut app);
        assert_eq!(before[1..4], ["STUDIO", "MACRO", "SETTINGS"]);
        let from = find(&ctx, &mut app, "STUDIO").unwrap();
        let to = find(&ctx, &mut app, "SETTINGS").unwrap();
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        bar(&ctx, &mut app, 1280., vec![Event::PointerMoved(from)]);
        bar(&ctx, &mut app, 1280., vec![press(from, true)]);
        for i in 1..=10 {
            let at = from + (to - from) * (i as f32 / 10.);
            bar(&ctx, &mut app, 1280., vec![Event::PointerMoved(at)]);
            assert!(app.desk.tabs.take_order().is_none());
        }
        bar(&ctx, &mut app, 1280., vec![press(to, false)]);
        bar(&ctx, &mut app, 1280., vec![]);
        assert_eq!(app.page, Screen::Dashboard);
        assert_eq!(names(&mut app)[1..4], ["MACRO", "SETTINGS", "STUDIO"]);
        let order = app.desk.tabs.take_order().unwrap();
        assert!(app.desk.tabs.take_order().is_none());

        let mut restored = workspace();
        restored.desk.tabs.order = order;
        assert_eq!(
            names(&mut restored)[1..],
            ["MACRO", "LINKED GAMES", "SETTINGS", "STUDIO"]
        );
        // A tab without a saved place goes to the end, the dashboard never moves.
        restored.hardware.discovered(Ok(vec![0xc0, 0xbe]));
        let list = names(&mut restored);
        assert_eq!(list[0], before[0]);
        assert_eq!(list[5], before[4]);
        assert_eq!(list.len(), 7);
    }

    #[test]
    fn hiding_the_open_studio_goes_home_and_every_tab_offers_the_menu() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        assert_eq!(Screen::GamerRoom as usize, 12);
        app.go(Screen::GamerRoom);
        assert_eq!(app.page.group(), Workspace::Studio);
        let at = find(&ctx, &mut app, "STUDIO").unwrap();
        click(&ctx, &mut app, at, PointerButton::Secondary);
        let hide = find(&ctx, &mut app, "Close STUDIO").unwrap();
        click(&ctx, &mut app, hide, PointerButton::Primary);
        assert_eq!(app.page, Screen::Dashboard);
        assert_eq!(app.desk.tabs.closed, BTreeSet::from(["module-12".into()]));
        assert!(!Popup::is_id_open(&ctx, menu_id()));
        // A second right-click moves the menu instead of only closing it.
        for tab in ["MACRO", "SETTINGS"] {
            let at = find(&ctx, &mut app, tab).unwrap();
            click(&ctx, &mut app, at, PointerButton::Secondary);
            assert!(find(&ctx, &mut app, &format!("Close {tab}")).is_some());
        }
        app.go(Screen::GamerRoom);
        assert!(app.window_items().iter().any(|i| i.selected));
        assert!(app.desk.tabs.closed.is_empty());
    }

    /// Draw the bar and return the place of each tab in it.
    fn places(ctx: &Context, app: &mut App, w: f32, events: Vec<Event>) -> Vec<(String, Rect)> {
        let mut tabs = Vec::new();
        crate::ui::offscreen_frame(
            ctx,
            RawInput {
                screen_rect: Some(rect(Pos2::ZERO, 0., 0., w, 630.)),
                events,
                ..Default::default()
            },
            |ui| {
                app.workspace_tabs(ui, Pos2::ZERO, w);
                tabs = app
                    .window_items()
                    .into_iter()
                    .filter_map(|item| {
                        let id = ui.id().with(("tab", item.destination));
                        Some((item.key.unwrap_or_default(), ctx.read_response(id)?.rect))
                    })
                    .collect();
            },
        );
        tabs
    }
    fn settled(ctx: &Context, app: &mut App, w: f32) -> Vec<(String, Rect)> {
        for _ in 0..2 {
            places(ctx, app, w, vec![]);
        }
        places(ctx, app, w, vec![])
    }
    fn press(pos: Pos2, pressed: bool) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]
    }
    fn crowded(ctx: &Context) -> App {
        let mut app = App::workspace(ctx);
        app.hardware
            .discovered(Ok(vec![0xc0, 0xbe, 0xc4, 0xa8, 0x46]));
        // The open tab is the last one, behind those in the overflow.
        let last = app.window_items().pop().unwrap();
        let Open::Device(pid) = last.destination else {
            panic!("expected a device tab")
        };
        app.open_product(pid);
        app
    }

    #[test]
    fn dragging_with_an_overflow_keeps_the_same_tabs_in_the_bar() {
        const W: f32 = 1100.;
        let names = |tabs: &[(String, Rect)]| {
            let mut names: Vec<_> = tabs.iter().map(|(key, _)| key.clone()).collect();
            names.sort();
            names
        };
        let ctx = Context::default();
        let start = settled(&ctx, &mut crowded(&ctx), W);
        // The dashboard and the tab at the end can't move to the right.
        for (key, _) in &start[1..start.len() - 1] {
            let ctx = Context::default();
            let mut app = crowded(&ctx);
            let before = settled(&ctx, &mut app, W);
            assert!(before.len() < app.window_items().len(), "nothing overflows");
            let from = before.iter().find(|(k, _)| k == key).unwrap().1.center();
            let to = pos2(before.last().unwrap().1.right() + 60., from.y);
            places(&ctx, &mut app, W, vec![Event::PointerMoved(from)]);
            places(&ctx, &mut app, W, press(from, true));
            for i in 1..=20 {
                let at = from + (to - from) * (i as f32 / 20.);
                let tabs = places(&ctx, &mut app, W, vec![Event::PointerMoved(at)]);
                assert_eq!(names(&tabs), names(&before), "{key}");
            }
            // Leaving the window for a moment does not drop the tab.
            places(&ctx, &mut app, W, vec![Event::PointerGone]);
            assert!(app.desk.tabs.drag.is_some());
            assert!(app.desk.tabs.take_order().is_none());
            places(&ctx, &mut app, W, press(to, false));
            let after = settled(&ctx, &mut app, W);
            assert_eq!(names(&after), names(&before), "{key}");
            assert_eq!(&after.last().unwrap().0, key);
            assert!(app.desk.tabs.take_order().is_some());
        }
    }

    #[test]
    fn a_tab_that_goes_away_during_its_drag_leaves_the_order_alone() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.hardware.discovered(Ok(vec![0xc0]));
        let old = vec![module_key(Screen::Macro), module_key(Screen::Games)];
        app.desk.tabs.order = old.clone();
        let tabs = settled(&ctx, &mut app, 1280.);
        let from = tabs.last().unwrap().1.center();
        let to = tabs[1].1.center();
        places(&ctx, &mut app, 1280., vec![Event::PointerMoved(from)]);
        places(&ctx, &mut app, 1280., press(from, true));
        for i in 1..=10 {
            let at = from + (to - from) * (i as f32 / 10.);
            places(&ctx, &mut app, 1280., vec![Event::PointerMoved(at)]);
        }
        assert_ne!(app.desk.tabs.order, old);
        app.hardware.discovered(Ok(vec![]));
        places(&ctx, &mut app, 1280., vec![]);
        assert!(app.desk.tabs.drag.is_none());
        assert_eq!(app.desk.tabs.order, old);
        assert!(app.desk.tabs.take_order().is_none());
    }

    #[test]
    fn a_closed_tab_of_a_disconnected_device_can_be_brought_back() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.desk.tabs.close(Item::device(0xc0, false).key.unwrap());
        let at = pos2(bar(&ctx, &mut app, 1280., vec![]).1 - 21., 23.);
        click(&ctx, &mut app, at, PointerButton::Primary);
        assert!(find(&ctx, &mut app, "All tabs are open.").is_none());
        let shown = bar(&ctx, &mut app, 1280., vec![]).0;
        assert!(
            shown
                .iter()
                .any(|(t, _)| t == "Closed tabs of disconnected devices are not listed.")
        );
        let all = find(&ctx, &mut app, "Reopen all").unwrap();
        click(&ctx, &mut app, all, PointerButton::Primary);
        assert!(app.desk.tabs.closed.is_empty());
    }

    #[test]
    fn every_tab_in_a_crowded_bar_can_be_clicked_in_all_languages() {
        for &language in crate::i18n::Language::ALL {
            language.activate();
            let ctx = Context::default();
            configure_fonts(&ctx);
            let mut app = crowded(&ctx);
            for w in [920., 1280.] {
                let at = format!("{} at {w}", language.code());
                let tabs = settled(&ctx, &mut app, w);
                let open = app.window_items().into_iter().find(|i| i.selected).unwrap();
                assert!(tabs.iter().any(|(key, _)| Some(key) == open.key.as_ref()));
                let (_, end) = bar(&ctx, &mut app, w, vec![]);
                assert!(end <= w - 144. - 30., "{at}: {end}");
                for (i, (key, b)) in tabs.iter().enumerate() {
                    let next = tabs.get(i + 1).map_or(end - PLUS, |(_, b)| b.left());
                    assert!(b.width() > 20. && b.right() < next, "{at}: {key}");
                    app.desk.tabs.closed.clear();
                    // The middle button acts on the tab itself.
                    for pressed in [true, false] {
                        let events = vec![
                            Event::PointerMoved(b.center()),
                            Event::PointerButton {
                                pos: b.center(),
                                button: PointerButton::Middle,
                                pressed,
                                modifiers: Modifiers::NONE,
                            },
                        ];
                        if Some(key) != open.key.as_ref() {
                            places(&ctx, &mut app, w, events);
                        }
                    }
                    let hit = app.desk.tabs.closed.contains(key);
                    let closes = !key.is_empty() && Some(key) != open.key.as_ref();
                    assert_eq!(hit, closes, "{at}: {key}");
                    app.desk.tabs.closed.clear();
                    settled(&ctx, &mut app, w);
                }
            }
        }
        crate::i18n::Language::English.activate();
    }

    #[test]
    fn closing_the_studio_keeps_its_view_and_back_opens_its_tab_again() {
        let mut app = workspace();
        let key = module_key(Screen::GamerRoom);
        app.go(Screen::GamerRoom);
        app.open_ambient_tab();
        let view = app.room_scroll_key();
        app.go(Screen::LightingScenes);
        let open = app.window_items().into_iter().find(|i| i.selected).unwrap();
        assert_eq!(open.key.as_ref(), Some(&key));
        app.close_active_tab(key.clone());
        assert_eq!(app.page, Screen::Dashboard);
        assert!(
            app.window_items()
                .iter()
                .all(|i| i.key.as_ref() != Some(&key))
        );
        app.jump(false);
        assert_eq!(app.page, Screen::LightingScenes);
        assert!(
            app.window_items()
                .iter()
                .any(|i| i.selected && i.key.as_ref() == Some(&key))
        );
        assert!(app.desk.tabs.closed.is_empty());
        app.go(Screen::GamerRoom);
        assert_eq!(app.room_scroll_key(), view);
    }

    #[test]
    fn the_tab_menu_works_from_the_keyboard() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let mut id = Id::NULL;
        let mut frame = |app: &mut App, events| {
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(rect(Pos2::ZERO, 0., 0., 1280., 630.)),
                    events,
                    ..Default::default()
                },
                |ui| {
                    id = ui.id().with("choose-tabs");
                    app.workspace_tabs(ui, Pos2::ZERO, 1280.);
                },
            );
            id
        };
        app.desk.tabs.close(module_key(Screen::GamerRoom));
        app.desk.tabs.close(module_key(Screen::Macro));
        let plus = frame(&mut app, vec![]);
        ctx.memory_mut(|m| m.request_focus(plus));
        frame(&mut app, vec![]);
        frame(&mut app, key(Key::Enter));
        for _ in 0..3 {
            frame(&mut app, vec![]);
        }
        frame(&mut app, key(Key::ArrowDown));
        frame(&mut app, vec![]);
        frame(&mut app, key(Key::Enter));
        assert_eq!(app.page, Screen::Macro);
        assert_eq!(app.desk.tabs.closed.len(), 1);
        frame(&mut app, vec![]);
        ctx.memory_mut(|m| m.request_focus(plus));
        frame(&mut app, vec![]);
        frame(&mut app, key(Key::Enter));
        for _ in 0..3 {
            frame(&mut app, vec![]);
        }
        frame(&mut app, key(Key::Escape));
        frame(&mut app, vec![]);
        assert!(!Popup::is_id_open(&ctx, menu_id()));
        assert_eq!(ctx.memory(|m| m.focused()), Some(plus));
    }

    #[test]
    fn the_tab_button_leaves_room_to_drag_the_smallest_window() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.hardware.discovered(Ok(vec![0xc0, 0xbe, 0xc4, 0xa8]));
        for page in [Screen::Dashboard, Screen::GamerRoom, Screen::Settings] {
            app.go(page);
            for w in [920., 1280.] {
                let (_, x) = bar(&ctx, &mut app, w, vec![]);
                assert!(x <= w - 144. - 30., "{page:?} {w} {x}");
            }
        }
    }

    #[test]
    fn closing_a_device_keeps_the_card_and_follows_the_model_across_transports() {
        let mut app = workspace();
        app.hardware.discovered(Ok(vec![0xc0]));
        app.open_product(0xc0);
        let active = app.window_items().into_iter().find(|i| i.selected).unwrap();
        app.close_active_tab(active.key.unwrap());
        assert_eq!(app.page, Screen::Dashboard);
        assert_eq!(device_pids(&app.hardware), [0xc0]);
        assert_eq!(app.window_items().len(), 5);
        app.hardware.discovered(Ok(vec![0xc1]));
        assert_eq!(app.window_items().len(), 5);
        app.open_product(0xc1);
        assert_eq!(app.window_items().len(), 6);
        assert!(app.desk.tabs.closed.is_empty());
    }

    #[test]
    fn closing_a_disconnected_unit_leaves_the_primary_tab_and_other_unit_alone() {
        let mut app = workspace();
        let pid = 0xc4;
        let second = crate::catalog::units::Unit::new(pid, b"second", 2);
        app.devices.current = Some((second, 2));
        app.devices.primary = vec![pid];
        app.open_product(pid);
        let primary = Item::device(pid, false).key.unwrap();
        app.desk.tabs.close(primary.clone());
        let selected = app.window_items().into_iter().find(|i| i.selected).unwrap();
        assert_eq!(
            selected.destination,
            Open::Physical(units::Destination::Device(second, pid))
        );
        assert!(selected.text.ends_with(" (2)"));
        let offline_key = selected.key.unwrap();
        assert_ne!(offline_key, primary);
        assert!(app.desk.tabs.closed.contains(&primary));
        let returned = crate::catalog::units::Unit::new(pid, b"second", 3);
        assert_eq!(
            Item::physical(returned, pid, String::new(), false)
                .key
                .as_ref(),
            Some(&offline_key)
        );
        app.devices.cards.push(units::Card {
            unit: returned,
            pid,
            number: 2,
            status: String::new(),
            charge: None,
        });
        let tabs = app.window_items();
        let mut same_unit = tabs.iter().filter(|i| i.key.as_ref() == Some(&offline_key));
        assert_eq!(same_unit.next().unwrap().destination, selected.destination);
        assert!(same_unit.next().is_none());
        app.close_active_tab(offline_key.clone());
        assert_eq!(app.desk.tabs.closed, BTreeSet::from([offline_key, primary]));
        assert!(app.devices.returning_home());
    }

    #[test]
    fn closing_a_tab_respects_the_unsaved_assignment_prompt() {
        let mut app = workspace();
        app.page = Screen::Customize;
        app.desk.assignment = true;
        app.desk.changes.note(&app.action, None, true, true);
        let active = app.window_items().into_iter().find(|i| i.selected).unwrap();
        app.close_active_tab(active.key.unwrap());
        assert_eq!(app.page, Screen::Customize);
        assert!(app.desk.changes.asking());
        assert!(app.desk.tabs.take_changes().is_none());
    }

    #[test]
    fn long_titles_use_spare_room_without_hiding_another_tab() {
        for (available, width, more) in [(546., 290., 0), (506., 250., 0), (505., 290., 1)] {
            let mut a = Item::device(0x271, true);
            let mut b = Item::device(0x57d, false);
            a.width = 290.;
            b.width = 250.;
            let (visible, hidden) = split(vec![a, b], available);
            assert_eq!(visible[0].width, width);
            assert_eq!(hidden.len(), more);
            assert!(
                visible.iter().map(|i| i.width + 3.).sum::<f32>() + if more > 0 { 42. } else { 0. }
                    <= available
            );
        }
    }

    #[test]
    fn header_reaches_each_connected_model_without_duplicate_transports() {
        let mut app = workspace();
        app.hardware
            .discovered(Ok(vec![0x46, 0xc0, 0xc1, 0xbe, 0xbf, 0xc4, 0xa8, 0xa7]));
        let mut items = app.window_items();
        assert_eq!(items.len(), 10);
        for item in &mut items {
            item.width = 140.;
            item.selected = item.destination == Open::Device(0xc4);
        }
        let (shown, hidden) = split(items, 770.);
        assert!(shown.iter().any(|i| i.selected));
        assert_eq!(shown.len() + hidden.len(), 10);
        assert!(shown.iter().map(|v| v.width + 3.).sum::<f32>() + 42. <= 770.);
    }
    #[test]
    fn each_tab_opens_where_it_was_left_even_after_its_device_was_away() {
        let mut app = workspace();
        app.go(Screen::General);
        app.window_items();
        app.go(Screen::Modules);
        app.window_items();
        app.open_tab(Open::Module(Screen::Settings));
        assert_eq!(app.page, Screen::General);
        app.open_tab(Open::Module(Screen::Settings));
        assert_eq!(app.page, Screen::Settings);
        app.open_tab(Open::Module(Screen::Dashboard));
        assert_eq!(app.page, Screen::Modules);

        app.hardware.discovered(Ok(vec![0xc4]));
        app.open_performance(&PRODUCTS[&0xc4]);
        let place = app.product.position();
        let open = app.window_items().into_iter().find(|i| i.selected).unwrap();
        app.close_active_tab(open.key.unwrap());
        app.hardware.discovered(Ok(vec![]));
        assert_eq!(app.window_items().len(), 5);
        app.product = Default::default();
        app.desk.positions.clear();
        app.hardware.discovered(Ok(vec![0xc4]));
        assert_eq!(app.window_items().len(), 5);
        app.open_product(0xc4);
        assert_eq!(app.product.position(), place);
    }
    #[test]
    fn the_tab_memory_of_another_build_loads_and_keeps_its_own_parts() {
        // The builds of 24 December used page 19 for Modules.
        let mut saved = serde_json::json!({
            "last": "module-11", "studio_options": {"guide": true},
            "spots": {
                "home": {"page": 19, "device": [0, 0, 0], "macro_tab": 0},
                "module-11": {"page": 17, "device": [0, 0, 0], "macro_tab": 0},
                "future": {"page": "new"}
            }
        });
        let mut app = workspace();
        app.restore_tabs(Memory::read(&saved), true);
        assert_eq!(app.desk.tabs.memory.spots.len(), 2);
        app.reopen_tab();
        assert_eq!(app.page, Screen::General);
        app.open_tab(Open::Module(Screen::Dashboard));
        assert_eq!(app.page, Screen::Dashboard);
        app.window_items();
        app.desk.tabs.memory.write(&mut saved);
        assert_eq!(saved["last"], HOME);
        assert_eq!(saved["spots"]["future"]["page"], "new");
        assert_eq!(saved["studio_options"]["guide"], true);

        let mut odd = serde_json::json!([1]);
        assert!(Memory::read(&odd) == Memory::default());
        app.desk.tabs.memory.write(&mut odd);
        assert!(Memory::read(&odd) == app.desk.tabs.memory);
    }
    #[test]
    fn back_and_forward_restore_a_device_subpage_and_macro_tab() {
        let mut app = workspace();
        app.open_performance(&PRODUCTS[&0xc4]);
        let start = app.product.position();
        app.open_product(0xa7);
        let other = app.product.position();
        app.go(Screen::Macro);
        app.remember_location();
        app.editor.view = 1;
        app.jump(false);
        assert_eq!(app.editor.view, 0);
        app.jump(false);
        assert_eq!(app.product.position(), other);
        app.jump(false);
        assert_eq!(app.hardware.selected, Some(0xc4));
        assert_eq!(app.product.position(), start);
        app.jump(true);
        assert_eq!(app.product.position(), other);
        app.open_product(0xc4);
        assert_eq!(app.product.position(), start);
        assert!(app.desk.forward.is_empty());
        assert!(app.pending.is_none());
        assert!(app.confirmation.is_none());
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn separate_raptor_cards_and_tabs_follow_the_physical_stand() {
    let mut app = App::workspace(&Context::default());
    let pid = crate::catalog::display::FAST;
    app.hardware.discovered(Ok(vec![pid]));
    app.hardware.raptors.usb = vec!["1-1".into(), "1-2".into()];
    assert_eq!(device_tiles(&app.hardware).len(), 2);
    let list = app.window_items();
    assert_eq!(list.len(), 7);
    assert_ne!(list[5].destination, list[6].destination);
    assert_eq!(list[5].text, "RAPTOR 27 (165HZ) (1)");
    assert_eq!(list[6].text, "RAPTOR 27 (165HZ) (2)");
    app.hardware.raptors.usb.remove(0);
    assert_eq!(device_tiles(&app.hardware).len(), 1);
    assert_eq!(app.window_items()[5].key, list[6].key);
    app.desk.tabs.close(list[6].key.clone().unwrap());
    assert_eq!(app.window_items().len(), 5);
    app.hardware.raptors.usb.push("1-3".into());
    let tabs = app.window_items();
    assert_eq!(tabs.len(), 6);
    assert_eq!(tabs[5].key.as_deref(), Some("stand-1-3"));
}
