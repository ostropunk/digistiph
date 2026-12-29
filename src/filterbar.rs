//! The filters above the list: a button for each facet, such as Instrument, with rows to tick. If several rows are
//! ticked under one button, a sound shows if it fits any of them.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::rows::{ChoiceList, ChoiceRow, FilterContents, OnRowAction, RowAction};
use crate::ui;
use digistiph_core::browse::Facet;
use digistiph_core::names;

struct FacetButton {
    facet: Facet,
    button: gtk::MenuButton,
    label: gtk::Label,
    popover: gtk::Popover,
    choice_list: Rc<ChoiceList>,
    /// The rows to show the next time the popover opens. `None`: those that it has are up to date.
    pending_rows: Rc<RefCell<Option<Vec<ChoiceRow>>>>,
}

pub struct FilterBar {
    pub widget: adw::WrapBox,
    facet_buttons: Vec<FacetButton>,
}

impl FilterBar {
    /// `show_all_button`: the button that takes all filters off. It goes at the end of the line.
    pub fn new(on_action: OnRowAction, show_all_button: &gtk::Button) -> FilterBar {
        let widget = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(2)
            .build();
        let make_button = |facet: Facet| {
            let choice_list = ChoiceList::new(on_action.clone());
            choice_list.list.update_property(&[gtk::accessible::Property::Label(&names::facet(facet))]);
            let scroll = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(420)
                .width_request(230)
                .child(&choice_list.list)
                .build();
            let popover = gtk::Popover::builder().child(&scroll).build();
            let label =
                gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).max_width_chars(32).build();
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            line.append(&label);
            line.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
            let button = gtk::MenuButton::builder().child(&line).popover(&popover).build();
            widget.append(&button);
            let pending_rows = Rc::new(RefCell::new(None::<Vec<ChoiceRow>>));
            let (list_to_fill, rows_to_show) = (choice_list.clone(), pending_rows.clone());
            popover.connect_show(move |_| {
                if let Some(rows) = rows_to_show.take() {
                    list_to_fill.show_rows(rows);
                }
            });
            FacetButton { facet, button, label, popover, choice_list, pending_rows }
        };
        let facet_buttons = Facet::ALL.map(make_button).into();
        widget.append(show_all_button);
        FilterBar { widget, facet_buttons }
    }

    pub fn show_contents(&self, contents: &FilterContents) {
        for facet_button in &self.facet_buttons {
            let mut rows = contents.rows_of(facet_button.facet, RowAction::Toggle);
            let chosen_names: Vec<&str> =
                rows.iter().filter(|row| row.is_on).map(|row| row.name.as_str()).collect();
            let name = names::facet(facet_button.facet);
            let is_any = chosen_names.is_empty();
            facet_button.label.set_text(&if is_any {
                name
            } else {
                format!("{name}: {}", chosen_names.join(", "))
            });
            ui::mark_chosen(&facet_button.button, !is_any);
            // (With one row there is nothing to choose between.)
            facet_button.button.set_visible(!is_any || rows.len() > 1);
            let any_row = ChoiceRow {
                action: RowAction::ClearFacet(facet_button.facet),
                name: t!("filter.any"),
                count: None,
                is_on: is_any,
                icon: None,
            };
            rows.insert(0, any_row);
            if facet_button.popover.is_visible() {
                facet_button.choice_list.show_rows(rows);
            } else {
                facet_button.pending_rows.replace(Some(rows));
            }
        }
    }
}
