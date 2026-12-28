//! The list of sounds. Its model makes a row's object only when the row is on screen, so 60 000 sounds
//! show as quickly as 60.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::browse::SortBy;
use crate::library::Sound;
use crate::{format, names, ui};

glib::wrapper! {
    pub struct SoundModel(ObjectSubclass<model::SoundModel>) @implements gio::ListModel;
}

mod model {
    use super::*;
    use gio::subclass::prelude::*;

    #[derive(Default)]
    pub struct SoundModel {
        pub sounds: RefCell<Vec<Arc<Sound>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SoundModel {
        const NAME: &'static str = "DigistiphSoundModel";
        type Type = super::SoundModel;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for SoundModel {}

    impl ListModelImpl for SoundModel {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }

        fn n_items(&self) -> u32 {
            self.sounds.borrow().len() as u32
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            let sound = self.sounds.borrow().get(position as usize)?.clone();
            Some(glib::BoxedAnyObject::new(sound).upcast())
        }
    }
}

type Heard = RefCell<Option<Box<dyn Fn()>>>;

pub struct SoundList {
    pub view: gtk::ColumnView,
    model: SoundModel,
    pub selection: gtk::MultiSelection,
    /// The names of the machines, by their numbers.
    pub machine_names: Rc<RefCell<std::collections::HashMap<i64, String>>>,
    /// The columns that the sounds can be put in order by.
    sorts: RefCell<Vec<(gtk::ColumnViewColumn, SortBy)>>,
    /// The choice is being put back, not made by the user.
    is_restoring: Cell<bool>,
    on_chosen: Heard,
    on_sort: Heard,
    /// The menu is asked for, at a place in the list.
    on_menu: RefCell<Option<Box<dyn Fn(f64, f64)>>>,
}

/// What a column shows of a sound.
type Shows = dyn Fn(&Sound) -> String;

impl SoundList {
    pub fn new() -> Rc<SoundList> {
        let model: SoundModel = glib::Object::new();
        let selection = gtk::MultiSelection::new(Some(model.clone()));
        let view = gtk::ColumnView::builder()
            .model(&selection)
            .show_row_separators(false)
            .reorderable(true)
            .css_classes(["data-table"])
            .build();
        let list = Rc::new(SoundList {
            view,
            model,
            selection,
            machine_names: Rc::default(),
            sorts: RefCell::default(),
            is_restoring: Cell::new(false),
            on_chosen: RefCell::default(),
            on_sort: RefCell::default(),
            on_menu: RefCell::default(),
        });
        list.add_columns();
        let weak = Rc::downgrade(&list);
        list.selection.connect_selection_changed(move |_, _, _| {
            let Some(l) = weak.upgrade().filter(|l| !l.is_restoring.get()) else { return };
            if let Some(f) = l.on_chosen.borrow().as_ref() {
                f();
            }
        });
        if let Some(sorter) = list.view.sorter() {
            let weak = Rc::downgrade(&list);
            sorter.connect_changed(move |_, _| {
                let Some(l) = weak.upgrade() else { return };
                if let Some(f) = l.on_sort.borrow().as_ref() {
                    f();
                }
            });
        }
        list
    }

    fn add_columns(self: &Rc<Self>) {
        let machines = self.machine_names.clone();
        let from = move |s: &Sound| {
            let names = machines.borrow();
            let mut of: Vec<&str> =
                s.machines.iter().filter_map(|m| names.get(m).map(String::as_str)).collect();
            of.sort();
            of.join(", ")
        };
        let length = |s: &Sound| s.seconds.map(format::length).unwrap_or_default();
        self.add(&t!("column.name"), Some(SortBy::Name), 230, true, |s| s.name.clone());
        self.add(&t!("group.instrument"), Some(SortBy::Instrument), 100, false, |s| {
            names::instrument(&s.instrument)
        });
        self.add(&t!("group.machine"), None, 95, false, from);
        self.add(&t!("group.genre"), Some(SortBy::Genre), 95, false, |s| s.genre.to_string());
        self.add(&t!("group.kind"), Some(SortBy::Kind), 90, false, |s| names::kind(&s.kind));
        self.add(&t!("column.length"), Some(SortBy::Length), 70, false, length);
        self.add(&t!("column.folder"), Some(SortBy::Folder), 170, true, |s| s.folder.to_string());
        self.add(&t!("column.format"), None, 180, false, names::format);
        self.add(&t!("column.added"), Some(SortBy::Added), 115, false, |s| format::day(s.added));
    }

