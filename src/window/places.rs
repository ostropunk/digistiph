//! Where the user is in the library: the path of folders above the sounds, the tiles of folders, kits and packs in
//! the grid, opening and closing groups, and the pop-up menus.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use super::{LibraryData, This, Window};
use crate::items::{ItemView, ShownItem};
use crate::ui;
use digistiph_core::browse::{self, Filter, SortBy, Tile, TileTarget};
use digistiph_core::library::{Collection, Sound};
use digistiph_core::{fsx, groups, settings};

/// The most characters of a folder's or group's name in the path above the sounds. A longer name is shortened.
const MAX_NAME_CHARS: i32 = 28;

impl Window {
    /// The list or the grid, whichever shows.
    pub(super) fn visible_items(&self) -> &Rc<ItemView> {
        if self.is_action_on("grid") { &self.grid.item_view } else { &self.list.item_view }
    }

    pub(super) fn set_grid(self: &This, is_on: bool) {
        settings::set_shows_grid(is_on);
        let (shown_items, hidden_items) = if is_on {
            (&self.grid.item_view, &self.list.item_view)
        } else {
            (&self.list.item_view, &self.grid.item_view)
        };
        // (A group that was opened in the grid is also open in the list, where its sounds are below its name.)
        if let Some(id) = self.filter.borrow_mut().group.take() {
            self.open_groups.borrow_mut().insert(id);
        }
        self.show_sounds();
        shown_items.choose_same_as(hidden_items);
        self.set_played_group(shown_items.chosen_group());
        hidden_items.show_items(vec![], true);
        shown_items.focus_chosen_or_first();
    }

    pub(super) fn set_groups(self: &This, is_on: bool) {
        settings::set_shows_groups(is_on);
        let filter = self.filter.borrow().clone();
        if filter.group.is_some() {
            self.set_filter(Filter { group: None, ..filter });
        } else {
            self.show_sounds();
        }
    }

