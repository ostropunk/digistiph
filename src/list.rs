//! The list of sounds, in columns.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::items::{ItemView, ShownItem, add_drag_and_menu, item_of};
use digistiph_core::browse::SortBy;
use digistiph_core::library::Sound;
use digistiph_core::{format, names};

type SortCallback = RefCell<Option<Box<dyn Fn()>>>;

/// How many pixels the names of a group's sounds are indented.
const MEMBER_INDENT: i32 = 22;

pub struct SoundList {
    pub item_view: Rc<ItemView>,
    pub view: gtk::ColumnView,
    /// The names of the machines, by their ids.
    pub machine_names: Rc<RefCell<std::collections::HashMap<i64, String>>>,
    /// The columns that the user can sort by, and the order that each one gives.
    sort_columns: RefCell<Vec<(gtk::ColumnViewColumn, SortBy)>>,
    on_sort_changed: SortCallback,
}

/// The cell of a name: an arrow, if it is of a group, the name, what the group is, and the star.
struct NameCell {
    line: gtk::Box,
    arrow: gtk::Image,
    name_label: gtk::Label,
    hint_label: gtk::Label,
    star: gtk::Image,
}

impl NameCell {
    fn new(name_label: gtk::Label) -> NameCell {
        // (Every row has an arrow, though it only shows for groups, so that all names begin at the same place.)
        let arrow = gtk::Image::builder().icon_name("pan-end-symbolic").opacity(0.0).build();
        // (In a narrow column the hint is cut short before the name is.)
        let hint_label = gtk::Label::builder()
            .hexpand(true)
            .xalign(0.0)
            .max_width_chars(1)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["dim-label", "caption"])
            .build();
        let star = gtk::Image::from_icon_name("starred-symbolic");
        star.update_property(&[gtk::accessible::Property::Label(&t!("column.favourite"))]);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        line.append(&arrow);
        line.append(&name_label);
        line.append(&hint_label);
        line.append(&star);
        NameCell { line, arrow, name_label, hint_label, star }
    }

    fn from_list_item(list_item: &gtk::ListItem) -> Option<NameCell> {
        let line = list_item.child().and_downcast::<gtk::Box>()?;
        let arrow = line.first_child().and_downcast::<gtk::Image>()?;
        let name = arrow.next_sibling().and_downcast::<gtk::Label>()?;
        let hint = name.next_sibling().and_downcast::<gtk::Label>()?;
        let star = hint.next_sibling().and_downcast::<gtk::Image>()?;
        Some(NameCell { line, arrow, name_label: name, hint_label: hint, star })
    }

    fn show_item(&self, list_item: &gtk::ListItem, item: &ShownItem) {
        let (name, hint, is_open) = match item {
            ShownItem::Group(group, is_open) => {
                (group.name.clone(), names::group_description(group), Some(*is_open))
            }
            ShownItem::Sound(sound) | ShownItem::GroupMember(sound) => {
                (sound.name.clone(), String::new(), None)
            }
            ShownItem::Tile(_) => return,
        };
        self.line.set_margin_start(if matches!(item, ShownItem::GroupMember(_)) { MEMBER_INDENT } else { 0 });
        self.arrow.set_opacity(if is_open.is_some() { 1.0 } else { 0.0 });
        let is_open = is_open.unwrap_or(false);
        self.arrow.set_icon_name(Some(if is_open { "pan-down-symbolic" } else { "pan-end-symbolic" }));
        self.star.set_visible(item.is_favourite());
        self.hint_label.set_text(&hint);
        let open_or_closed = |_: &_| if is_open { t!("group.is_open") } else { t!("group.is_closed") };
        let spoken_parts = [name.clone(), hint].into_iter().chain(item.group().map(open_or_closed));
        list_item.set_accessible_label(
            &spoken_parts.filter(|text| !text.is_empty()).collect::<Vec<_>>().join(", "),
        );
        show_text(&self.name_label, &name);
    }
}

fn show_text(label: &gtk::Label, text: &str) {
    label.set_text(text);
    label.set_tooltip_text(Some(text).filter(|text| text.chars().count() > 24));
}

/// What a column shows of a sound.
type SoundText = dyn Fn(&Sound) -> String;

impl SoundList {
    pub fn new() -> Rc<SoundList> {
        let view = gtk::ColumnView::builder()
            .show_row_separators(false)
            .reorderable(true)
            .css_classes(["data-table"])
            .build();
        let column_view = view.clone();
        let item_view = ItemView::new(move |selection| {
            column_view.set_model(Some(selection));
            (
                column_view.clone().upcast(),
                Box::new(move |position, flags| column_view.scroll_to(position, None, flags, None)),
            )
        });
        let list = Rc::new(SoundList {
            item_view,
            view,
            machine_names: Rc::default(),
            sort_columns: RefCell::default(),
            on_sort_changed: RefCell::default(),
        });
        list.add_columns();
        if let Some(sorter) = list.view.sorter() {
            let weak = Rc::downgrade(&list);
            sorter.connect_changed(move |_, _| {
                let Some(list) = weak.upgrade() else { return };
                if let Some(on_sort_changed) = list.on_sort_changed.borrow().as_ref() {
                    on_sort_changed();
                }
            });
        }
        list
    }

