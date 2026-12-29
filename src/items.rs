//! What the list and the grid have in common: sounds and tiles in a model, which of them are chosen, the menu
//! and dragging. The model makes a row's object only when the row is on screen, so 60 000 sounds show as
//! quickly as 60.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use adw::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;
use gtk::{gdk, gio, glib};

use crate::ui;
use digistiph_core::browse::Tile;
use digistiph_core::groups::{Group, Row};
use digistiph_core::library::Sound;

/// What is in one place of the list or the grid.
#[derive(Clone, Debug)]
pub enum Item {
    Sound(Arc<Sound>),
    Group(Rc<Group>),
    Tile(Rc<Tile>),
}

impl Item {
    fn is_same(&self, other: &Item) -> bool {
        match (self, other) {
            (Item::Sound(a), Item::Sound(b)) => Arc::ptr_eq(a, b),
            (Item::Group(a), Item::Group(b)) => a == b,
            (Item::Tile(a), Item::Tile(b)) => a == b,
            _ => false,
        }
    }

    /// The sound, or the one that stands for a group.
    pub fn sound(&self) -> Option<&Arc<Sound>> {
        match self {
            Item::Sound(s) => Some(s),
            Item::Group(g) => Some(&g.sound),
            Item::Tile(_) => None,
        }
    }

    /// The sound, or all of a group.
    pub fn sounds(&self) -> &[Arc<Sound>] {
        match self {
            Item::Sound(s) => std::slice::from_ref(s),
            Item::Group(g) => &g.sounds,
            Item::Tile(_) => &[],
        }
    }

    pub fn group(&self) -> Option<&Rc<Group>> {
        if let Item::Group(g) = self { Some(g) } else { None }
    }

    pub fn is_favourite(&self) -> bool {
        !self.sounds().is_empty() && self.sounds().iter().all(|s| s.is_favourite)
    }
}

impl From<Row> for Item {
    fn from(row: Row) -> Item {
        match row {
            Row::One(s) => Item::Sound(s),
            Row::Group(g) => Item::Group(Rc::new(g)),
        }
    }
}

/// The item that an object of the model stands for.
pub fn item_of(object: &glib::Object) -> Option<Item> {
    object.downcast_ref::<glib::BoxedAnyObject>()?.try_borrow::<Item>().ok().map(|i| i.clone())
}

glib::wrapper! {
    pub struct ItemModel(ObjectSubclass<model::ItemModel>) @implements gio::ListModel;
}

mod model {
    use super::*;
    use gio::subclass::prelude::*;

    #[derive(Default)]
    pub struct ItemModel {
        pub items: RefCell<Vec<Item>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ItemModel {
        const NAME: &'static str = "DigistiphItemModel";
        type Type = super::ItemModel;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for ItemModel {}

    impl ListModelImpl for ItemModel {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }

        fn n_items(&self) -> u32 {
            self.items.borrow().len() as u32
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            let item = self.items.borrow().get(position as usize)?.clone();
            Some(glib::BoxedAnyObject::new(item).upcast())
        }
    }
}

type Scroll = Box<dyn Fn(u32, gtk::ListScrollFlags)>;

pub struct Items {
    /// The list or the grid.
    pub view: gtk::Widget,
    model: ItemModel,
    selection: gtk::MultiSelection,
    /// Scrolls the view to a position.
    scroll: Scroll,
    /// The choice is being put back, not made by the user.
    is_restoring: Cell<bool>,
    on_chosen: RefCell<Option<Box<dyn Fn()>>>,
    /// The menu is asked for, at a place in the view.
    on_menu: RefCell<Option<Box<dyn Fn(f64, f64)>>>,
}

impl Items {
    /// `view`: makes the list or the grid for the selection, and what scrolls it.
    pub fn new(view: impl FnOnce(&gtk::MultiSelection) -> (gtk::Widget, Scroll)) -> Rc<Items> {
        let model: ItemModel = glib::Object::new();
        let selection = gtk::MultiSelection::new(Some(model.clone()));
        let (view, scroll) = view(&selection);
        let items = Rc::new(Items {
            view,
            model,
            selection,
            scroll,
            is_restoring: Cell::new(false),
            on_chosen: RefCell::default(),
            on_menu: RefCell::default(),
        });
        let weak = Rc::downgrade(&items);
        items.selection.connect_selection_changed(move |_, _, _| {
            let Some(l) = weak.upgrade().filter(|l| !l.is_restoring.get()) else { return };
            if let Some(f) = l.on_chosen.borrow().as_ref() {
                f();
            }
        });
        items
    }

    pub fn connect_chosen(&self, f: impl Fn() + 'static) {
        self.on_chosen.replace(Some(Box::new(f)));
    }

    pub fn connect_menu(&self, f: impl Fn(f64, f64) + 'static) {
        self.on_menu.replace(Some(Box::new(f)));
    }

