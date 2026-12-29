//! Where the user is in the library: the path of folders above the sounds, the tiles of folders, kits and packs in
//! the grid, opening and closing groups, and the pop-up menus.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use super::{Data, This, Window};
use crate::items::{Item, Items};
use crate::ui;
use digistiph_core::browse::{self, Filter, SortBy, Tile, TileTarget};
use digistiph_core::library::{Collection, Sound};
use digistiph_core::{fsx, groups, settings};

/// The most characters of a folder's or group's name in the path above the sounds. A longer name is shortened.
const LONGEST_NAME: i32 = 28;

impl Window {
    /// The list or the grid, whichever shows.
    pub(super) fn items(&self) -> &Rc<Items> {
        if self.is_on("grid") { &self.grid.items } else { &self.list.items }
    }

    pub(super) fn set_grid(self: &This, on: bool) {
        settings::set_shows_grid(on);
        let (now, before) =
            if on { (&self.grid.items, &self.list.items) } else { (&self.list.items, &self.grid.items) };
        // (A group that was opened in the grid is also open in the list, where its sounds are below its name.)
        if let Some(id) = self.filter.borrow_mut().group.take() {
            self.open_groups.borrow_mut().insert(id);
        }
        self.show();
        now.choose_as(before);
        self.set_instrument(now.chosen_group());
        before.set(vec![], true);
        now.focus();
    }

    pub(super) fn set_groups(self: &This, on: bool) {
        settings::set_shows_groups(on);
        let filter = self.filter.borrow().clone();
        if filter.group.is_some() {
            self.set_filter(Filter { group: None, ..filter });
        } else {
            self.show();
        }
    }

