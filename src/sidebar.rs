//! The sidebar: all sounds, the favourites, the kits and packs, and a heading for each facet, such as Instrument. A
//! click on a row under a heading shows only the sounds with that value. In the filters above the list
//! several values can be chosen.

use std::rc::Rc;

use adw::prelude::*;

use crate::rows::{ChoiceList, ChoiceRow, FilterContents, OnRowAction, RowAction};
use digistiph_core::browse::Facet;
use digistiph_core::library::{Collection, CollectionKind};
use digistiph_core::names;

/// The facets in the sidebar. (Format is only among the filters.)
const SIDEBAR_FACETS: [Facet; 5] = [Facet::Instrument, Facet::Machine, Facet::Genre, Facet::Kind, Facet::Tag];

struct Section {
    expander: gtk::Expander,
    choice_list: Rc<ChoiceList>,
}

pub struct Sidebar {
    pub widget: gtk::ScrolledWindow,
    top_section: Section,
    collection_section: Section,
    facet_sections: Vec<(Facet, Section)>,
}

impl Sidebar {
    pub fn new(on_action: OnRowAction) -> Sidebar {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
        column.set_margin_top(6);
        column.set_margin_bottom(12);
        column.set_margin_start(6);
        column.set_margin_end(6);
        let make_section = |title: Option<&str>| {
            let choice_list = ChoiceList::new(on_action.clone());
            let expander = gtk::Expander::builder().expanded(true).build();
            match title {
                Some(title) => {
                    let label = gtk::Label::builder().label(title).css_classes(["heading"]).build();
                    expander.set_label_widget(Some(&label));
                    choice_list.list.update_property(&[gtk::accessible::Property::Label(title)]);
                    expander.set_child(Some(&choice_list.list));
                    column.append(&expander);
                }
                None => column.append(&choice_list.list),
            }
            Section { expander, choice_list }
        };
        let top_section = make_section(None);
        let collection_section = make_section(Some(&t!("sidebar.collections")));
        let facet_sections =
            SIDEBAR_FACETS.map(|facet| (facet, make_section(Some(&names::facet(facet))))).into();
        let widget = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&column)
            .vexpand(true)
            .build();
        Sidebar { widget, top_section, collection_section, facet_sections }
    }

    /// The kits and packs, and which of them is open.
    pub fn show_collections(&self, collections: &[Collection], open_id: Option<i64>) {
        let make_row = |collection: &Collection| ChoiceRow {
            action: RowAction::OpenCollection(collection.id),
            name: collection.name.clone(),
            count: Some(collection.sound_count),
            is_on: open_id == Some(collection.id),
            icon: Some(if collection.kind == CollectionKind::Kit {
                "view-grid-symbolic"
            } else {
                "view-list-symbolic"
            }),
        };
        self.collection_section.choice_list.show_rows(collections.iter().map(make_row).collect());
        self.collection_section.expander.set_visible(!collections.is_empty());
    }

    pub fn show_contents(&self, contents: &FilterContents) {
        let filter = contents.filter;
        self.top_section.choice_list.show_rows(vec![
            ChoiceRow {
                action: RowAction::ShowAll,
                name: t!("sidebar.all"),
                count: Some(contents.sound_count),
                is_on: filter.is_empty(),
                icon: Some("audio-x-generic-symbolic"),
            },
            ChoiceRow {
                action: RowAction::ToggleFavourites,
                name: t!("sidebar.favourites"),
                count: Some(contents.favourite_count),
                is_on: filter.is_favourites_only,
                icon: Some("starred-symbolic"),
            },
        ]);
        for (facet, section) in &self.facet_sections {
            let mut rows = contents.rows_of(*facet, RowAction::ChooseOnly);
            section.expander.set_visible(!rows.is_empty() || *facet == Facet::Machine);
            if *facet == Facet::Machine {
                rows.push(ChoiceRow {
                    action: RowAction::NewMachine,
                    name: t!("sidebar.new_machine"),
                    count: None,
                    is_on: false,
                    icon: Some("list-add-symbolic"),
                });
            }
            section.choice_list.show_rows(rows);
        }
    }
}
