//! Lists of rows to choose from, as in the sidebar and the filters: a tick or an icon, a name and a number.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::ui;
use digistiph_core::browse::{self, Facet, FacetValue, Filter};
use digistiph_core::library::NamedId;
use digistiph_core::names;

/// What a click on a row does.
#[derive(Clone, Debug, PartialEq)]
pub enum RowAction {
    ShowAll,
    ToggleFavourites,
    OpenCollection(i64),
    /// Chooses this value and no other in the facet. If it is the only one already, takes it off.
    ChooseOnly(Facet, FacetValue),
    /// Chooses this value too, or takes it off if it is chosen.
    Toggle(Facet, FacetValue),
    /// Takes off all that is chosen in the facet.
    ClearFacet(Facet),
    NewMachine,
    EditMachine(i64),
}

pub type OnRowAction = Rc<dyn Fn(RowAction)>;

/// What a row shows.
pub struct ChoiceRow {
    pub action: RowAction,
    pub name: String,
    pub count: Option<usize>,
    pub is_on: bool,
    /// An icon that shows in place of the tick.
    pub icon: Option<&'static str>,
}

/// What the sidebar and the filters show: the filter, how many sounds each value has, and all machines and tags.
pub struct FilterContents<'a> {
    pub filter: &'a Filter,
    pub counts: &'a std::collections::HashMap<Facet, std::collections::HashMap<FacetValue, usize>>,
    pub sound_count: usize,
    pub favourite_count: usize,
    pub machines: &'a [NamedId],
    pub tags: &'a [NamedId],
}

impl FilterContents<'_> {
    /// The rows of a facet. `action_for`: what a click on the row of a value does.
    pub fn rows_of(&self, facet: Facet, action_for: fn(Facet, FacetValue) -> RowAction) -> Vec<ChoiceRow> {
        let no_counts = Default::default();
        let counts = self.counts.get(&facet).unwrap_or(&no_counts);
        let machines_or_tags = if facet == Facet::Machine { self.machines } else { self.tags };
        let name_of =
            |id: i64| machines_or_tags.iter().find(|item| item.id == id).map(|item| item.name.clone());
        browse::facet_rows(facet, counts, self.filter.chosen_values.get(&facet), machines_or_tags)
            .into_iter()
            .map(|value| ChoiceRow {
                name: names::facet_value(facet, &value, name_of),
                count: Some(counts.get(&value).copied().unwrap_or(0)),
                is_on: self.filter.is_chosen(facet, &value),
                action: action_for(facet, value),
                icon: None,
            })
            .collect()
    }
}

pub struct ChoiceList {
    pub list: gtk::ListBox,
    /// The actions of the rows that show now, in their order.
    shown_actions: RefCell<Vec<RowAction>>,
    on_action: OnRowAction,
}

impl ChoiceList {
    pub fn new(on_action: OnRowAction) -> Rc<ChoiceList> {
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["navigation-sidebar"])
            .build();
        let choice_list = Rc::new(ChoiceList { list, shown_actions: RefCell::default(), on_action });
        let weak = Rc::downgrade(&choice_list);
        choice_list.list.connect_row_activated(move |_, row| {
            let Some(choice_list) = weak.upgrade() else { return };
            let action = choice_list.shown_actions.borrow().get(row.index() as usize).cloned();
            if let Some(action) = action {
                (choice_list.on_action)(action);
            }
        });
        choice_list
    }

    /// Shows `rows`. If they do the same as before, their widgets are kept. If not, new ones are made, and the row that had the
    /// focus gets it back.
    pub fn show_rows(&self, rows: Vec<ChoiceRow>) {
        let new_actions: Vec<RowAction> = rows.iter().map(|row| row.action.clone()).collect();
        let are_same_rows = *self.shown_actions.borrow() == new_actions;
        let focused_action = ui::focus_within(&self.list)
            .and_then(|focus| {
                if focus.is::<gtk::ListBoxRow>() {
                    Some(focus)
                } else {
                    focus.ancestor(gtk::ListBoxRow::static_type())
                }
            })
            .and_downcast::<gtk::ListBoxRow>()
            .and_then(|row_widget| self.shown_actions.borrow().get(row_widget.index() as usize).cloned());
        if !are_same_rows {
            self.shown_actions.replace(new_actions);
            self.list.remove_all();
            for row in &rows {
                self.list.append(&self.make_row(row));
            }
        }
        for (i, row) in rows.iter().enumerate() {
            if let Some(widget) = self.list.row_at_index(i as i32) {
                update_row(&widget, row);
            }
        }
        let focus_index = focused_action.filter(|_| !are_same_rows).and_then(|action| {
            self.shown_actions.borrow().iter().position(|shown_action| *shown_action == action)
        });
        if let Some(row) = focus_index.and_then(|i| self.list.row_at_index(i as i32)) {
            row.grab_focus();
        }
    }

    fn make_row(&self, row: &ChoiceRow) -> gtk::ListBoxRow {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        // (A tick, not only a colour, says that a row is on.)
        let tick = gtk::Image::from_icon_name(row.icon.unwrap_or("object-select-symbolic"));
        line.append(&tick);
        let name =
            gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
        line.append(&name);
        line.append(&gtk::Label::builder().css_classes(["dim-label", "numeric", "caption"]).build());
        if let RowAction::ChooseOnly(Facet::Machine, FacetValue::Id(id)) = row.action {
            let edit_button = ui::row_button("document-edit-symbolic", "");
            let on_action = self.on_action.clone();
            edit_button.connect_clicked(move |_| on_action(RowAction::EditMachine(id)));
            line.append(&edit_button);
        }
        gtk::ListBoxRow::builder().child(&line).build()
    }
}

fn update_row(widget: &gtk::ListBoxRow, row: &ChoiceRow) {
    let Some(line) = widget.child() else { return };
    let tick = line.first_child();
    let name = tick.as_ref().and_then(|tick| tick.next_sibling()).and_downcast::<gtk::Label>();
    let count = name.as_ref().and_then(|name| name.next_sibling()).and_downcast::<gtk::Label>();
    if let Some(tick) = tick.filter(|_| row.icon.is_none()) {
        tick.set_opacity(if row.is_on { 1.0 } else { 0.0 });
    }
    let number = row.count.map(|count| count.to_string()).unwrap_or_default();
    if let Some(name) = name {
        name.set_text(&row.name);
    }
    if let Some(count) = count {
        count.set_text(&number);
        // (Only a machine has a button after the count.)
        if let Some(edit_button) = count.next_sibling() {
            ui::set_tooltip_and_label(&edit_button, &t!("sidebar.edit_machine", name = row.name));
        }
    }
    ui::mark_chosen(widget, row.is_on);
    let mut spoken = format!("{} {number}", row.name);
    if row.is_on {
        spoken = format!("{spoken}, {}", t!("sidebar.chosen"));
    }
    widget.update_property(&[gtk::accessible::Property::Label(spoken.trim())]);
}