    /// The items that show these sounds. Files that are notes or formats of the same sound become one group, unless
    /// the user shows every file. In the list, the sounds of an open group follow it.
    pub(super) fn rows(&self, data: &Data, filter: &Filter, sounds: Vec<Arc<Sound>>) -> Vec<Item> {
        if filter.group.is_some() || !self.is_on("groups") {
            return sounds.into_iter().map(Item::Sound).collect();
        }
        let rows = data.groups.rows(sounds);
        let (by, reverse) = self.list.sort();
        let rows = if by == SortBy::Name { browse::place_multisamples(rows, reverse) } else { rows };
        let open = self.open_groups.borrow();
        if open.is_empty() || self.is_on("grid") {
            return rows.into_iter().map(Item::from).collect();
        }
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            match Item::from(row) {
                Item::Group(group, _) if open.contains(&group.id) => {
                    let mut parts = group.sounds.clone();
                    self.sort_parts(&mut parts);
                    items.push(Item::Group(group, true));
                    items.extend(parts.into_iter().map(Item::Part));
                }
                item => items.push(item),
            }
        }
        items
    }

    /// Puts the sounds of a group in the order that the user has chosen for the list. If that is by name, they stay
    /// in the group's own order, which is by note.
    pub(super) fn sort_parts(&self, sounds: &mut [Arc<Sound>]) {
        match self.list.sort() {
            (SortBy::Name, false) => {}
            (SortBy::Name, true) => sounds.reverse(),
            (by, reverse) => browse::sort_sounds(sounds, by, reverse),
        }
    }

    /// Opens a group in the list, or closes it.
    fn fold(self: &This, id: &groups::GroupId) {
        let was_open = self.open_groups.borrow_mut().remove(id);
        let find = |i: &Item| i.group().filter(|g| g.id == *id).map(|g| g.sounds.clone());
        let mut parts = self.list.items.find(find).filter(|_| !was_open);
        if let Some(parts) = &mut parts {
            self.sort_parts(parts);
            self.open_groups.borrow_mut().insert(id.clone());
        }
        self.list.items.fold(id, parts);
        self.set_instrument(self.list.items.chosen_group());
    }

    /// For the right and left arrow keys in the list: opens or closes the chosen group. If one of its sounds is
    /// chosen, the left key goes up to the group. Gives false if the key had nothing to do.
    pub(super) fn fold_by_key(self: &This, opens: bool) -> bool {
        if self.is_on("grid") {
            return false;
        }
        match self.items().only_chosen() {
            Some((_, Item::Group(group, is_open))) if is_open != opens => self.fold(&group.id),
            Some((at, Item::Part(_))) if !opens => self.items().choose_group_above(at),
            _ => return false,
        }
        true
    }

    /// The items in the grid: the kits and packs, the folders inside the open folder, and the sounds directly in it.
    /// With a search, only sounds show, also those in folders further down.
    pub(super) fn grid_items(&self, data: &Data, filter: &Filter, sounds: Vec<Arc<Sound>>) -> Vec<Item> {
        if !filter.search_text.is_empty() || filter.group.is_some() {
            return self.rows(data, filter, sounds);
        }
        let (folders, own) = browse::folder_contents(&sounds, filter.folder.as_deref(), &data.roots);
        let of_collection = |c: &Collection| Tile {
            target: TileTarget::Collection(c.id, c.kind),
            name: c.name.clone(),
            sound_count: c.sound_count,
            preview_paths: data.previews.get(&c.id).cloned().unwrap_or_default(),
        };
        let collections = data.collections.iter().filter(|_| filter.is_empty()).map(of_collection);
        let tiles = collections.chain(folders).map(|t| Item::Tile(Rc::new(t)));
        tiles.chain(self.rows(data, filter, own)).collect()
    }

    /// Shows the path from the library to the open folder or group. Each step is a button, except the last.
    pub(super) fn show_way(self: &This, folder: Option<&Path>, roots: &[PathBuf], group: Option<&str>) {
        let way = folder.map(|f| browse::folders_down_to(f, roots)).unwrap_or_default();
        // (If the library has only one folder, the step "Library" stands for it.)
        let way = if roots.len() == 1 && !way.is_empty() { &way[1..] } else { &way[..] };
        let new = Some((way.to_vec(), group.map(str::to_owned)));
        if *self.way.borrow() == new {
            return;
        }
        self.way.replace(new);
        self.way_box.remove_all();
        let names = std::iter::once((t!("window.library"), None))
            .chain(way.iter().map(|p| (fsx::name_of(p), Some(p.clone()))))
            .chain(group.map(|name| (name.to_owned(), None)));
        let last = way.len() + usize::from(group.is_some());
        for (i, (name, folder)) in names.enumerate() {
            if i > 0 {
                let arrow = gtk::Label::builder().label("›").css_classes(["dim-label"]).build();
                self.way_box.append(&arrow);
            }
            let label = gtk::Label::builder()
                .label(&name)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .max_width_chars(LONGEST_NAME)
                .build();
            if i == last {
                label.add_css_class("heading");
                label.set_margin_start(6);
                self.way_box.append(&label);
                continue;
            }
            label.add_css_class("dim-label");
            let button = gtk::Button::builder().child(&label).css_classes(["flat"]).build();
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(w) = weak.upgrade() {
                    w.go_to(folder.clone());
                }
            });
            self.way_box.append(&button);
        }
    }

    /// Shows this folder, or the whole library if None. The focus goes to the folder that the user came from, if
    /// that is inside this one, and else to the first item.
    pub(super) fn go_to(self: &This, folder: Option<PathBuf>) {
        let from = self.filter.borrow().folder.clone();
        let filter = Filter { folder: folder.clone(), group: None, ..self.filter.borrow().clone() };
        self.set_filter(filter);
        let below = |from: PathBuf| {
            let is_below = |p: &Path| folder.as_ref().is_none_or(|f| p != f && p.starts_with(f));
            from.ancestors().filter(|p| is_below(p)).map(|p| TileTarget::Folder(p.to_path_buf())).collect()
        };
        let places: Vec<TileTarget> = from.map(below).unwrap_or_default();
        let items = self.items();
        if !items.focus_on(|i| matches!(i, Item::Tile(t) if places.contains(&t.target))) {
            items.focus_first();
        }
    }

    /// Opens a group. In the list its sounds show below it, and if it was open already it is closed. In the grid its
    /// sounds show instead of the folder.
    pub(super) fn open_group(self: &This, id: groups::GroupId) {
        if !self.is_on("grid") {
            return self.fold(&id);
        }
        let filter = Filter { group: Some(id), ..self.filter.borrow().clone() };
        self.set_filter(filter);
        self.items().focus();
    }

    /// Closes the open group in the grid. If none is open, goes to the folder that this one is in.
    pub(super) fn go_up(self: &This) {
        let filter = self.filter.borrow().clone();
        if let Some(id) = filter.group {
            self.set_filter(Filter { group: None, ..filter });
            self.items().focus_on(|i| matches!(i, Item::Group(g, _) if g.id == id));
            return;
        }
        let way = self.way.borrow().as_ref().map(|(way, _)| way.clone()).unwrap_or_default();
        if !way.is_empty() {
            self.go_to(way.len().checked_sub(2).map(|i| way[i].clone()));
        }
    }

    pub(super) fn open_place(self: &This, place: &TileTarget) {
        match place {
            TileTarget::Folder(path) => self.go_to(Some(path.clone())),
            TileTarget::Collection(id, _) => self.open_collection(*id),
        }
    }

    /// The menu of a folder, kit or pack in the grid.
    pub(super) fn show_tile_menu(self: &This, tile: &Tile, at: &gtk::Widget, x: f64, y: f64) {
        let menu = gio::Menu::new();
        let section = |items: &[(String, String)]| menu.append_section(None, &ui::menu(items));
        match &tile.target {
            TileTarget::Folder(path) => {
                let Some(folder) = path.to_str() else { return };
                let on = |action: &str| ui::action_on(action, &folder);
                section(&[(t!("menu.open"), on("win.go-to"))]);
                let has_sounds =
                    self.data.borrow().sounds.iter().any(|s| s.path.parent() == Some(path.as_path()));
                if has_sounds {
                    section(&[(t!("menu.kit_of_this"), on("win.kit-from-folder"))]);
                }
                section(&[
                    (t!("menu.open_this"), on("win.open-folder")),
                    (t!("menu.leave_this_out"), on("win.leave-out")),
                ]);
            }
            TileTarget::Collection(id, _) => {
                let on = |action: &str| ui::action_on(action, id);
                section(&[(t!("menu.open"), on("win.open-kit"))]);
                section(&[
                    (t!("menu.rename"), on("win.rename-kit")),
                    (t!("menu.delete"), on("win.delete-kit")),
                ]);
            }
        }
        self.pop_up(&menu, at, x, y);
    }

    /// Opens a pop-up menu at the point `x`, `y` in `widget`.
    pub(super) fn pop_up(self: &This, menu: &gio::Menu, widget: &gtk::Widget, x: f64, y: f64) {
        let popover = gtk::PopoverMenu::from_model(Some(menu));
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        popover.set_parent(&self.pages);
        let point = widget
            .compute_point(&self.pages, &gtk::graphene::Point::new(x as f32, y as f32))
            .unwrap_or_else(|| gtk::graphene::Point::new(40.0, 40.0));
        popover.set_pointing_to(Some(&gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1)));
        // The menu is removed once its action has run. The focus then goes back to where it was, unless the action
        // has opened a dialog or shows another folder.
        let before = gtk::prelude::GtkWindowExt::focus(&self.window).map(|f| f.downgrade());
        let filter = self.filter.borrow().clone();
        let weak = Rc::downgrade(self);
        popover.connect_closed(move |p| {
            let (p, weak, before, filter) = (p.clone(), weak.clone(), before.clone(), filter.clone());
            glib::idle_add_local_once(move || {
                p.unparent();
                let Some(w) = weak.upgrade() else { return };
                if w.window.visible_dialog().is_some() || *w.filter.borrow() != filter {
                    return;
                }
                // (The list may have changed, and then the old row's widget shows another item. So the focus goes to
                // the chosen item and not to the widget.)
                let in_items = |b: &gtk::Widget| b.is_ancestor(&w.items().view);
                let before = before.and_then(|b| b.upgrade());
                let is_row = before.as_ref().is_some_and(in_items) && w.items().only_chosen().is_some();
                if is_row || !before.is_some_and(|b| b.is_mapped() && b.grab_focus()) {
                    w.items().focus_again();
                }
            });
        });
        popover.popup();
        // (GTK first makes the menu a little too small for all of its rows.)
        let p = popover.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(p) = p.upgrade() {
                p.queue_resize();
                p.present();
            }
        });
    }
}
