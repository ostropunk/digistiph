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
use digistiph_core::groups::{Group, GroupId, SoundRow};
use digistiph_core::library::Sound;

/// What a row of the list or a tile of the grid shows.
#[derive(Clone, Debug)]
pub enum ShownItem {
    Sound(Arc<Sound>),
    /// Several files of the same sound, and whether the group is open. If it is, its sounds follow as `GroupMember`s.
    Group(Rc<Group>, bool),
    /// A sound of the open group above it.
    GroupMember(Arc<Sound>),
    /// A folder, kit or pack.
    Tile(Rc<Tile>),
}

impl ShownItem {
    fn shows_same_as(&self, other: &ShownItem) -> bool {
        match (self, other) {
            (ShownItem::Sound(a), ShownItem::Sound(b))
            | (ShownItem::GroupMember(a), ShownItem::GroupMember(b)) => Arc::ptr_eq(a, b),
            (ShownItem::Group(a, is_open), ShownItem::Group(b, is_other_open)) => {
                is_open == is_other_open && a == b
            }
            (ShownItem::Tile(a), ShownItem::Tile(b)) => a == b,
            _ => false,
        }
    }

    /// The sound, or the one that stands for a group.
    pub fn main_sound(&self) -> Option<&Arc<Sound>> {
        match self {
            ShownItem::Sound(sound) | ShownItem::GroupMember(sound) => Some(sound),
            ShownItem::Group(group, _) => Some(&group.main_sound),
            ShownItem::Tile(_) => None,
        }
    }

    /// The sound, or all the sounds of a group. Empty for a folder, kit or pack.
    pub fn all_sounds(&self) -> &[Arc<Sound>] {
        match self {
            ShownItem::Sound(sound) | ShownItem::GroupMember(sound) => std::slice::from_ref(sound),
            ShownItem::Group(group, _) => &group.sounds,
            ShownItem::Tile(_) => &[],
        }
    }

    pub fn group(&self) -> Option<&Rc<Group>> {
        if let ShownItem::Group(group, _) = self { Some(group) } else { None }
    }

    pub fn is_favourite(&self) -> bool {
        !self.all_sounds().is_empty() && self.all_sounds().iter().all(|sound| sound.is_favourite)
    }
}

impl From<SoundRow> for ShownItem {
    fn from(row: SoundRow) -> ShownItem {
        match row {
            SoundRow::Sound(sound) => ShownItem::Sound(sound),
            SoundRow::Group(group) => ShownItem::Group(Rc::new(group), false),
        }
    }
}

/// The positions of these sounds and groups. A sound that has no row of its own is found in its group.
fn positions_of(items: &[ShownItem], sound_ids: &HashSet<i64>, group_ids: &HashSet<&GroupId>) -> Vec<u32> {
    let member_id =
        |item: &ShownItem| if let ShownItem::GroupMember(sound) = item { Some(sound.id) } else { None };
    let member_ids: HashSet<i64> = items.iter().filter_map(member_id).collect();
    let is_wanted = |item: &ShownItem| match item {
        ShownItem::Sound(sound) | ShownItem::GroupMember(sound) => sound_ids.contains(&sound.id),
        ShownItem::Group(group, _) => {
            let is_hidden_in_group =
                |sound: &Arc<Sound>| sound_ids.contains(&sound.id) && !member_ids.contains(&sound.id);
            group_ids.contains(&group.id) || group.sounds.iter().any(is_hidden_in_group)
        }
        ShownItem::Tile(_) => false,
    };
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| is_wanted(item))
        .map(|(position, _)| position as u32)
        .collect()
}

/// The sounds, each only once. (A group and sounds in it can be chosen together.)
fn without_duplicates(sounds: impl Iterator<Item = Arc<Sound>>) -> Vec<Arc<Sound>> {
    let mut seen_ids = HashSet::new();
    sounds.filter(|sound| seen_ids.insert(sound.id)).collect()
}

/// The item that an object of the model stands for.
pub fn item_of(object: &glib::Object) -> Option<ShownItem> {
    object.downcast_ref::<glib::BoxedAnyObject>()?.try_borrow::<ShownItem>().ok().map(|item| item.clone())
}

glib::wrapper! {
    pub struct ItemModel(ObjectSubclass<model::ItemModel>) @implements gio::ListModel;
}

mod model {
    use super::*;
    use gio::subclass::prelude::*;