    /// Shows these. The sounds that were chosen stay so, as far as they are among them, also in a group. `begins`: it is another
    /// place, or another filter, so what shows is its beginning, or what is chosen.
    pub fn set(&self, items: Vec<Item>, begins: bool) {
        // Only what differs is told of: the rows before and after stay as they are.
        let (kept, removed, added) = {
            let now = self.model.imp().items.borrow();
            let is_same = |(a, b): &(&Item, &Item)| a.is_same(b);
            let first = now.iter().zip(&items).take_while(is_same).count();
            let last = now[first..].iter().rev().zip(items[first..].iter().rev()).take_while(is_same).count();
            (first as u32, (now.len() - first - last) as u32, (items.len() - first - last) as u32)
        };
        if (removed, added) == (0, 0) {
            return;
        }
        let were = self.chosen_items();
        let chosen: HashSet<i64> = were.iter().filter_map(|i| i.sound()).map(|s| s.id).collect();
        // (Another sound may stand for the group now.)
        let groups: HashSet<_> = were.iter().filter_map(Item::group).map(|g| &g.id).collect();
        let has_focus = ui::focus_in(&self.view).is_some();
        self.is_restoring.set(true);
        let is_chosen = |i: &Item| {
            i.sounds().iter().any(|s| chosen.contains(&s.id))
                || i.group().is_some_and(|g| groups.contains(&g.id))
        };
        let places: Vec<u32> =
            items.iter().enumerate().filter(|(_, i)| is_chosen(i)).map(|(at, _)| at as u32).collect();
        let (before, after) = (self.model.n_items(), items.len() as u32);
        self.model.imp().items.replace(items);
        self.model.items_changed(kept, removed, added);
        let set = gtk::Bitset::new_empty();
        for p in &places {
            set.add(*p);
        }
        self.selection.set_selection(&set, &gtk::Bitset::new_range(0, after));
        self.is_restoring.set(false);
        // (The row with the focus may be gone: it isn't to be lost.)
        let lost_focus = has_focus && ui::focus_in(&self.view).is_none_or(|f| f == self.view);
        if after > 0 && before > 0 && (begins || lost_focus) {
            let to = places.first().copied().unwrap_or(0);
            let flags = if has_focus { gtk::ListScrollFlags::FOCUS } else { gtk::ListScrollFlags::NONE };
            (self.scroll)(to, flags);
        }
    }

    pub fn at(&self, position: u32) -> Option<Item> {
        self.model.imp().items.borrow().get(position as usize).cloned()
    }

    /// What is chosen, but for tiles.
    fn chosen_items(&self) -> Vec<Item> {
        let items = self.model.imp().items.borrow();
        let set = self.selection.selection();
        let places =
            gtk::BitsetIter::init_first(&set).map(|(rest, first)| std::iter::once(first).chain(rest));
        let item = |at: u32| items.get(at as usize).filter(|i| i.sound().is_some()).cloned();
        places.into_iter().flatten().filter_map(item).collect()
    }

    /// The chosen sounds; of a group the one that stands for it.
    pub fn chosen(&self) -> Vec<Arc<Sound>> {
        self.chosen_items().iter().filter_map(|i| i.sound().cloned()).collect()
    }

    /// The chosen sounds, with all of each group.
    pub fn chosen_all(&self) -> Vec<Arc<Sound>> {
        self.chosen_items().iter().flat_map(|i| i.sounds().to_vec()).collect()
    }

    /// The group that is chosen, if it is all that is.
    pub fn chosen_group(&self) -> Option<Rc<Group>> {
        let set = self.selection.selection();
        self.at(set.minimum()).filter(|_| set.size() == 1)?.group().cloned()
    }

    /// How many sounds are chosen, and the first of them.
    pub fn first_chosen(&self) -> (u64, Option<Arc<Sound>>) {
        let items = self.model.imp().items.borrow();
        // (All tiles come first. "Choose all" chooses them too, but they aren't sounds.)
        let tiles = items.partition_point(|i| i.sound().is_none()) as u32;
        let set = self.selection.selection();
        let first = gtk::BitsetIter::init_at(&set, tiles).map(|(_, first)| first);
        let sound = first.and_then(|at| items.get(at as usize)?.sound().cloned());
        (if sound.is_some() { set.size_in_range(tiles, items.len() as u32) } else { 0 }, sound)
    }

    /// Chooses these sounds, as far as they are here.
    pub fn choose(&self, sounds: &[Arc<Sound>]) {
        let ids: HashSet<i64> = sounds.iter().map(|s| s.id).collect();
        let set = gtk::Bitset::new_empty();
        let items = self.model.imp().items.borrow();
        for (at, _) in
            items.iter().enumerate().filter(|(_, i)| i.sounds().iter().any(|s| ids.contains(&s.id)))
        {
            set.add(at as u32);
        }
        let all = gtk::Bitset::new_range(0, items.len() as u32);
        drop(items);
        self.is_restoring.set(true);
        self.selection.set_selection(&set, &all);
        self.is_restoring.set(false);
    }

