//! The grid: tiles for the kits and packs, for the folders in the open folder, and for the sounds in it.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::items::{ItemView, ShownItem, add_drag_and_menu, item_of};
use crate::shapes::{Picture, TileLook, TilePictures};
use crate::ui;
use digistiph_core::browse::{Tile, TileTarget};
use digistiph_core::groups::Group;
use digistiph_core::library::{CollectionKind, Sound};
use digistiph_core::{format, names};

type TileMenuCallback = Rc<dyn Fn(&Tile, &gtk::Widget, f64, f64)>;

pub struct Grid {
    pub item_view: Rc<ItemView>,
    pub view: gtk::GridView,
    pub pictures: Rc<TilePictures>,
    /// All cells that GTK has made, to find the one that has the focus.
    cells: RefCell<Vec<glib::WeakRef<gtk::ListItem>>>,
    on_tile_menu: RefCell<Option<TileMenuCallback>>,
}

/// The parts of a cell.
struct CellParts {
    picture: Picture,
    name: gtk::Label,
    star: gtk::Image,
    caption: gtk::Label,
}

fn find_cell_parts(list_item: &gtk::ListItem) -> Option<CellParts> {
    let cell = list_item.child()?;
    let picture = cell.first_child().and_downcast::<Picture>()?;
    let name = picture.next_sibling().and_downcast::<gtk::Label>()?;
    let line = name.next_sibling()?;
    let star = line.first_child().and_downcast::<gtk::Image>()?;
    let caption = star.next_sibling().and_downcast::<gtk::Label>()?;
    Some(CellParts { picture, name, star, caption })
}