    #[derive(Default)]
    pub struct ItemModel {
        pub items: RefCell<Vec<ShownItem>>,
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

type ScrollTo = Box<dyn Fn(u32, gtk::ListScrollFlags)>;

pub struct ItemView {
    /// The list or the grid.
    pub view: gtk::Widget,
    model: ItemModel,
    selection: gtk::MultiSelection,
    /// Scrolls the view to a position.
    scroll_to: ScrollTo,
    /// True while Digistiph itself changes what is chosen, so that it isn't taken for the user's choice.
    is_restoring_choice: Cell<bool>,
    on_choice_changed: RefCell<Option<Box<dyn Fn()>>>,
    /// Called when the user asks for the menu, with the place in the view.
    on_menu_asked: RefCell<Option<Box<dyn Fn(f64, f64)>>>,
}

impl ItemView {
    /// `make_view`: makes the list or the grid that shows the selection, and the function that scrolls it.
    pub fn new(make_view: impl FnOnce(&gtk::MultiSelection) -> (gtk::Widget, ScrollTo)) -> Rc<ItemView> {
        let model: ItemModel = glib::Object::new();
        let selection = gtk::MultiSelection::new(Some(model.clone()));
        let (view, scroll_to) = make_view(&selection);
        let item_view = Rc::new(ItemView {
            view,
            model,
            selection,
            scroll_to,
            is_restoring_choice: Cell::new(false),
            on_choice_changed: RefCell::default(),
            on_menu_asked: RefCell::default(),
        });
        let weak = Rc::downgrade(&item_view);
        item_view.selection.connect_selection_changed(move |_, _, _| {
            let Some(item_view) = weak.upgrade().filter(|item_view| !item_view.is_restoring_choice.get())
            else {
                return;
            };
            if let Some(on_choice_changed) = item_view.on_choice_changed.borrow().as_ref() {
                on_choice_changed();
            }
        });
        item_view
    }

    pub fn connect_choice_changed(&self, callback: impl Fn() + 'static) {
        self.on_choice_changed.replace(Some(Box::new(callback)));
    }

    pub fn connect_menu_asked(&self, callback: impl Fn(f64, f64) + 'static) {
        self.on_menu_asked.replace(Some(Box::new(callback)));
    }

    /// Shows these items in place of the old ones. Sounds that were chosen stay chosen if they are still there, alone or in a
    /// group. `from_beginning`: the user went to another folder or changed the filter, so the view scrolls to the first chosen
    /// item, or else to the top.
    pub fn show_items(&self, items: Vec<ShownItem>, is_new_filter: bool) {
        // GTK is only told about the rows that differ. Those before and after them stay as they are.
        let (first_changed, removed_count, added_count) = {
            let old_items = self.model.imp().items.borrow();
            let is_same = |(a, b): &(&ShownItem, &ShownItem)| a.shows_same_as(b);
            let same_at_start = old_items.iter().zip(&items).take_while(is_same).count();
            let same_at_end = old_items[same_at_start..]
                .iter()
                .rev()
                .zip(items[same_at_start..].iter().rev())
                .take_while(is_same)
                .count();
            (
                same_at_start as u32,
                (old_items.len() - same_at_start - same_at_end) as u32,
                (items.len() - same_at_start - same_at_end) as u32,
            )
        };
        if (removed_count, added_count) == (0, 0) {
            return;
        }
        let has_focus = ui::focus_within(&self.view).is_some();
        self.is_restoring_choice.set(true);
        let chosen_positions = self.positions_of_choice_in(&items);
        let (old_count, new_count) = (self.model.n_items(), items.len() as u32);
        self.model.imp().items.replace(items);
        self.model.items_changed(first_changed, removed_count, added_count);
        let chosen_set = gtk::Bitset::new_empty();
        for position in &chosen_positions {
            chosen_set.add(*position);
        }
        self.selection.set_selection(&chosen_set, &gtk::Bitset::new_range(0, new_count));
        self.is_restoring_choice.set(false);
        // (If the row with the focus is gone, another row gets the focus.)
        let has_lost_focus = has_focus && ui::focus_within(&self.view).is_none_or(|focus| focus == self.view);
        if new_count > 0 && old_count > 0 && (is_new_filter || has_lost_focus) {
            // (In the same folder and filter, the focus was where the rows changed.)
            let position = if is_new_filter {
                chosen_positions.first().copied().unwrap_or(0)
            } else {
                first_changed.min(new_count - 1)
            };
            let flags = if has_focus { gtk::ListScrollFlags::FOCUS } else { gtk::ListScrollFlags::NONE };
            (self.scroll_to)(position, flags);
        }
    }

