//! The sidebar: everything, the favourites, kits and packs, and the groups that sounds are sorted in. A
//! row in a group is on or off; what is on in different groups goes together.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;

use crate::browse::{self, Facet, Filter, Value};
use crate::library::{Collection, Kind, Named};
use crate::{names, ui};

/// What a row does.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    All,
    Favourites,
    Open(i64),
    Toggle(Facet, Value),
    NewMachine,
    EditMachine(i64),
}

struct Group {
    expander: gtk::Expander,
    rows: gtk::ListBox,
    /// What the rows are now.
    shows: RefCell<Vec<Pick>>,
}

pub struct Sidebar {
    pub widget: gtk::ScrolledWindow,
    top: Group,
    collections: Group,
    groups: Vec<(Facet, Group)>,
    on_pick: RefCell<Option<Rc<dyn Fn(Pick)>>>,
}

/// What a row shows.
struct Row {
    pick: Pick,
    name: String,
    count: Option<usize>,
    is_on: bool,
    icon: Option<&'static str>,
}

/// All there is to show.
pub struct Contents<'a> {
    pub filter: &'a Filter,
    pub counts: &'a HashMap<Facet, HashMap<Value, usize>>,
    pub all: usize,
    pub favourites: usize,
    pub collections: &'a [Collection],
    pub open: Option<i64>,
    pub machines: &'a [Named],
    pub tags: &'a [Named],
}