/// What stands below a sound's name: its instrument and its length, or what the group is.
fn sound_caption(sound: &Sound, group: Option<&Group>) -> String {
    let length_or_group =
        group.map_or_else(|| sound.seconds.map(format::duration).unwrap_or_default(), names::group_contents);
    let caption_parts = [names::instrument(&sound.instrument), length_or_group];
    caption_parts.into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn tile_caption(tile: &Tile) -> String {
    let count = tn!("count.sounds", tile.sound_count);
    match tile.target {
        TileTarget::Folder(_) => count,
        TileTarget::Collection(_, CollectionKind::Kit) => format!("{} · {count}", t!("kit.kit")),
        TileTarget::Collection(_, CollectionKind::Pack) => format!("{} · {count}", t!("kit.pack")),
    }
}

impl Grid {
    pub fn new() -> Rc<Grid> {
        let view = gtk::GridView::builder().min_columns(1).max_columns(12).build();
        let grid_view = view.clone();
        let item_view = ItemView::new(move |selection| {
            grid_view.set_model(Some(selection));
            (
                grid_view.clone().upcast(),
                Box::new(move |position, flags| grid_view.scroll_to(position, flags, None)),
            )
        });
        let grid = Rc::new(Grid {
            item_view,
            view,
            pictures: TilePictures::new(),
            cells: RefCell::default(),
            on_tile_menu: RefCell::default(),
        });
        grid.view.set_factory(Some(&grid.make_factory()));
        grid
    }

    /// `callback` is called when the user asks for the menu of a folder, kit or pack, with the widget and the place in it.
    pub fn connect_tile_menu_asked(&self, callback: impl Fn(&Tile, &gtk::Widget, f64, f64) + 'static) {
        self.on_tile_menu.replace(Some(Rc::new(callback)));
    }

    fn ask_for_tile_menu(&self, tile: &Tile, widget: &gtk::Widget, x: f64, y: f64) {
        self.item_view.choose_none();
        let on_tile_menu = self.on_tile_menu.borrow().clone();
        if let Some(on_tile_menu) = on_tile_menu {
            on_tile_menu(tile, widget, x, y);
        }
    }

    /// The tile with the focus, and its widget.
    fn focused_tile(&self) -> Option<(Rc<Tile>, gtk::Widget)> {
        let focus = ui::focus_within(&self.view)?;
        let cells = self.cells.borrow();
        let list_item = cells.iter().filter_map(|weak_item| weak_item.upgrade()).find(|list_item| {
            list_item
                .child()
                .is_some_and(|child| child.is_ancestor(&focus) || focus.is_ancestor(&child) || child == focus)
        })?;
        // (If the grid itself has the focus, no tile does, though every cell is inside it.)
        match item_of(&list_item.item()?)? {
            ShownItem::Tile(tile) if focus != self.view => Some((tile, list_item.child()?)),
            _ => None,
        }
    }

    /// Asks for the menu of the tile with the focus. False: there is none.
    pub fn ask_for_tile_menu_at_focus(&self) -> bool {
        let Some((tile, widget)) = self.focused_tile() else { return false };
        self.ask_for_tile_menu(&tile, &widget, 40.0, f64::from(widget.height()) / 2.0);
        true
    }

    fn make_factory(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        let weak = Rc::downgrade(self);
        factory.connect_setup(move |_, item| {
            let (Some(grid), Some(list_item)) = (weak.upgrade(), item.downcast_ref::<gtk::ListItem>()) else {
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
            let caption_label = gtk::Label::builder()
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["dim-label", "caption"])
                .build();
            let line = gtk::Box::builder().spacing(4).halign(gtk::Align::Center).build();
            line.append(&star);
            line.append(&caption_label);
            cell.append(&Picture::new());
            cell.append(&name);
            cell.append(&line);
            let (weak_grid, weak_cell) = (weak.clone(), cell.downgrade());
            add_drag_and_menu(
                &Rc::downgrade(&grid.item_view),
                list_item,
                cell.upcast_ref(),
                move |tile, x, y| {
                    if let (Some(grid), Some(cell)) = (weak_grid.upgrade(), weak_cell.upgrade()) {
                        grid.ask_for_tile_menu(tile, cell.upcast_ref(), x, y);
                    }
                },
            );
            // A click on a tile, which can't be chosen, leaves nothing chosen.
            let click = gtk::GestureClick::builder().button(gdk::BUTTON_PRIMARY).build();
            let (weak_grid, weak_item) = (weak.clone(), list_item.downgrade());
            click.connect_pressed(move |_, _, _, _| {
                let (Some(grid), Some(list_item)) = (weak_grid.upgrade(), weak_item.upgrade()) else {
                    return;
                };
                if matches!(list_item.item().and_then(|object| item_of(&object)), Some(ShownItem::Tile(_))) {
                    grid.item_view.choose_none();
                }
            });
            cell.add_controller(click);
            list_item.set_child(Some(&cell));
            let mut cells = grid.cells.borrow_mut();
            cells.retain(|weak_item| weak_item.upgrade().is_some());
            cells.push(list_item.downgrade());
        });
        let weak = Rc::downgrade(self);
        factory.connect_bind(move |_, item| {
            let (Some(grid), Some(list_item)) = (weak.upgrade(), item.downcast_ref::<gtk::ListItem>()) else {
                return;
            };
            let (Some(cell_parts), Some(item)) =
                (find_cell_parts(list_item), list_item.item().and_then(|object| item_of(&object)))
            else {
                return;
            };
            let (name, caption) = match &item {
                ShownItem::Sound(sound) | ShownItem::GroupMember(sound) => {
                    (sound.name.clone(), sound_caption(sound, None))
                }
                ShownItem::Group(group, _) => {
                    (group.name.clone(), sound_caption(&group.main_sound, Some(group)))
                }
                ShownItem::Tile(tile) => (tile.name.clone(), tile_caption(tile)),
            };
            list_item.set_selectable(item.main_sound().is_some());
            cell_parts.name.set_text(&name);
            let path_text = match item.main_sound() {
                Some(sound) if !sound.folder_text.is_empty() => format!("{} / {name}", sound.folder_text),
                _ => name.clone(),
            };
            cell_parts.name.set_tooltip_text(Some(&path_text));
            cell_parts.caption.set_text(&caption);
            cell_parts.star.set_visible(item.is_favourite());
            list_item.set_accessible_label(&format!("{name}, {caption}"));
            let (look, sound_paths) = match &item {
                ShownItem::Sound(sound) | ShownItem::GroupMember(sound) => {
                    (TileLook::Sound, vec![sound.path.clone()])
                }
                ShownItem::Group(group, _) => (TileLook::Group, vec![group.main_sound.path.clone()]),
                ShownItem::Tile(tile) => match &tile.target {
                    TileTarget::Folder(path) => (TileLook::Folder(path.clone()), tile.preview_paths.clone()),
                    TileTarget::Collection(..) => (TileLook::Collection, tile.preview_paths.clone()),
                },
            };
            grid.pictures.fill_picture(&cell_parts.picture, look, sound_paths);
        });
        let weak = Rc::downgrade(self);
        factory.connect_unbind(move |_, item| {
            let (Some(grid), Some(list_item)) = (weak.upgrade(), item.downcast_ref::<gtk::ListItem>()) else {
                return;
            };
            if let Some(cell_parts) = find_cell_parts(list_item) {
                grid.pictures.stop_loading(&cell_parts.picture);
            }
        });
        factory
    }
}