    /// The positions in `items` of what is chosen in this view.
    fn positions_of_choice_in(&self, items: &[ShownItem]) -> Vec<u32> {
        let chosen_items = self.chosen_items();
        // (Groups are found by their ids, because another sound may stand for the group now. If a group is gone, the sound that
        // stood for it is looked for instead.)
        let chosen_group_ids: HashSet<&GroupId> =
            chosen_items.iter().filter_map(ShownItem::group).map(|group| &group.id).collect();
        let shown_group_ids: HashSet<&GroupId> =
            items.iter().filter_map(ShownItem::group).map(|group| &group.id).collect();
        let is_group_shown =
            |item: &&ShownItem| item.group().is_some_and(|group| shown_group_ids.contains(&group.id));
        let sound_ids = chosen_items
            .iter()
            .filter(|item| !is_group_shown(item))
            .filter_map(|item| item.main_sound())
            .map(|sound| sound.id)
            .collect();
        positions_of(items, &sound_ids, &chosen_group_ids)
    }

    /// Opens a group, so that its sounds, `members`, follow it, or closes it if that is `None`. Only these rows change, so it
    /// is quick in a large library too.
    pub fn open_or_close_group(self: &Rc<Self>, id: &GroupId, members: Option<Vec<Arc<Sound>>>) {
        let mut items = self.model.imp().items.borrow().clone();
        let Some(group_position) =
            items.iter().position(|item| item.group().is_some_and(|group| group.id == *id))
        else {
            return;
        };
        let is_member = |item: &&ShownItem| matches!(item, ShownItem::GroupMember(_));
        let members_end =
            group_position + 1 + items[group_position + 1..].iter().take_while(is_member).count();
        if let ShownItem::Group(_, is_open) = &mut items[group_position] {
            *is_open = members.is_some();
        }
        items.splice(
            group_position + 1..members_end,
            members.into_iter().flatten().map(ShownItem::GroupMember),
        );
        let had_focus = ui::focus_within(&self.view).is_some();
        self.show_items(items, false);
        // (GTK may have used the widget with the focus for another row.)
        if had_focus {
            self.focus_position(group_position as u32);
        }
        // (Scrolls once more when GTK has placed the rows. Before that, the group can end up just outside the view.)
        let (weak, id) = (Rc::downgrade(self), id.clone());
        glib::idle_add_local_once(move || {
            let Some(item_view) = weak.upgrade() else { return };
            if item_view
                .item_at(group_position as u32)
                .is_some_and(|item| item.group().is_some_and(|group| group.id == id))
            {
                (item_view.scroll_to)(group_position as u32, gtk::ListScrollFlags::NONE);
            }
        });
    }

    pub fn item_at(&self, position: u32) -> Option<ShownItem> {
        self.model.imp().items.borrow().get(position as usize).cloned()
    }

    /// The chosen sounds and groups, but not folders, kits and packs.
    fn chosen_items(&self) -> Vec<ShownItem> {
        let items = self.model.imp().items.borrow();
        let chosen_set = self.selection.selection();
        let positions =
            gtk::BitsetIter::init_first(&chosen_set).map(|(rest, first)| std::iter::once(first).chain(rest));
        let chosen_item =
            |position: u32| items.get(position as usize).filter(|item| item.main_sound().is_some()).cloned();
        positions.into_iter().flatten().filter_map(chosen_item).collect()
    }

    /// The chosen sounds. Of a chosen group, only the sound that stands for it.
    pub fn chosen_main_sounds(&self) -> Vec<Arc<Sound>> {
        without_duplicates(self.chosen_items().iter().filter_map(|item| item.main_sound().cloned()))
    }

    /// The chosen sounds, with all of each group.
    pub fn all_chosen_sounds(&self) -> Vec<Arc<Sound>> {
        without_duplicates(self.chosen_items().iter().flat_map(|item| item.all_sounds().to_vec()))
    }

    /// The chosen group, if nothing else is chosen.
    pub fn chosen_group(&self) -> Option<Rc<Group>> {
        self.only_chosen_item()?.1.group().cloned()
    }

    /// The chosen item and its position, if exactly one is chosen.
    pub fn only_chosen_item(&self) -> Option<(u32, ShownItem)> {
        let chosen_set = self.selection.selection();
        let position = chosen_set.minimum();
        Some((position, self.item_at(position).filter(|_| chosen_set.size() == 1)?))
    }

