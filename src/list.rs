//! The list of sounds, in columns.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::items::{Item, Items, add_input, item_of};
use digistiph_core::browse::SortBy;
use digistiph_core::library::Sound;
use digistiph_core::{format, names};

type Heard = RefCell<Option<Box<dyn Fn()>>>;

pub struct SoundList {
    pub items: Rc<Items>,
    pub view: gtk::ColumnView,
    /// The names of the machines, by their numbers.
    pub machine_names: Rc<RefCell<std::collections::HashMap<i64, String>>>,
    /// The columns that the sounds can be put in order by.
    sorts: RefCell<Vec<(gtk::ColumnViewColumn, SortBy)>>,
    on_sort: Heard,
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
            label.set_hexpand(true);
            let star = gtk::Image::from_icon_name("starred-symbolic");
            star.update_property(&[gtk::accessible::Property::Label(&t!("column.favourite"))]);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.append(&label);
            row.append(&star);
            add_input(&weak, item, row.upcast_ref(), |_, _, _| ());
            item.set_child(Some(&row));
        });
        factory.connect_bind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let Some(of) = item.item().and_then(|o| item_of(&o)) else { return };
            let text = match (&of, of.sound()) {
                (Item::Group(g), _) if is_name => format!("{} · {}", g.name, names::group(g)),
                (_, Some(sound)) => shows(sound),
                _ => return,
            };
            let label = match item.child() {
                Some(row) if is_name => {
                    if let Some(star) = row.last_child() {
                        star.set_visible(of.is_favourite());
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
