//! Lists of rows to choose from, as in the sidebar and the filters: a tick or an icon, a name and a number.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::browse::{self, Facet, Filter, Value};
use crate::library::{Collection, Named};
use crate::{names, ui};

/// What a row does.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    All,
    Favourites,
    Open(i64),
    /// Shows only this of the group, or all of it again.
    Only(Facet, Value),
    /// This too, or no longer.
    Toggle(Facet, Value),
    /// Everything in the group.
    Any(Facet),
    NewMachine,
    EditMachine(i64),
}

pub type OnPick = Rc<dyn Fn(Pick)>;

/// What a row shows.
pub struct Row {
    pub pick: Pick,
    pub name: String,
    pub count: Option<usize>,
    pub is_on: bool,
    /// In place of the tick.
    pub icon: Option<&'static str>,
}

/// All there is to show.
pub struct Contents<'a> {
    pub filter: &'a Filter,
    pub counts: &'a std::collections::HashMap<Facet, std::collections::HashMap<Value, usize>>,
    pub all: usize,
    pub favourites: usize,
    pub collections: &'a [Collection],
    pub open: Option<i64>,
    pub machines: &'a [Named],
    pub tags: &'a [Named],
}

impl Contents<'_> {
    /// The rows of a group. `pick`: what choosing one does.
    pub fn rows(&self, facet: Facet, pick: fn(Facet, Value) -> Pick) -> Vec<Row> {
        let nothing = Default::default();
        let counts = self.counts.get(&facet).unwrap_or(&nothing);
        let list = if facet == Facet::Machine { self.machines } else { self.tags };
        let name_of = |id: i64| list.iter().find(|n| n.id == id).map(|n| n.name.clone());
        browse::rows(facet, counts, self.filter.chosen.get(&facet), list)
            .into_iter()
            .map(|v| Row {
                name: names::value(facet, &v, name_of),
                count: Some(counts.get(&v).copied().unwrap_or(0)),
                is_on: self.filter.is_on(facet, &v),
                pick: pick(facet, v),
                icon: None,
            })
            .collect()
    }
}

pub struct Rows {
    pub list: gtk::ListBox,
    /// What the rows are now.
    shows: RefCell<Vec<Pick>>,
    on_pick: OnPick,
}

impl Rows {
    pub fn new(on_pick: OnPick) -> Rc<Rows> {
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["navigation-sidebar"])
            .build();
        let rows = Rc::new(Rows { list, shows: RefCell::default(), on_pick });
        let weak = Rc::downgrade(&rows);
        rows.list.connect_row_activated(move |_, row| {
            let Some(r) = weak.upgrade() else { return };
            let pick = r.shows.borrow().get(row.index() as usize).cloned();
            if let Some(pick) = pick {
                (r.on_pick)(pick);
            }
        });
        rows
    }

    /// Shows `rows`. The widgets stay if there are the same rows, so the focus does too.
    pub fn fill(&self, rows: Vec<Row>) {
        let picks: Vec<Pick> = rows.iter().map(|r| r.pick.clone()).collect();
        let is_same = *self.shows.borrow() == picks;
        let had_focus = ui::focus_in(&self.list)
            .and_then(|f| {
                if f.is::<gtk::ListBoxRow>() { Some(f) } else { f.ancestor(gtk::ListBoxRow::static_type()) }
            })
            .and_downcast::<gtk::ListBoxRow>()
            .and_then(|r| self.shows.borrow().get(r.index() as usize).cloned());
        if !is_same {
            self.shows.replace(picks);
            self.list.remove_all();
            for row in &rows {
                self.list.append(&self.make_row(row));
            }
        }
        for (i, row) in rows.iter().enumerate() {
            if let Some(widget) = self.list.row_at_index(i as i32) {
                update(&widget, row);
            }
        }
        let at =
            had_focus.filter(|_| !is_same).and_then(|p| self.shows.borrow().iter().position(|q| *q == p));
        if let Some(row) = at.and_then(|i| self.list.row_at_index(i as i32)) {
            row.grab_focus();
        }
    }

    fn make_row(&self, row: &Row) -> gtk::ListBoxRow {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        // (A tick, not only a colour, says that a row is on.)
        let tick = gtk::Image::from_icon_name(row.icon.unwrap_or("object-select-symbolic"));
        line.append(&tick);
        let name =
            gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
        line.append(&name);
        line.append(&gtk::Label::builder().css_classes(["dim-label", "numeric", "caption"]).build());
        if let Pick::Only(Facet::Machine, Value::Id(id)) = row.pick {
            let edit = ui::row_button("document-edit-symbolic", &t!("sidebar.edit_machine", name = row.name));
            let on_pick = self.on_pick.clone();
            edit.connect_clicked(move |_| on_pick(Pick::EditMachine(id)));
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