    /// Moves the choice and the focus from a sound in an open group to the group's own row.
    pub fn choose_group_above(&self, member_position: u32) {
        let is_group = |position: &u32| matches!(self.item_at(*position), Some(ShownItem::Group(..)));
        if let Some(group) = (0..member_position).rev().find(is_group) {
            self.selection.select_item(group, true);
            self.focus_position(group);
        }
    }

    /// How many sounds are chosen, and the first of them.
    pub fn chosen_count_and_first(&self) -> (u64, Option<Arc<Sound>>) {
        let items = self.model.imp().items.borrow();
        // (All tiles come first. "Choose all" chooses them too, but they aren't sounds.)
        let tile_count = items.partition_point(|item| item.main_sound().is_none()) as u32;
        let chosen_set = self.selection.selection();
        let first = gtk::BitsetIter::init_at(&chosen_set, tile_count).map(|(_, first)| first);
        let sound = first.and_then(|position| items.get(position as usize)?.main_sound().cloned());
        (if sound.is_some() { chosen_set.size_in_range(tile_count, items.len() as u32) } else { 0 }, sound)
    }

    /// Chooses what is chosen in the other view, if this view has it.
    pub fn choose_same_as(&self, other: &ItemView) {
        let chosen_set = gtk::Bitset::new_empty();
        let items = self.model.imp().items.borrow();
        for position in other.positions_of_choice_in(&items) {
            chosen_set.add(position);
        }
        let all_positions = gtk::Bitset::new_range(0, items.len() as u32);
        drop(items);
        self.is_restoring_choice.set(true);
        self.selection.set_selection(&chosen_set, &all_positions);
        self.is_restoring_choice.set(false);
    }

    /// The first value that `item_to_value` gives for an item.
    pub fn find_map<T>(&self, item_to_value: impl Fn(&ShownItem) -> Option<T>) -> Option<T> {
        self.model.imp().items.borrow().iter().find_map(item_to_value)
    }

    /// Puts the focus on the first item that `is_wanted` is true for. False: there is none.
    pub fn focus_item(&self, is_wanted: impl Fn(&ShownItem) -> bool) -> bool {
        let position = self.model.imp().items.borrow().iter().position(is_wanted);
        if let Some(position) = position {
            self.focus_position(position as u32);
        }
        position.is_some()
    }

    pub fn focus_first_item(&self) {
        if self.model.n_items() > 0 {
            self.focus_position(0);
        }
    }

    fn focus_position(&self, position: u32) {
        self.view.grab_focus();
        (self.scroll_to)(position, gtk::ListScrollFlags::FOCUS);
    }

    pub fn choose_none(&self) {
        self.selection.unselect_all();
    }

    /// Where the menu goes when a key asks for it: at the row that has the focus.
    pub fn menu_place_at_focus(&self) -> (f64, f64) {
        let bounds = ui::focus_within(&self.view).and_then(|focus| focus.compute_bounds(&self.view));
        bounds.map_or((40.0, 40.0), |bounds| {
            (f64::from(bounds.x()) + 40.0, f64::from(bounds.y() + bounds.height()))
        })
    }

    /// Puts the focus on the first chosen item. If nothing is chosen, on the first item, which is then chosen if it is a sound.
    pub fn focus_chosen_or_first(&self) {
        if self.model.n_items() == 0 {
            return;
        }
        let chosen_set = self.selection.selection();
        if !chosen_set.is_empty() {
            return self.focus_position(chosen_set.minimum());
        }
        self.view.grab_focus();
        let is_sound = self.item_at(0).is_some_and(|item| item.main_sound().is_some());
        let select_flag = if is_sound { gtk::ListScrollFlags::SELECT } else { gtk::ListScrollFlags::NONE };
        (self.scroll_to)(0, gtk::ListScrollFlags::FOCUS | select_flag);
    }

    /// Puts the focus back here after a menu, without choosing anything.
    pub fn restore_focus(&self) {
        let chosen_set = self.selection.selection();
        if chosen_set.is_empty() {
            self.view.grab_focus();
        } else {
            self.focus_position(chosen_set.minimum());
        }
    }

