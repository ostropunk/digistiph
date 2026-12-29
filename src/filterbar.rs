//! The filters above the list: a button for each group, with its rows to tick. In a group, any of what is
//! ticked will do.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::rows::{Contents, OnPick, Pick, Row, Rows};
use crate::ui;
use digistiph_core::browse::Facet;
use digistiph_core::names;

struct Group {
    facet: Facet,
    button: gtk::MenuButton,
    label: gtk::Label,
    popover: gtk::Popover,
    rows: Rc<Rows>,
    /// What the rows are to be as soon as they show, if that is something else than now.
    next: Rc<RefCell<Option<Vec<Row>>>>,
}

pub struct FilterBar {
    pub widget: adw::WrapBox,
    groups: Vec<Group>,
}

impl FilterBar {
    /// `show_all`: takes all filters off, at the end of the line.
    pub fn new(on_pick: OnPick, show_all: &gtk::Button) -> FilterBar {
        let widget = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(2)
            .build();
        let make = |facet: Facet| {
            let rows = Rows::new(on_pick.clone());
            rows.list.update_property(&[gtk::accessible::Property::Label(&names::facet(facet))]);
            let scroll = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(420)
                .width_request(230)
                .child(&rows.list)
                .build();
            let popover = gtk::Popover::builder().child(&scroll).build();
            let label =
                gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).max_width_chars(32).build();
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            line.append(&label);
            line.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
            let button = gtk::MenuButton::builder().child(&line).popover(&popover).build();
            widget.append(&button);
            let next = Rc::new(RefCell::new(None::<Vec<Row>>));
            let (r, n) = (rows.clone(), next.clone());
            popover.connect_show(move |_| {
                if let Some(rows) = n.take() {
                    r.fill(rows);
                }
            });
            Group { facet, button, label, popover, rows, next }
        };
        let groups = Facet::ALL.map(make).into();
        widget.append(show_all);
        FilterBar { widget, groups }
    }

    pub fn show(&self, c: &Contents) {
        for g in &self.groups {
            let mut rows = c.rows(g.facet, Pick::Toggle);
            let on: Vec<&str> = rows.iter().filter(|r| r.is_on).map(|r| r.name.as_str()).collect();
            let name = names::facet(g.facet);
            let is_any = on.is_empty();
            g.label.set_text(&if is_any { name } else { format!("{name}: {}", on.join(", ")) });
            ui::mark_on(&g.button, !is_any);
            // (With one row there is nothing to choose between.)
            g.button.set_visible(!is_any || rows.len() > 1);
            let any = Row {
                pick: Pick::Any(g.facet),
                name: t!("filter.any"),
                count: None,
                is_on: is_any,
                icon: None,
            };
            rows.insert(0, any);
            if g.popover.is_visible() {
                g.rows.fill(rows);
            } else {
                g.next.replace(Some(rows));
            }
        }
    }
}