impl Sidebar {
    pub fn new() -> Rc<Sidebar> {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
        column.set_margin_top(6);
        column.set_margin_bottom(12);
        column.set_margin_start(6);
        column.set_margin_end(6);
        let make = |title: Option<&str>| {
            let rows = gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .css_classes(["navigation-sidebar"])
                .build();
            let expander = gtk::Expander::builder().expanded(true).build();
            match title {
                Some(title) => {
                    let label = gtk::Label::builder().label(title).css_classes(["heading"]).build();
                    expander.set_label_widget(Some(&label));
                    rows.update_property(&[gtk::accessible::Property::Label(title)]);
                    expander.set_child(Some(&rows));
                    column.append(&expander);
                }
                None => column.append(&rows),
            }
            Group { expander, rows, shows: RefCell::default() }
        };
        let top = make(None);
        let collections = make(Some(&t!("sidebar.collections")));
        let groups = Facet::ALL.map(|f| (f, make(Some(&names::facet(f))))).into();
        let widget = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&column)
            .vexpand(true)
            .build();
        let bar = Rc::new(Sidebar { widget, top, collections, groups, on_pick: RefCell::default() });
        for g in bar.all_groups() {
            let weak = Rc::downgrade(&bar);
            g.rows.connect_row_activated(move |rows, row| {
                let Some(b) = weak.upgrade() else { return };
                let group = b.all_groups().find(|g| g.rows == *rows);
                let pick = group.and_then(|g| g.shows.borrow().get(row.index() as usize).cloned());
                b.pick(pick);
            });
        }
        bar
    }

    fn all_groups(&self) -> impl Iterator<Item = &Group> {
        [&self.top, &self.collections].into_iter().chain(self.groups.iter().map(|(_, g)| g))
    }

    fn pick(&self, pick: Option<Pick>) {
        let f = self.on_pick.borrow().clone();
        if let (Some(pick), Some(f)) = (pick, f) {
            f(pick);
        }
    }

    pub fn connect_pick(&self, f: impl Fn(Pick) + 'static) {
        self.on_pick.replace(Some(Rc::new(f)));
    }

    pub fn show(self: &Rc<Self>, c: &Contents) {
        let f = c.filter;
        let top = vec![
            Row {
                pick: Pick::All,
                name: t!("sidebar.all"),
                count: Some(c.all),
                is_on: f.is_empty(),
                icon: Some("audio-x-generic-symbolic"),
            },
            Row {
                pick: Pick::Favourites,
                name: t!("sidebar.favourites"),
                count: Some(c.favourites),
                is_on: f.favourites,
                icon: Some("starred-symbolic"),
            },
        ];
        self.fill(&self.top, top);
        let of = |k: &Collection| Row {
            pick: Pick::Open(k.id),
            name: k.name.clone(),
            count: Some(k.count),
            is_on: c.open == Some(k.id),
            icon: Some(if k.kind == Kind::Kit { "view-grid-symbolic" } else { "view-list-symbolic" }),
        };
        self.fill(&self.collections, c.collections.iter().map(of).collect());
        self.collections.expander.set_visible(!c.collections.is_empty());

        let nothing = HashMap::new();
        for (facet, group) in &self.groups {
            let facet = *facet;
            let counts = c.counts.get(&facet).unwrap_or(&nothing);
            let chosen = f.chosen.get(&facet);
            let list = if facet == Facet::Machine { c.machines } else { c.tags };
            let name_of = |id: i64| list.iter().find(|n| n.id == id).map(|n| n.name.clone());
            let mut rows: Vec<Row> = browse::rows(facet, counts, chosen, list)
                .into_iter()
                .map(|v| Row {
                    name: names::value(facet, &v, name_of),
                    count: Some(counts.get(&v).copied().unwrap_or(0)),
                    is_on: chosen == Some(&v),
                    pick: Pick::Toggle(facet, v),
                    icon: None,
                })
                .collect();
            group.expander.set_visible(!rows.is_empty() || facet == Facet::Machine);
            if facet == Facet::Machine {
                rows.push(Row {
                    pick: Pick::NewMachine,
                    name: t!("sidebar.new_machine"),
                    count: None,
                    is_on: false,
                    icon: Some("list-add-symbolic"),
                });
            }
            self.fill(group, rows);
        }
    }

    /// Shows `rows`. The widgets stay if there are the same rows, so the focus does too.
    fn fill(self: &Rc<Self>, group: &Group, rows: Vec<Row>) {
        let picks: Vec<Pick> = rows.iter().map(|r| r.pick.clone()).collect();
        let is_same = *group.shows.borrow() == picks;
        let had_focus = group
            .rows
            .root()
            .and_then(|r| r.focus())
            .and_then(|f| {
                if f.is::<gtk::ListBoxRow>() { Some(f) } else { f.ancestor(gtk::ListBoxRow::static_type()) }
            })
            .and_downcast::<gtk::ListBoxRow>()
            .filter(|r| r.is_ancestor(&group.rows))
            .and_then(|r| group.shows.borrow().get(r.index() as usize).cloned());
        if !is_same {
            group.shows.replace(picks);
            group.rows.remove_all();
            for row in &rows {
                group.rows.append(&self.make_row(row));
            }
        }
        for (i, row) in rows.iter().enumerate() {
            let Some(widget) = group.rows.row_at_index(i as i32) else { continue };
            update(&widget, row);
        }
        if let Some(i) =
            had_focus.filter(|_| !is_same).and_then(|p| group.shows.borrow().iter().position(|q| *q == p))
        {
            if let Some(row) = group.rows.row_at_index(i as i32) {
                row.grab_focus();
            }
        }
    }

    fn make_row(self: &Rc<Self>, row: &Row) -> gtk::ListBoxRow {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        // (A tick, not only a colour, says that a row is on.)
        let tick = gtk::Image::from_icon_name(row.icon.unwrap_or("object-select-symbolic"));
        line.append(&tick);
        let name =
            gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
        line.append(&name);
        line.append(&gtk::Label::builder().css_classes(["dim-label", "numeric", "caption"]).build());
        if let Pick::Toggle(Facet::Machine, Value::Id(id)) = row.pick {
            let label = t!("sidebar.edit_machine", name = row.name);
            let edit = ui::row_button("document-edit-symbolic", &label);
            let weak = Rc::downgrade(self);
            edit.connect_clicked(move |_| {
                if let Some(b) = weak.upgrade() {
                    b.pick(Some(Pick::EditMachine(id)));
                }
            });
            line.append(&edit);
        }
        gtk::ListBoxRow::builder().child(&line).build()
    }
}

fn update(widget: &gtk::ListBoxRow, row: &Row) {
    let Some(line) = widget.child() else { return };
    let tick = line.first_child();
    let name = tick.as_ref().and_then(|t| t.next_sibling()).and_downcast::<gtk::Label>();
    let count = name.as_ref().and_then(|n| n.next_sibling()).and_downcast::<gtk::Label>();
    if let Some(tick) = tick.filter(|_| row.icon.is_none()) {
        tick.set_opacity(if row.is_on { 1.0 } else { 0.0 });
    }
    let number = row.count.map(|n| n.to_string()).unwrap_or_default();
    if let Some(n) = name {
        n.set_text(&row.name);
    }
    if let Some(c) = count {
        c.set_text(&number);
    }
    if row.is_on {
        widget.add_css_class("digistiph-on");
    } else {
        widget.remove_css_class("digistiph-on");
    }
    let mut spoken = format!("{} {number}", row.name);
    if row.is_on {
        spoken = format!("{spoken}, {}", t!("sidebar.chosen"));
    }
    widget.update_property(&[gtk::accessible::Property::Label(spoken.trim())]);
}
