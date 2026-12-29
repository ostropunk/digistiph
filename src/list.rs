//! The list of sounds, in columns.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::items::{Item, Items, add_input, item_of};
use digistiph_core::browse::SortBy;
use digistiph_core::library::Sound;
use digistiph_core::{format, names};

type Heard = RefCell<Option<Box<dyn Fn()>>>;

/// How far the names of a group's sounds are moved in.
const INDENT: i32 = 22;

pub struct SoundList {
    pub items: Rc<Items>,
    pub view: gtk::ColumnView,
    /// The names of the machines, by their numbers.
    pub machine_names: Rc<RefCell<std::collections::HashMap<i64, String>>>,
    /// The columns that the sounds can be put in order by.
    sorts: RefCell<Vec<(gtk::ColumnViewColumn, SortBy)>>,
    on_sort: Heard,
}

/// The cell of a name: an arrow, if it is of a group, the name, what the group is, and the star.
struct NameCell {
    row: gtk::Box,
    arrow: gtk::Image,
    name: gtk::Label,
    hint: gtk::Label,
    star: gtk::Image,
}

impl NameCell {
    fn new(name: gtk::Label) -> NameCell {
        // (There is room for it in every row, so that all names begin at the same place.)
        let arrow = gtk::Image::builder().icon_name("pan-end-symbolic").opacity(0.0).build();
        // (It gives way before the name does.)
        let hint = gtk::Label::builder()
            .hexpand(true)
            .xalign(0.0)
            .max_width_chars(1)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["dim-label", "caption"])
            .build();
        let star = gtk::Image::from_icon_name("starred-symbolic");
        star.update_property(&[gtk::accessible::Property::Label(&t!("column.favourite"))]);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.append(&arrow);
        row.append(&name);
        row.append(&hint);
        row.append(&star);
        NameCell { row, arrow, name, hint, star }
    }

    fn of(item: &gtk::ListItem) -> Option<NameCell> {
        let row = item.child().and_downcast::<gtk::Box>()?;
        let arrow = row.first_child().and_downcast::<gtk::Image>()?;
        let name = arrow.next_sibling().and_downcast::<gtk::Label>()?;
        let hint = name.next_sibling().and_downcast::<gtk::Label>()?;
        let star = hint.next_sibling().and_downcast::<gtk::Image>()?;
        Some(NameCell { row, arrow, name, hint, star })
    }

    fn show(&self, item: &gtk::ListItem, of: &Item) {
        let (name, hint, is_open) = match of {
            Item::Group(g, is_open) => (g.name.clone(), names::group_description(g), Some(*is_open)),
            Item::Sound(s) | Item::Part(s) => (s.name.clone(), String::new(), None),
            Item::Tile(_) => return,
        };
        self.row.set_margin_start(if matches!(of, Item::Part(_)) { INDENT } else { 0 });
        self.arrow.set_opacity(if is_open.is_some() { 1.0 } else { 0.0 });
        let is_open = is_open.unwrap_or(false);
        self.arrow.set_icon_name(Some(if is_open { "pan-down-symbolic" } else { "pan-end-symbolic" }));
        self.star.set_visible(of.is_favourite());
        self.hint.set_text(&hint);
        let state = |_: &_| if is_open { t!("group.is_open") } else { t!("group.is_closed") };
        let about = [name.clone(), hint].into_iter().chain(of.group().map(state));
        item.set_accessible_label(&about.filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", "));
        show_text(&self.name, &name);
    }
}

fn show_text(label: &gtk::Label, text: &str) {
    label.set_text(text);
    label.set_tooltip_text(Some(text).filter(|t| t.chars().count() > 24));
}

/// What a column shows of a sound.
type Shows = dyn Fn(&Sound) -> String;

impl SoundList {
    pub fn new() -> Rc<SoundList> {
        let view = gtk::ColumnView::builder()
            .show_row_separators(false)
            .reorderable(true)
            .css_classes(["data-table"])
            .build();
        let v = view.clone();
        let items = Items::new(move |selection| {
            v.set_model(Some(selection));
            (v.clone().upcast(), Box::new(move |to, how| v.scroll_to(to, None, how, None)))
        });
        let list = Rc::new(SoundList {
            items,
            view,
            machine_names: Rc::default(),
            sorts: RefCell::default(),
            on_sort: RefCell::default(),
        });
        list.add_columns();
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
        let length = |s: &Sound| s.seconds.map(format::duration).unwrap_or_default();
        self.add(&t!("column.name"), Some(SortBy::Name), 270, true, |s| s.name.clone());
        self.add(&t!("group.instrument"), Some(SortBy::Instrument), 100, false, |s| {
            names::instrument(&s.instrument)
        });
        self.add(&t!("group.machine"), None, 95, false, from);
        self.add(&t!("group.genre"), Some(SortBy::Genre), 95, false, |s| s.genre.to_string());
        self.add(&t!("group.kind"), Some(SortBy::Kind), 90, false, |s| names::kind(&s.kind));
        self.add(&t!("column.length"), Some(SortBy::Length), 70, false, length);
        self.add(&t!("column.folder"), Some(SortBy::Folder), 170, true, |s| s.folder.to_string());
        self.add(&t!("column.format"), None, 180, false, names::sound_format);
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
        let weak = Rc::downgrade(&self.items);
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
                add_input(&weak, item, label.upcast_ref(), |_, _, _| ());
                item.set_child(Some(&label));
                return;
            }
            let cell = NameCell::new(label);
            add_input(&weak, item, cell.row.upcast_ref(), |_, _, _| ());
            let click = gtk::GestureClick::new();
            let at = item.downgrade();
            click.connect_pressed(move |click, _, _, _| {
                let of = at.upgrade().and_then(|i| i.item()).and_then(|o| item_of(&o));
                let Some(Item::Group(group, _)) = of else { return };
                // (It isn't chosen by that, nor played.)
                click.set_state(gtk::EventSequenceState::Claimed);
                if let Some(arrow) = click.widget() {
                    let _ = arrow.activate_action("win.open-group", Some(&group.id.to_variant()));
                }
            });
            cell.arrow.add_controller(click);
            item.set_child(Some(&cell.row));
        });
        factory.connect_bind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let Some(of) = item.item().and_then(|o| item_of(&o)) else { return };
            if let Some(cell) = NameCell::of(item).filter(|_| is_name) {
                cell.show(item, &of);
            } else if let (Some(label), Some(sound)) = (item.child().and_downcast::<gtk::Label>(), of.sound())
            {
                show_text(&label, &shows(sound));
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
}
