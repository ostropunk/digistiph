//! The sidebar: everything, the favourites, kits and packs, and the groups that sounds are sorted in. A row in a
//! group shows only that; the filters above the list can show several.

use std::rc::Rc;

use adw::prelude::*;

use crate::rows::{Contents, OnPick, Pick, Row, Rows};
use digistiph_core::browse::Facet;
use digistiph_core::library::{Collection, CollectionKind};
use digistiph_core::names;

/// The groups here. (The rest are only among the filters.)
const GROUPS: [Facet; 5] = [Facet::Instrument, Facet::Machine, Facet::Genre, Facet::Kind, Facet::Tag];

struct Group {
    expander: gtk::Expander,
    rows: Rc<Rows>,
}

pub struct Sidebar {
    pub widget: gtk::ScrolledWindow,
    top: Group,
    collections: Group,
    groups: Vec<(Facet, Group)>,
}

impl Sidebar {
    pub fn new(on_pick: OnPick) -> Sidebar {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
        column.set_margin_top(6);
        column.set_margin_bottom(12);
        column.set_margin_start(6);
        column.set_margin_end(6);
        let make = |title: Option<&str>| {
            let rows = Rows::new(on_pick.clone());
            let expander = gtk::Expander::builder().expanded(true).build();
            match title {
                Some(title) => {
                    let label = gtk::Label::builder().label(title).css_classes(["heading"]).build();
                    expander.set_label_widget(Some(&label));
                    rows.list.update_property(&[gtk::accessible::Property::Label(title)]);
                    expander.set_child(Some(&rows.list));
                    column.append(&expander);
                }
                None => column.append(&rows.list),
            }
            Group { expander, rows }
        };
        let top = make(None);
        let collections = make(Some(&t!("sidebar.collections")));
        let groups = GROUPS.map(|f| (f, make(Some(&names::facet(f))))).into();
        let widget = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&column)
            .vexpand(true)
            .build();
        Sidebar { widget, top, collections, groups }
    }

    /// The kits and packs, and which of them is open.
    pub fn show_collections(&self, all: &[Collection], open: Option<i64>) {
        let of = |k: &Collection| Row {
            pick: Pick::Open(k.id),
            name: k.name.clone(),
            count: Some(k.sound_count),
            is_on: open == Some(k.id),
            icon: Some(if k.kind == CollectionKind::Kit {
                "view-grid-symbolic"
            } else {
                "view-list-symbolic"
            }),
        };
        self.collections.rows.fill(all.iter().map(of).collect());
        self.collections.expander.set_visible(!all.is_empty());
    }

    pub fn show(&self, c: &Contents) {
        let f = c.filter;
        self.top.rows.fill(vec![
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
                is_on: f.is_favourites_only,
                icon: Some("starred-symbolic"),
            },
        ]);
        for (facet, group) in &self.groups {
            let mut rows = c.rows(*facet, Pick::Only);
            group.expander.set_visible(!rows.is_empty() || *facet == Facet::Machine);
            if *facet == Facet::Machine {
                rows.push(Row {
                    pick: Pick::NewMachine,
                    name: t!("sidebar.new_machine"),
                    count: None,
                    is_on: false,
                    icon: Some("list-add-symbolic"),
                });
            }
            group.rows.fill(rows);
        }
    }
}