    fn add_columns(self: &Rc<Self>) {
        let machine_names = self.machine_names.clone();
        let machines_of = move |sound: &Sound| {
            let all_names = machine_names.borrow();
            let mut sound_machines: Vec<&str> = sound
                .machine_ids
                .iter()
                .filter_map(|machine_id| all_names.get(machine_id).map(String::as_str))
                .collect();
            sound_machines.sort();
            sound_machines.join(", ")
        };
        let length_of = |sound: &Sound| sound.seconds.map(format::duration).unwrap_or_default();
        self.add_column(&t!("column.name"), Some(SortBy::Name), 270, true, |sound| sound.name.clone());
        self.add_column(&t!("group.instrument"), Some(SortBy::Instrument), 100, false, |sound| {
            names::instrument(&sound.instrument)
        });
        self.add_column(&t!("group.machine"), None, 95, false, machines_of);
        self.add_column(&t!("group.genre"), Some(SortBy::Genre), 95, false, |sound| sound.genre.to_string());
        self.add_column(&t!("group.kind"), Some(SortBy::Kind), 90, false, |sound| names::kind(&sound.kind));
        self.add_column(&t!("column.length"), Some(SortBy::Length), 70, false, length_of);
        self.add_column(&t!("column.folder"), Some(SortBy::Folder), 170, true, |sound| {
            sound.folder_text.to_string()
        });
        self.add_column(&t!("column.format"), None, 180, false, names::sound_format);
        self.add_column(&t!("column.added"), Some(SortBy::Added), 115, false, |sound| {
            format::date(sound.arrival_secs)
        });
    }

    fn add_column(
        self: &Rc<Self>,
        title: &str,
        sort_by: Option<SortBy>,
        width: i32,
        expands: bool,
        text_of: impl Fn(&Sound) -> String + 'static,
    ) {
        let text_of: Rc<SoundText> = Rc::new(text_of);
        let is_name = sort_by == Some(SortBy::Name);
        let factory = gtk::SignalListItemFactory::new();
        let weak = Rc::downgrade(&self.item_view);
        factory.connect_setup(move |_, item| {
            let Some(list_item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let label =
                gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).build();
            if !is_name {
                if sort_by == Some(SortBy::Folder) {
                    // If the text is too long, its beginning is cut: the nearest folder, at the end, says most.
                    label.set_ellipsize(gtk::pango::EllipsizeMode::Start);
                }
                label.add_css_class("dim-label");
                add_drag_and_menu(&weak, list_item, label.upcast_ref(), |_, _, _| ());
                list_item.set_child(Some(&label));
                return;
            }
            let cell = NameCell::new(label);
            add_drag_and_menu(&weak, list_item, cell.line.upcast_ref(), |_, _, _| ());
            let click = gtk::GestureClick::new();
            let weak_item = list_item.downgrade();
            click.connect_pressed(move |click, _, _, _| {
                let clicked_item = weak_item
                    .upgrade()
                    .and_then(|list_item| list_item.item())
                    .and_then(|object| item_of(&object));
                let Some(ShownItem::Group(group, _)) = clicked_item else { return };
                // (A click on the arrow only opens or closes the group. It doesn't choose or play it.)
                click.set_state(gtk::EventSequenceState::Claimed);
                if let Some(arrow) = click.widget() {
                    let _ = arrow.activate_action("win.open-group", Some(&group.id.to_variant()));
                }
            });
            cell.arrow.add_controller(click);
            list_item.set_child(Some(&cell.line));
        });
        factory.connect_bind(move |_, item| {
            let Some(list_item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let Some(item) = list_item.item().and_then(|object| item_of(&object)) else { return };
            if let Some(cell) = NameCell::from_list_item(list_item).filter(|_| is_name) {
                cell.show_item(list_item, &item);
            } else if let (Some(label), Some(sound)) =
                (list_item.child().and_downcast::<gtk::Label>(), item.main_sound())
            {
                show_text(&label, &text_of(sound));
            }
        });
        let column = gtk::ColumnViewColumn::builder()
            .title(title)
            .factory(&factory)
            .resizable(true)
            .expand(expands)
            .fixed_width(width)
            .build();
        if let Some(sort_by) = sort_by {
            // The sounds are put in order by `browse`, not by GTK: the sorter only gives the header its arrow.
            column.set_sorter(Some(&gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal)));
            self.sort_columns.borrow_mut().push((column.clone(), sort_by));
        }
        self.view.append_column(&column);
    }

    pub fn connect_sort_changed(&self, callback: impl Fn() + 'static) {
        self.on_sort_changed.replace(Some(Box::new(callback)));
    }

    /// The order that the user chose with a column's header, and whether it is reversed.
    pub fn sort_order(&self) -> (SortBy, bool) {
        let sorter = self.view.sorter().and_downcast::<gtk::ColumnViewSorter>();
        let Some((column, order)) =
            sorter.and_then(|sorter| Some((sorter.primary_sort_column()?, sorter.primary_sort_order())))
        else {
            return (SortBy::Name, false);
        };
        let sort_by = self
            .sort_columns
            .borrow()
            .iter()
            .find(|(known_column, _)| *known_column == column)
            .map(|(_, sort_by)| *sort_by)
            .unwrap_or_default();
        (sort_by, order == gtk::SortType::Descending)
    }
}
