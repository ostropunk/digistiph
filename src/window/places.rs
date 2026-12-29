//! What the window shows of where things are: the way to the folder, the grid's tiles, and the menus of both.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use super::{Data, This, Window};
use crate::browse::{self, Filter};
use crate::items::{Item, Items, Place, Tile};
use crate::library::{Collection, Sound};
use crate::{fsx, settings, ui};

/// The names on the way get no longer than this.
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
        let chosen = before.chosen();
        self.show();
        now.choose(&chosen);
        before.set(vec![], true);
        now.focus();
    }

    /// The grid's items: the folders in the one that shows, the kits and packs, and its sounds. A search finds
    /// sounds, wherever they are.
    pub(super) fn grid_items(&self, data: &Data, filter: &Filter, sounds: Vec<Arc<Sound>>) -> Vec<Item> {
        if !filter.text.is_empty() {
            return sounds.into_iter().map(Item::Sound).collect();
        }
        let (folders, own) = browse::in_folder(&sounds, filter.folder.as_deref(), &data.roots);
        let of_collection = |c: &Collection| Tile {
            place: Place::Collection(c.id, c.kind),
            name: c.name.clone(),
            count: c.count,
            previews: data.previews.get(&c.id).cloned().unwrap_or_default(),
        };
        let collections = data.collections.iter().filter(|_| filter.is_empty()).map(of_collection);
        let folders = folders.into_iter().map(|f| Tile {
            place: Place::Folder(f.path),
            name: f.name,
            count: f.count,
            previews: f.previews,
        });
        let tiles = collections.chain(folders).map(|t| Item::Tile(Rc::new(t)));
        tiles.chain(own.into_iter().map(Item::Sound)).collect()
    }

    /// Shows the way to the folder: each one on it is a button, but for the last.
    pub(super) fn show_way(self: &This, folder: Option<&Path>, roots: &[PathBuf]) {
        let way = folder.map(|f| browse::way_to(f, roots)).unwrap_or_default();
        // (An only library folder is where the library begins.)
        let way = if roots.len() == 1 && !way.is_empty() { &way[1..] } else { &way[..] };
        if self.way.borrow().as_deref() == Some(way) {
            return;
        }
        self.way.replace(Some(way.to_vec()));
        self.way_box.remove_all();
        let names = std::iter::once((t!("window.library"), None))
            .chain(way.iter().map(|p| (fsx::name_of(p), Some(p.clone()))));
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
            if i == way.len() {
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

    /// Shows this folder, or the whole library, and puts the focus in it: on the folder it came from, if that
    /// is in it.
    pub(super) fn go_to(self: &This, folder: Option<PathBuf>) {
        let from = self.filter.borrow().folder.clone();
        let filter = Filter { folder: folder.clone(), ..self.filter.borrow().clone() };
        self.set_filter(filter);
        let below = |from: PathBuf| {
            let is_below = |p: &Path| folder.as_ref().is_none_or(|f| p != f && p.starts_with(f));
            from.ancestors().filter(|p| is_below(p)).map(|p| Place::Folder(p.to_path_buf())).collect()
        };
        let places: Vec<Place> = from.map(below).unwrap_or_default();
        let items = self.items();
        if !items.focus_tile(|t| places.contains(&t.place)) {
            items.focus_first();
        }
    }

    /// Goes to the folder that this one is in.
    pub(super) fn go_up(self: &This) {
        let way = self.way.borrow().clone().unwrap_or_default();
        if !way.is_empty() {
            self.go_to(way.len().checked_sub(2).map(|i| way[i].clone()));
        }
    }

    pub(super) fn open_place(self: &This, place: &Place) {
        match place {
            Place::Folder(path) => self.go_to(Some(path.clone())),
            Place::Collection(id, _) => self.open_collection(*id),
        }
    }

    /// The kit or pack that a menu or key is about: the tile whose menu is open, or the open one.
    pub(super) fn meant_collection(&self) -> Option<Collection> {
        match &*self.menu_on.borrow() {
            Some(Place::Collection(id, _)) => {
                self.data.borrow().collections.iter().find(|c| c.id == *id).cloned()
            }
            _ => self.panel.open.borrow().clone(),
        }
    }

    /// The folder that a menu is about: the tile's, or that of the first chosen sound.
    pub(super) fn meant_folder(&self) -> Option<PathBuf> {
        if let Some(Place::Folder(path)) = &*self.menu_on.borrow() {
            return Some(path.clone());
        }
        self.items().first_chosen().1.and_then(|s| s.path.parent().map(Path::to_path_buf))
    }

    pub(super) fn open_meant(self: &This) {
        let place = self.menu_on.borrow().clone();
        if let Some(place) = place {
            self.open_place(&place);
        }
    }

    /// The menu of a folder, kit or pack in the grid.
    pub(super) fn show_tile_menu(self: &This, tile: &Tile, at: &gtk::Widget, x: f64, y: f64) {
        let menu = gio::Menu::new();
        let section = |items: &[(String, &str)]| menu.append_section(None, &ui::menu(items));
        section(&[(t!("menu.open"), "win.open-tile")]);
        match &tile.place {
            Place::Folder(path) => {
                let has_sounds =
                    self.data.borrow().sounds.iter().any(|s| s.path.parent() == Some(path.as_path()));
                if has_sounds {
                    section(&[(t!("menu.kit_of_this"), "win.kit-from-folder")]);
                }
                section(&[
                    (t!("menu.open_this"), "win.open-folder"),
                    (t!("menu.leave_this_out"), "win.leave-out"),
                ]);
            }
            Place::Collection(..) => {
                section(&[(t!("menu.rename"), "win.rename-kit"), (t!("menu.delete"), "win.delete-kit")])
            }
        }
        self.pop_up(&menu, at, x, y, Some(tile.place.clone()));
    }

    /// Opens a menu at a place in `widget`. `on`: the tile it is about.
    pub(super) fn pop_up(
        self: &This,
        menu: &gio::Menu,
        widget: &gtk::Widget,
        x: f64,
        y: f64,
        on: Option<Place>,
    ) {
        self.menu_on.replace(on);
        let popover = gtk::PopoverMenu::from_model(Some(menu));
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        popover.set_parent(&self.pages);
        let point = widget
            .compute_point(&self.pages, &gtk::graphene::Point::new(x as f32, y as f32))
            .unwrap_or_else(|| gtk::graphene::Point::new(40.0, 40.0));
        popover.set_pointing_to(Some(&gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1)));
        // Gone once its action has run; the focus goes back to where it was, unless the action asks something.
        let before = ui::focus_in(&self.pages).map(|f| f.downgrade());
        let weak = Rc::downgrade(self);
        popover.connect_closed(move |p| {
            let (p, weak, before) = (p.clone(), weak.clone(), before.clone());
            glib::idle_add_local_once(move || {
                p.unparent();
                let Some(w) = weak.upgrade() else { return };
                let is_tile = w.menu_on.take().is_some();
                if w.window.visible_dialog().is_some() {
                    return;
                }
                let is_back = is_tile && before.and_then(|b| b.upgrade()).is_some_and(|b| b.grab_focus());
                if !is_back {
                    w.items().focus();
                }
            });
        });
        popover.popup();
        // (Its first size is a little too small for all of its rows.)
        let p = popover.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(p) = p.upgrade() {
                p.queue_resize();
                p.present();
            }
        });
    }
}