    /// Puts the focus on the first like this. False: there is none.
    pub fn focus_on(&self, is_it: impl Fn(&Item) -> bool) -> bool {
        let at = self.model.imp().items.borrow().iter().position(is_it);
        if let Some(at) = at {
            self.focus_at(at as u32);
        }
        at.is_some()
    }

    pub fn focus_first(&self) {
        if self.model.n_items() > 0 {
            self.focus_at(0);
        }
    }

    fn focus_at(&self, position: u32) {
        self.view.grab_focus();
        (self.scroll)(position, gtk::ListScrollFlags::FOCUS);
    }

    pub fn choose_none(&self) {
        self.selection.unselect_all();
    }

    /// Where the menu goes when a key asks for it: at the row that has the focus.
    pub fn focus_place(&self) -> (f64, f64) {
        let bounds = ui::focus_in(&self.view).and_then(|f| f.compute_bounds(&self.view));
        bounds.map_or((40.0, 40.0), |b| (f64::from(b.x()) + 40.0, f64::from(b.y() + b.height())))
    }

    /// Puts the focus on the first chosen row, or on the first of all.
    pub fn focus(&self) {
        if self.model.n_items() == 0 {
            return;
        }
        let set = self.selection.selection();
        if !set.is_empty() {
            return self.focus_at(set.minimum());
        }
        self.view.grab_focus();
        let is_sound = self.at(0).is_some_and(|i| i.sound().is_some());
        let select = if is_sound { gtk::ListScrollFlags::SELECT } else { gtk::ListScrollFlags::NONE };
        (self.scroll)(0, gtk::ListScrollFlags::FOCUS | select);
    }

    /// Puts the focus back here after a menu, without choosing anything.
    pub fn focus_again(&self) {
        let set = self.selection.selection();
        if set.is_empty() {
            self.view.grab_focus();
        } else {
            self.focus_at(set.minimum());
        }
    }

    /// Asks for the menu at a place in `widget`.
    pub fn ask_menu(&self, widget: &impl IsA<gtk::Widget>, x: f64, y: f64) {
        let point = widget.as_ref().compute_point(&self.view, &gtk::graphene::Point::new(x as f32, y as f32));
        if let (Some(p), Some(f)) = (point, self.on_menu.borrow().as_ref()) {
            f(f64::from(p.x()), f64::from(p.y()));
        }
    }
}

/// What a cell can do: a right click asks for the menu, and a drag takes sounds to a kit's slot, or to another
/// program as files. Both are about what is chosen if the cell is among it, else about the cell. `on_tile`: the
/// menu of a folder, kit or pack.
pub fn add_input(
    items: &Weak<Items>,
    item: &gtk::ListItem,
    cell: &gtk::Widget,
    on_tile: impl Fn(&Tile, f64, f64) + 'static,
) {
    let of = |item: &gtk::ListItem| item.item().and_then(|o| item_of(&o));
    let drag = gtk::DragSource::builder().actions(gdk::DragAction::COPY).build();
    let (weak, at) = (items.clone(), item.downgrade());
    drag.connect_prepare(move |_, _, _| {
        let (l, item) = (weak.upgrade()?, at.upgrade()?);
        let own = of(&item)?.sound()?.clone();
        let sounds = if item.is_selected() { l.chosen() } else { vec![own] };
        let files: Vec<gio::File> = sounds.iter().map(|s| gio::File::for_path(&s.path)).collect();
        let ids = sounds.iter().map(|s| s.id).collect();
        Some(gdk::ContentProvider::new_union(&[
            gdk::ContentProvider::for_value(&Dragged::Sounds(ids).to_value()),
            gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()),
        ]))
    });
    cell.add_controller(drag);

    let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
    let (weak, at) = (items.clone(), item.downgrade());
    click.connect_pressed(move |click, _, x, y| {
        let (Some(l), Some(item), Some(cell)) = (weak.upgrade(), at.upgrade(), click.widget()) else {
            return;
        };
        click.set_state(gtk::EventSequenceState::Claimed);
        match of(&item) {
            Some(Item::Tile(tile)) => on_tile(&tile, x, y),
            Some(_) => {
                let position = item.position();
                if !l.selection.is_selected(position) {
                    l.selection.select_item(position, true);
                }
                l.ask_menu(&cell, x, y);
            }
            None => {}
        }
    });
    cell.add_controller(click);
}

/// What is dragged within the window: sounds of the list, or what is in a place of the open kit or pack.
#[derive(Clone, Debug, glib::Boxed)]
#[boxed_type(name = "DigistiphDragged")]
pub enum Dragged {
    Sounds(Vec<i64>),
    Slot(i64),
}
