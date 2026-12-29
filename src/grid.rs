//! The grid: the folders in the place that shows, the kits and packs, and the sounds, each with its shape.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::items::{Item, Items, add_input, item_of};
use crate::shapes::{Look, Picture, Shapes};
use crate::ui;
use digistiph_core::browse::{Tile, TileTarget};
use digistiph_core::groups::Group;
use digistiph_core::library::{CollectionKind, Sound};
use digistiph_core::{format, names};

type TileMenu = Rc<dyn Fn(&Tile, &gtk::Widget, f64, f64)>;

pub struct Grid {
    pub items: Rc<Items>,
    pub view: gtk::GridView,
    pub shapes: Rc<Shapes>,
    /// The cells there are, to find the one that has the focus.
    cells: RefCell<Vec<glib::WeakRef<gtk::ListItem>>>,
    on_tile_menu: RefCell<Option<TileMenu>>,
}

/// The parts of a cell.
struct Parts {
    picture: Picture,
    name: gtk::Label,
    star: gtk::Image,
    about: gtk::Label,
}

fn parts(item: &gtk::ListItem) -> Option<Parts> {
    let cell = item.child()?;
    let picture = cell.first_child().and_downcast::<Picture>()?;
    let name = picture.next_sibling().and_downcast::<gtk::Label>()?;
    let line = name.next_sibling()?;
    let star = line.first_child().and_downcast::<gtk::Image>()?;
    let about = star.next_sibling().and_downcast::<gtk::Label>()?;
    Some(Parts { picture, name, star, about })
}