    /// Asks for the menu at a place in `widget`.
    pub fn ask_for_menu(&self, widget: &impl IsA<gtk::Widget>, x: f64, y: f64) {
        let point = widget.as_ref().compute_point(&self.view, &gtk::graphene::Point::new(x as f32, y as f32));
        if let (Some(point), Some(on_menu_asked)) = (point, self.on_menu_asked.borrow().as_ref()) {
            on_menu_asked(f64::from(point.x()), f64::from(point.y()));
        }
    }
}

/// Lets the user right-click a cell for the menu, and drag sounds from it to a kit's slot, or to another program as
/// files. If the cell is chosen, both concern everything that is chosen; else only this cell. `on_tile_menu`: opens the
/// menu of a folder, kit or pack.
pub fn add_drag_and_menu(
    item_view: &Weak<ItemView>,
    list_item: &gtk::ListItem,
    cell: &gtk::Widget,
    on_tile_menu: impl Fn(&Tile, f64, f64) + 'static,
) {
    let shown_item = |list_item: &gtk::ListItem| list_item.item().and_then(|object| item_of(&object));
    let drag = gtk::DragSource::builder().actions(gdk::DragAction::COPY).build();
    let (weak, weak_item) = (item_view.clone(), list_item.downgrade());
    drag.connect_prepare(move |_, _, _| {
        let (item_view, list_item) = (weak.upgrade()?, weak_item.upgrade()?);
        let own_sound = shown_item(&list_item)?.main_sound()?.clone();
        let sounds = if list_item.is_selected() { item_view.chosen_main_sounds() } else { vec![own_sound] };
        let files: Vec<gio::File> = sounds.iter().map(|sound| gio::File::for_path(&sound.path)).collect();
        let ids = sounds.iter().map(|sound| sound.id).collect();
        Some(gdk::ContentProvider::new_union(&[
            gdk::ContentProvider::for_value(&Dragged::Sounds(ids).to_value()),
            gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()),
        ]))
    });
    cell.add_controller(drag);

    let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
    let (weak, weak_item) = (item_view.clone(), list_item.downgrade());
    click.connect_pressed(move |click, _, x, y| {
        let (Some(item_view), Some(list_item), Some(cell)) =
            (weak.upgrade(), weak_item.upgrade(), click.widget())
        else {
            return;
        };
        click.set_state(gtk::EventSequenceState::Claimed);
        match shown_item(&list_item) {
            Some(ShownItem::Tile(tile)) => on_tile_menu(&tile, x, y),
            Some(_) => {
                let position = list_item.position();
                if !item_view.selection.is_selected(position) {
                    item_view.selection.select_item(position, true);
                }
                item_view.ask_for_menu(&cell, x, y);
            }
            None => {}
        }
    });
    cell.add_controller(click);
}

/// What the user drags within the window: sounds from the list or grid, by their ids, or the sound at a position in the
/// open kit or pack.
#[derive(Clone, Debug, glib::Boxed)]
#[boxed_type(name = "DigistiphDragged")]
pub enum Dragged {
    Sounds(Vec<i64>),
    CollectionPosition(i64),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sound_is_chosen_in_its_own_row_or_in_its_group() {
        let sound = |id: i64| Arc::new(digistiph_core::testutil::sound_at_path(id, "/a.wav"));
        let (first_member, second_member, ungrouped_sound) = (sound(1), sound(2), sound(3));
        let group = Rc::new(Group {
            id: "g".into(),
            name: "G".into(),
            main_sound: first_member.clone(),
            sounds: vec![first_member.clone(), second_member.clone()],
            notes: vec![],
        });
        let closed = [ShownItem::Group(group.clone(), false), ShownItem::Sound(ungrouped_sound.clone())];
        let open = [
            ShownItem::Group(group, true),
            ShownItem::GroupMember(first_member.clone()),
            ShownItem::GroupMember(second_member.clone()),
            ShownItem::Sound(ungrouped_sound.clone()),
        ];
        let to_ids = |ids: &[i64]| ids.iter().copied().collect::<HashSet<_>>();
        let (no_groups, group_id): (_, GroupId) = (HashSet::new(), "g".into());
        assert_eq!(positions_of(&closed, &to_ids(&[2, 3]), &no_groups), [0, 1]);
        assert_eq!(positions_of(&open, &to_ids(&[2, 3]), &no_groups), [2, 3]);
        // The group itself, open or not.
        assert_eq!(positions_of(&closed, &to_ids(&[]), &HashSet::from([&group_id])), [0]);
        assert_eq!(positions_of(&open, &to_ids(&[]), &HashSet::from([&group_id])), [0]);
        // Chosen with its members, each sound counts once.
        let chosen_sounds = without_duplicates(open.iter().flat_map(|item| item.all_sounds().to_vec()));
        assert_eq!(chosen_sounds.iter().map(|sound| sound.id).collect::<Vec<_>>(), [1, 2, 3]);
    }
}