    fn add(
        self: &Rc<Self>,
        title: &str,
        sort: Option<SortBy>,
        width: i32,
        expands: bool,
        shows: impl Fn(&Sound) -> String + 'static,
    ) {
        let shows: Rc<Shows> = Rc::new(shows);
        let is_name = sort == Some(SortBy::Name);
        let factory = gtk::SignalListItemFactory::new();
        let weak = Rc::downgrade(self);
        factory.connect_setup(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let label =
                gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).build();
            if !is_name {
                if sort == Some(SortBy::Folder) {
                    // The nearest folder says most.
                    label.set_ellipsize(gtk::pango::EllipsizeMode::Start);
                }
                label.add_css_class("dim-label");
                add_input(&weak, item, label.upcast_ref());
                item.set_child(Some(&label));
                return;
            }
            label.set_hexpand(true);
            let star = gtk::Image::from_icon_name("starred-symbolic");
            star.update_property(&[gtk::accessible::Property::Label(&t!("column.favourite"))]);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.append(&label);
            row.append(&star);
            add_input(&weak, item, row.upcast_ref());
            item.set_child(Some(&row));
        });
        factory.connect_bind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let Some(sound) = item.item().and_then(|o| sound_of(&o)) else { return };
            let text = shows(&sound);
            let label = match item.child() {
                Some(row) if is_name => {
                    if let Some(star) = row.last_child() {
                        star.set_visible(sound.is_favourite);
                    }
                    item.set_accessible_label(&text);
                    row.first_child()
                }
                child => child,
            };
            if let Some(label) = label.and_downcast::<gtk::Label>() {
                label.set_text(&text);
                label.set_tooltip_text(Some(text.as_str()).filter(|t| t.chars().count() > 24));
            }
        });
        let column = gtk::ColumnViewColumn::builder()
            .title(title)
            .factory(&factory)
            .resizable(true)
            .expand(expands)
            .fixed_width(width)
            .build();
        if let Some(sort) = sort {
            // The sounds are put in order by `browse`, not by GTK: the sorter only gives the header its arrow.
            column.set_sorter(Some(&gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal)));
            self.sorts.borrow_mut().push((column.clone(), sort));
        }
        self.view.append_column(&column);
    }

    pub fn connect_chosen(&self, f: impl Fn() + 'static) {
        self.on_chosen.replace(Some(Box::new(f)));
    }

    pub fn connect_menu(&self, f: impl Fn(f64, f64) + 'static) {
        self.on_menu.replace(Some(Box::new(f)));
    }

    pub fn connect_sort(&self, f: impl Fn() + 'static) {
        self.on_sort.replace(Some(Box::new(f)));
    }

    /// The order the user chose by a column's header.
    pub fn sort(&self) -> (SortBy, bool) {
        let sorter = self.view.sorter().and_downcast::<gtk::ColumnViewSorter>();
        let Some((column, order)) =
            sorter.and_then(|s| Some((s.primary_sort_column()?, s.primary_sort_order())))
        else {
            return (SortBy::Name, false);
        };
        let by =
            self.sorts.borrow().iter().find(|(c, _)| *c == column).map(|(_, by)| *by).unwrap_or_default();
        (by, order == gtk::SortType::Descending)
    }

    /// Shows these. What was chosen stays so, as far as it is among them.
    pub fn set(&self, sounds: Vec<Arc<Sound>>) {
        use gtk::subclass::prelude::ObjectSubclassIsExt;
        // Only what differs is told of: the rows before and after stay as they are.
        let (kept, removed, added) = {
            let now = self.model.imp().sounds.borrow();
            let is_same = |(a, b): &(&Arc<Sound>, &Arc<Sound>)| Arc::ptr_eq(a, b);
            let first = now.iter().zip(&sounds).take_while(is_same).count();
            let last =
                now[first..].iter().rev().zip(sounds[first..].iter().rev()).take_while(is_same).count();
            (first as u32, (now.len() - first - last) as u32, (sounds.len() - first - last) as u32)
        };
        if (removed, added) == (0, 0) {
            return;
        }
        let chosen: HashSet<i64> = self.chosen().iter().map(|s| s.id).collect();
        let focused = ui::focus_in(&self.view).is_some();
        self.is_restoring.set(true);
        let places: Vec<u32> = sounds
            .iter()
            .enumerate()
            .filter(|(_, s)| chosen.contains(&s.id))
            .map(|(i, _)| i as u32)
            .collect();
        let (before, after) = (self.model.n_items(), sounds.len() as u32);
        self.model.imp().sounds.replace(sounds);
        self.model.items_changed(kept, removed, added);
        let set = gtk::Bitset::new_empty();
        for p in &places {
            set.add(*p);
        }
        self.selection.set_selection(&set, &gtk::Bitset::new_range(0, after));
        self.is_restoring.set(false);
        if after > 0 && before > 0 {
            let to = places.first().copied().unwrap_or(0).min(after - 1);
            let flags = if focused { gtk::ListScrollFlags::FOCUS } else { gtk::ListScrollFlags::NONE };
            self.view.scroll_to(to, None, flags, None);
        }
    }

    pub fn len(&self) -> usize {
        self.model.n_items() as usize
    }

    pub fn chosen(&self) -> Vec<Arc<Sound>> {
        use gtk::subclass::prelude::ObjectSubclassIsExt;
        let sounds = self.model.imp().sounds.borrow();
        let set = self.selection.selection();
        let places =
            gtk::BitsetIter::init_first(&set).map(|(rest, first)| std::iter::once(first).chain(rest));
        places.into_iter().flatten().filter_map(|i| sounds.get(i as usize).cloned()).collect()
    }

    /// How many are chosen, and the first of them.
    pub fn first_chosen(&self) -> (u64, Option<Arc<Sound>>) {
        use gtk::subclass::prelude::ObjectSubclassIsExt;
        let set = self.selection.selection();
        let first = self.model.imp().sounds.borrow().get(set.minimum() as usize).cloned();
        (set.size(), first.filter(|_| !set.is_empty()))
    }

    /// Where the menu goes when a key asks for it: at the row that has the focus.
    pub fn focus_place(&self) -> (f64, f64) {
        let bounds = ui::focus_in(&self.view).and_then(|f| f.compute_bounds(&self.view));
        bounds.map_or((40.0, 40.0), |b| (f64::from(b.x()) + 40.0, f64::from(b.y() + b.height())))
    }

    /// Puts the focus on the first chosen row, or on the first of all.
    pub fn focus(&self) {
        if self.len() == 0 {
            return;
        }
        let set = self.selection.selection();
        let (to, how) = if set.is_empty() {
            (0, gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT)
        } else {
            (set.minimum(), gtk::ListScrollFlags::FOCUS)
        };
        self.view.grab_focus();
        self.view.scroll_to(to, None, how, None);
    }
}