/// What stands below a sound's name: its instrument and its length, or what the group is.
fn about_sound(s: &Sound, group: Option<&Group>) -> String {
    let last =
        group.map_or_else(|| s.seconds.map(format::duration).unwrap_or_default(), names::group_contents);
    let what = [names::instrument(&s.instrument), last];
    what.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn about_tile(t: &Tile) -> String {
    let count = tn!("count.sounds", t.sound_count);
    match t.target {
        TileTarget::Folder(_) => count,
        TileTarget::Collection(_, CollectionKind::Kit) => format!("{} · {count}", t!("kit.kit")),
        TileTarget::Collection(_, CollectionKind::Pack) => format!("{} · {count}", t!("kit.pack")),
    }
}

impl Grid {
    pub fn new() -> Rc<Grid> {
        let view = gtk::GridView::builder().min_columns(1).max_columns(12).build();
        let v = view.clone();
        let items = Items::new(move |selection| {
            v.set_model(Some(selection));
            (v.clone().upcast(), Box::new(move |to, how| v.scroll_to(to, how, None)))
        });
        let grid = Rc::new(Grid {
            items,
            view,
            shapes: Shapes::new(),
            cells: RefCell::default(),
            on_tile_menu: RefCell::default(),
        });
        grid.view.set_factory(Some(&grid.factory()));
        grid
    }

    /// The menu of a folder, kit or pack is asked for, at a place in a widget.
    pub fn connect_tile_menu(&self, f: impl Fn(&Tile, &gtk::Widget, f64, f64) + 'static) {
        self.on_tile_menu.replace(Some(Rc::new(f)));
    }

    fn ask_tile_menu(&self, tile: &Tile, at: &gtk::Widget, x: f64, y: f64) {
        self.items.choose_none();
        let f = self.on_tile_menu.borrow().clone();
        if let Some(f) = f {
            f(tile, at, x, y);
        }
    }

    /// The tile with the focus, and its widget.
    fn focused_tile(&self) -> Option<(Rc<Tile>, gtk::Widget)> {
        let focus = ui::focus_in(&self.view)?;
        let cells = self.cells.borrow();
        let item = cells.iter().filter_map(|c| c.upgrade()).find(|c| {
            c.child()
                .is_some_and(|child| child.is_ancestor(&focus) || focus.is_ancestor(&child) || child == focus)
        })?;
        // (All cells are in the grid itself, which has the focus while it is empty.)
        match item_of(&item.item()?)? {
            Item::Tile(tile) if focus != self.view => Some((tile, item.child()?)),
            _ => None,
        }
    }

    /// Asks for the menu of the tile with the focus. False: there is none.
    pub fn menu_at_focus(&self) -> bool {
        let Some((tile, at)) = self.focused_tile() else { return false };
        self.ask_tile_menu(&tile, &at, 40.0, f64::from(at.height()) / 2.0);
        true
    }

    fn factory(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        let weak = Rc::downgrade(self);
        factory.connect_setup(move |_, item| {
            let (Some(g), Some(item)) = (weak.upgrade(), item.downcast_ref::<gtk::ListItem>()) else {
                return;
            };
            let cell = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(4)
                .margin_top(8)
                .margin_bottom(8)
                .margin_start(6)
                .margin_end(6)
                .build();
            let name = gtk::Label::builder()
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .max_width_chars(20)
                .build();
            let star = gtk::Image::builder().icon_name("starred-symbolic").pixel_size(12).build();
            star.update_property(&[gtk::accessible::Property::Label(&t!("column.favourite"))]);
            let about = gtk::Label::builder()
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["dim-label", "caption"])
                .build();
            let line = gtk::Box::builder().spacing(4).halign(gtk::Align::Center).build();
            line.append(&star);
            line.append(&about);
            cell.append(&Picture::new());
            cell.append(&name);
            cell.append(&line);
            let (w, at) = (weak.clone(), cell.downgrade());
            add_input(&Rc::downgrade(&g.items), item, cell.upcast_ref(), move |tile, x, y| {
                if let (Some(g), Some(cell)) = (w.upgrade(), at.upgrade()) {
                    g.ask_tile_menu(tile, cell.upcast_ref(), x, y);
                }
            });
            // A click on a tile, which can't be chosen, leaves nothing chosen.
            let click = gtk::GestureClick::builder().button(gdk::BUTTON_PRIMARY).build();
            let (w, at) = (weak.clone(), item.downgrade());
            click.connect_pressed(move |_, _, _, _| {
                let (Some(g), Some(item)) = (w.upgrade(), at.upgrade()) else { return };
                if matches!(item.item().and_then(|o| item_of(&o)), Some(Item::Tile(_))) {
                    g.items.choose_none();
                }
            });
            cell.add_controller(click);
            item.set_child(Some(&cell));
            let mut cells = g.cells.borrow_mut();
            cells.retain(|c| c.upgrade().is_some());
            cells.push(item.downgrade());
        });
        let weak = Rc::downgrade(self);
        factory.connect_bind(move |_, item| {
            let (Some(g), Some(item)) = (weak.upgrade(), item.downcast_ref::<gtk::ListItem>()) else {
                return;
            };
            let (Some(p), Some(of)) = (parts(item), item.item().and_then(|o| item_of(&o))) else { return };
            let (name, about) = match &of {
                Item::Sound(s) | Item::Part(s) => (s.name.clone(), about_sound(s, None)),
                Item::Group(g, _) => (g.name.clone(), about_sound(&g.main_sound, Some(g))),
                Item::Tile(t) => (t.name.clone(), about_tile(t)),
            };
            item.set_selectable(of.sound().is_some());
            p.name.set_text(&name);
            let place = match of.sound() {
                Some(s) if !s.folder.is_empty() => format!("{} / {name}", s.folder),
                _ => name.clone(),
            };
            p.name.set_tooltip_text(Some(&place));
            p.about.set_text(&about);
            p.star.set_visible(of.is_favourite());
            item.set_accessible_label(&format!("{name}, {about}"));
            let (look, sounds) = match &of {
                Item::Sound(s) | Item::Part(s) => (Look::Sound, vec![s.path.clone()]),
                Item::Group(g, _) => (Look::Group, vec![g.main_sound.path.clone()]),
                Item::Tile(t) => match &t.target {
                    TileTarget::Folder(path) => (Look::Folder(path.clone()), t.preview_paths.clone()),
                    TileTarget::Collection(..) => (Look::Collection, t.preview_paths.clone()),
                },
            };
            g.shapes.show(&p.picture, look, sounds);
        });
        let weak = Rc::downgrade(self);
        factory.connect_unbind(move |_, item| {
            let (Some(g), Some(item)) = (weak.upgrade(), item.downcast_ref::<gtk::ListItem>()) else {
                return;
            };
            if let Some(p) = parts(item) {
                g.shapes.forget(&p.picture);
            }
        });
        factory
    }
}