    /// The items that show these sounds. Files that are notes or formats of the same sound become one group, unless
    /// the user shows every file. In the list, the sounds of an open group follow it.
    pub(super) fn sound_rows(
        &self,
        data: &LibraryData,
        filter: &Filter,
        sounds: Vec<Arc<Sound>>,
    ) -> Vec<ShownItem> {
        if filter.group.is_some() || !self.is_action_on("groups") {
            return sounds.into_iter().map(ShownItem::Sound).collect();
        }
        let rows = data.groups.rows(sounds);
        let (by, reverse) = self.list.sort_order();
        let rows = if by == SortBy::Name { browse::place_multisamples(rows, reverse) } else { rows };
        let open_groups = self.open_groups.borrow();
        if open_groups.is_empty() || self.is_action_on("grid") {
            return rows.into_iter().map(ShownItem::from).collect();
        }
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            match ShownItem::from(row) {
                ShownItem::Group(group, _) if open_groups.contains(&group.id) => {
                    let mut parts = group.sounds.clone();
                    self.sort_parts(&mut parts);
                    items.push(ShownItem::Group(group, true));
                    items.extend(parts.into_iter().map(ShownItem::GroupMember));
                }
                item => items.push(item),
            }
        }
        items
    }

    /// Puts the sounds of a group in the order that the user has chosen for the list. If that is by name, they stay
    /// in the group's own order, which is by note.
    pub(super) fn sort_parts(&self, sounds: &mut [Arc<Sound>]) {
        match self.list.sort_order() {
            (SortBy::Name, false) => {}
            (SortBy::Name, true) => sounds.reverse(),
            (by, reverse) => browse::sort_sounds(sounds, by, reverse),
        }
    }

    /// Opens a group in the list, or closes it.
    fn toggle_group_in_list(self: &This, id: &groups::GroupId) {
        let was_open = self.open_groups.borrow_mut().remove(id);
        let find_sounds =
            |item: &ShownItem| item.group().filter(|group| group.id == *id).map(|group| group.sounds.clone());
        let mut parts = self.list.item_view.find_map(find_sounds).filter(|_| !was_open);
        if let Some(parts) = &mut parts {
            self.sort_parts(parts);
            self.open_groups.borrow_mut().insert(id.clone());
        }
        self.list.item_view.open_or_close_group(id, parts);
        self.set_played_group(self.list.item_view.chosen_group());
    }

    /// For the right and left arrow keys in the list: opens or closes the chosen group. If one of its sounds is
    /// chosen, the left key goes up to the group. Gives false if the key had nothing to do.
    pub(super) fn toggle_group_by_key(self: &This, opens: bool) -> bool {
        if self.is_action_on("grid") {
            return false;
        }
        match self.visible_items().only_chosen_item() {
            Some((_, ShownItem::Group(group, is_open))) if is_open != opens => {
                self.toggle_group_in_list(&group.id)
            }
            Some((position, ShownItem::GroupMember(_))) if !opens => {
                self.visible_items().choose_group_above(position)
            }
            _ => return false,
        }
        true
    }

    /// The items in the grid: the kits and packs, the folders inside the open folder, and the sounds directly in it.
    /// With a search, only sounds show, also those in folders further down.
    pub(super) fn grid_items(
        &self,
        data: &LibraryData,
        filter: &Filter,
        sounds: Vec<Arc<Sound>>,
    ) -> Vec<ShownItem> {
        if !filter.search_text.is_empty() || filter.group.is_some() {
            return self.sound_rows(data, filter, sounds);
        }
        let (folders, sounds_here) = browse::folder_contents(&sounds, filter.folder.as_deref(), &data.roots);
        let collection_tile = |collection: &Collection| Tile {
            target: TileTarget::Collection(collection.id, collection.kind),
            name: collection.name.clone(),
            sound_count: collection.sound_count,
            preview_paths: data.previews.get(&collection.id).cloned().unwrap_or_default(),
        };
        let collections = data.collections.iter().filter(|_| filter.is_empty()).map(collection_tile);
        let tiles = collections.chain(folders).map(|tile| ShownItem::Tile(Rc::new(tile)));
        tiles.chain(self.sound_rows(data, filter, sounds_here)).collect()
    }

    /// Shows the path from the library to the open folder or group. Each step is a button, except the last.
    pub(super) fn show_breadcrumbs(
        self: &This,
        folder: Option<&Path>,
        roots: &[PathBuf],
        group: Option<&str>,
    ) {
        let folder_steps = folder.map(|folder| browse::folders_down_to(folder, roots)).unwrap_or_default();
        // (If the library has only one folder, the step "Library" stands for it.)
        let folder_steps =
            if roots.len() == 1 && !folder_steps.is_empty() { &folder_steps[1..] } else { &folder_steps[..] };
        let new_breadcrumbs = Some((folder_steps.to_vec(), group.map(str::to_owned)));
        if *self.breadcrumbs.borrow() == new_breadcrumbs {
            return;
        }
        self.breadcrumbs.replace(new_breadcrumbs);
        self.breadcrumb_box.remove_all();
        let names = std::iter::once((t!("window.library"), None))
            .chain(folder_steps.iter().map(|folder| (fsx::name_of(folder), Some(folder.clone()))))
            .chain(group.map(|name| (name.to_owned(), None)));
        let last_step = folder_steps.len() + usize::from(group.is_some());
        for (i, (name, folder)) in names.enumerate() {
            if i > 0 {
                let arrow = gtk::Label::builder().label("›").css_classes(["dim-label"]).build();
                self.breadcrumb_box.append(&arrow);
            }
            let label = gtk::Label::builder()
                .label(&name)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .max_width_chars(MAX_NAME_CHARS)
                .build();
            if i == last_step {
                label.add_css_class("heading");
                label.set_margin_start(6);
                self.breadcrumb_box.append(&label);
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
            self.breadcrumb_box.append(&button);
        }
    }

    /// Shows this folder, or the whole library if None. The focus goes to the folder that the user came from, if
    /// that is inside this one, and else to the first item.
    pub(super) fn go_to(self: &This, folder: Option<PathBuf>) {
        let from = self.filter.borrow().folder.clone();
        let filter = Filter { folder: folder.clone(), group: None, ..self.filter.borrow().clone() };
        self.set_filter(filter);
        let folders_below = |from: PathBuf| {
            let is_below =
                |path: &Path| folder.as_ref().is_none_or(|folder| path != folder && path.starts_with(folder));
            from.ancestors()
                .filter(|path| is_below(path))
                .map(|path| TileTarget::Folder(path.to_path_buf()))
                .collect()
        };
        let places: Vec<TileTarget> = from.map(folders_below).unwrap_or_default();
        let items = self.visible_items();
        if !items.focus_item(|item| matches!(item, ShownItem::Tile(tile) if places.contains(&tile.target))) {
            items.focus_first_item();
        }
    }

    /// Opens a group. In the list its sounds show below it, and if it was open already it is closed. In the grid its
    /// sounds show instead of the folder.
    pub(super) fn open_group(self: &This, id: groups::GroupId) {
        if !self.is_action_on("grid") {
            return self.toggle_group_in_list(&id);
        }
        let filter = Filter { group: Some(id), ..self.filter.borrow().clone() };
        self.set_filter(filter);
        self.visible_items().focus_chosen_or_first();
    }

    /// Closes the open group in the grid. If none is open, goes to the folder that this one is in.
    pub(super) fn go_up(self: &This) {
        let filter = self.filter.borrow().clone();
        if let Some(id) = filter.group {
            self.set_filter(Filter { group: None, ..filter });
            self.visible_items()
                .focus_item(|item| matches!(item, ShownItem::Group(group, _) if group.id == id));
            return;
        }
        let folder_steps = self
            .breadcrumbs
            .borrow()
            .as_ref()
            .map(|(folder_steps, _)| folder_steps.clone())
            .unwrap_or_default();
        if !folder_steps.is_empty() {
            self.go_to(folder_steps.len().checked_sub(2).map(|i| folder_steps[i].clone()));
        }
    }

    pub(super) fn open_place(self: &This, place: &TileTarget) {
        match place {
            TileTarget::Folder(path) => self.go_to(Some(path.clone())),
            TileTarget::Collection(id, _) => self.open_collection(*id),
        }
    }

    /// The menu of a folder, kit or pack in the grid.
    pub(super) fn show_tile_menu(self: &This, tile: &Tile, tile_widget: &gtk::Widget, x: f64, y: f64) {
        let menu = gio::Menu::new();
        let add_section = |items: &[(String, String)]| menu.append_section(None, &ui::make_menu(items));
        match &tile.target {
            TileTarget::Folder(path) => {
                let Some(folder) = path.to_str() else { return };
                let action_on_folder = |action: &str| ui::action_name_with(action, &folder);
                add_section(&[(t!("menu.open"), action_on_folder("win.go-to"))]);
                let has_sounds =
                    self.data.borrow().sounds.iter().any(|sound| sound.path.parent() == Some(path.as_path()));
                if has_sounds {
                    add_section(&[(t!("menu.kit_of_this"), action_on_folder("win.kit-from-folder"))]);
                }
                add_section(&[
                    (t!("menu.open_this"), action_on_folder("win.open-folder")),
                    (t!("menu.leave_this_out"), action_on_folder("win.leave-out")),
                ]);
            }
            TileTarget::Collection(id, _) => {
                let action_on_collection = |action: &str| ui::action_name_with(action, id);
                add_section(&[(t!("menu.open"), action_on_collection("win.open-kit"))]);
                add_section(&[
                    (t!("menu.rename"), action_on_collection("win.rename-kit")),
                    (t!("menu.delete"), action_on_collection("win.delete-kit")),
                ]);
            }
        }
        self.pop_up(&menu, tile_widget, x, y);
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
        let old_focus = gtk::prelude::GtkWindowExt::focus(&self.window).map(|widget| widget.downgrade());
        let filter = self.filter.borrow().clone();
        let weak = Rc::downgrade(self);
        popover.connect_closed(move |popover| {
            let (popover, weak, old_focus, filter) =
                (popover.clone(), weak.clone(), old_focus.clone(), filter.clone());
            glib::idle_add_local_once(move || {
                popover.unparent();
                let Some(w) = weak.upgrade() else { return };
                if w.window.visible_dialog().is_some() || *w.filter.borrow() != filter {
                    return;
                }
                // (The list may have changed, and then the old row's widget shows another item. So the focus goes to
                // the chosen item and not to the widget.)
                let is_in_items = |widget: &gtk::Widget| widget.is_ancestor(&w.visible_items().view);
                let old_focus = old_focus.and_then(|widget| widget.upgrade());
                let is_row = old_focus.as_ref().is_some_and(is_in_items)
                    && w.visible_items().only_chosen_item().is_some();
                if is_row || !old_focus.is_some_and(|widget| widget.is_mapped() && widget.grab_focus()) {
                    w.visible_items().restore_focus();
                }
            });
        });
        popover.popup();
        // (GTK first makes the menu a little too small for all of its rows.)
        let weak_popover = popover.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(popover) = weak_popover.upgrade() {
                popover.queue_resize();
                popover.present();
            }
        });
    }
}