/// A right click in a cell asks for the menu, and a drag takes sounds to a kit's slot, or to another program
/// as files. Both are about what is chosen if the row is among it, else about the row.
fn add_input(list: &std::rc::Weak<SoundList>, item: &gtk::ListItem, cell: &gtk::Widget) {
    let drag = gtk::DragSource::builder().actions(gdk::DragAction::COPY).build();
    let (weak, of) = (list.clone(), item.downgrade());
    drag.connect_prepare(move |_, _, _| {
        let (l, item) = (weak.upgrade()?, of.upgrade()?);
        let sounds = if item.is_selected() { l.chosen() } else { vec![sound_of(&item.item()?)?] };
        let files: Vec<gio::File> = sounds.iter().map(|s| gio::File::for_path(&s.path)).collect();
        let ids = sounds.iter().map(|s| s.id).collect();
        Some(gdk::ContentProvider::new_union(&[
            gdk::ContentProvider::for_value(&Dragged::Sounds(ids).to_value()),
            gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()),
        ]))
    });
    cell.add_controller(drag);

    let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
    let (list, item) = (list.clone(), item.downgrade());
    click.connect_pressed(move |click, _, x, y| {
        let (Some(l), Some(item)) = (list.upgrade(), item.upgrade()) else { return };
        let position = item.position();
        if !l.selection.is_selected(position) {
            l.selection.select_item(position, true);
        }
        let point = click
            .widget()
            .and_then(|w| w.compute_point(&l.view, &gtk::graphene::Point::new(x as f32, y as f32)));
        if let (Some(p), Some(f)) = (point, l.on_menu.borrow().as_ref()) {
            f(f64::from(p.x()), f64::from(p.y()));
        }
        click.set_state(gtk::EventSequenceState::Claimed);
    });
    cell.add_controller(click);
}

pub fn sound_of(object: &glib::Object) -> Option<Arc<Sound>> {
    let boxed = object.downcast_ref::<glib::BoxedAnyObject>()?;
    boxed.try_borrow::<Arc<Sound>>().ok().map(|s| s.clone())
}

/// What is dragged within the window: sounds of the list, or what is in a place of the open kit or pack.
#[derive(Clone, Debug, glib::Boxed)]
#[boxed_type(name = "DigistiphDragged")]
pub enum Dragged {
    Sounds(Vec<i64>),
    Slot(i64),
}
