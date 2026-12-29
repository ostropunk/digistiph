//! The panel on the right: the kit or pack that is open. A kit's 16 slots are always there, empty or not.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::digitakt::Elektroid;
use crate::items::Dragged;
use crate::library::{Collection, Item, Kind, SLOTS};
use crate::{fsx, keys, ui};

/// What the user does in the panel, for the window to carry out.
#[derive(Clone, Debug)]
pub enum Act {
    /// Hear what is there.
    Play(PathBuf),
    /// The same, if sounds play as soon as they are chosen.
    Choose(PathBuf),
    PlayOrStop,
    Remove(i64),
    Swap(i64, i64),
    /// Sounds from the list were dropped on a place, or below them all.
    Drop(Vec<i64>, Option<i64>),
}

pub struct Panel {
    pub widget: adw::ToolbarView,
    title: adw::WindowTitle,
    rows: gtk::ListBox,
    pub open: RefCell<Option<Collection>>,
    pub items: RefCell<Vec<Item>>,
    /// The choice is being put back, not made by the user.
    is_restoring: Cell<bool>,
    on_act: RefCell<Option<Rc<dyn Fn(Act)>>>,
}

impl Panel {
    pub fn new() -> Rc<Panel> {
        let title = adw::WindowTitle::new("", "");
        let header = adw::HeaderBar::builder()
            .title_widget(&title)
            .show_end_title_buttons(false)
            .show_start_title_buttons(false)
            .build();
        header.pack_start(&ui::icon_button("window-close-symbolic", &t!("kit.close"), "win.close-kit"));
        let menu =
            ui::menu(&[(t!("common.rename"), "win.rename-open"), (t!("common.delete"), "win.delete-open")]);
        let more = ui::menu_button("view-more-symbolic", &t!("kit.more"), &menu);
        header.pack_end(&more);
        let rows = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Browse)
            .css_classes(["navigation-sidebar"])
            .build();
        let empty = gtk::Label::builder()
            .label(t!("kit.pack_empty"))
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["dim-label"])
            .margin_top(24)
            .margin_start(18)
            .margin_end(18)
            .build();
        rows.set_placeholder(Some(&empty));
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&rows)
            .build();
        let buttons = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .halign(gtk::Align::Center)
            .margin_top(8)
            .margin_bottom(10)
            .build();
        let add_button = |label: String, action: &str, is_main: bool| {
            let button =
                gtk::Button::builder().label(label).action_name(action).css_classes(["pill"]).build();
            if is_main {
                button.add_css_class("suggested-action");
            }
            buttons.append(&button);
        };
        let can_send = Elektroid::find().is_some();
        if can_send {
            add_button(t!("kit.send"), "win.send", true);
        }
        add_button(t!("kit.export"), "win.export", !can_send);
        let widget = adw::ToolbarView::builder().content(&scroll).build();
        widget.add_top_bar(&header);
        widget.add_bottom_bar(&buttons);
        let panel = Rc::new(Panel {
            widget,
            title,
            rows,
            open: RefCell::default(),
            items: RefCell::default(),
            is_restoring: Cell::new(false),
            on_act: RefCell::default(),
        });
        panel.add_input();
        panel
    }

    pub fn connect_act(&self, f: impl Fn(Act) + 'static) {
        self.on_act.replace(Some(Rc::new(f)));
    }

    fn act(&self, act: Act) {
        let f = self.on_act.borrow().clone();
        if let Some(f) = f {
            f(act);
        }
    }

    pub fn open_id(&self) -> Option<i64> {
        self.open.borrow().as_ref().map(|c| c.id)
    }

    pub fn is_kit(&self) -> bool {
        self.open.borrow().as_ref().is_some_and(|c| c.kind == Kind::Kit)
    }

    /// The place chosen: 1 is the first.
    pub fn place(&self) -> Option<i64> {
        self.rows.selected_row().map(|r| i64::from(r.index()) + 1)
    }

    fn path_at(&self, place: i64) -> Option<PathBuf> {
        self.items.borrow().iter().find(|i| i.position == place).map(|i| i.path.clone())
    }

    pub fn choose(&self, place: i64) {
        self.is_restoring.set(true);
        self.rows.select_row(self.rows.row_at_index(place as i32 - 1).as_ref());
        self.is_restoring.set(false);
    }

    pub fn show(self: &Rc<Self>, open: Collection, items: Vec<Item>) {
        let is_other = self.open_id() != Some(open.id);
        let (place, has_focus) = (self.place().filter(|_| !is_other), ui::focus_in(&self.rows).is_some());
        self.title.set_title(&open.name);
        self.title.set_subtitle(&match open.kind {
            Kind::Kit => t!("kit.kit"),
            Kind::Pack => tn!("count.sounds", items.len()),
        });
        let is_kit = open.kind == Kind::Kit;
        let last = if is_kit { SLOTS } else { items.len() as i64 };
        self.open.replace(Some(open));
        self.is_restoring.set(true);
        self.rows.remove_all();
        for place in 1..=last {
            let item = items.iter().find(|i| i.position == place);
            self.rows.append(&self.make_row(place, item, is_kit));
        }
        self.items.replace(items);
        self.is_restoring.set(false);
        if last > 0 {
            self.choose(place.unwrap_or(1).min(last));
            if let Some(row) = self.rows.selected_row().filter(|_| has_focus) {
                row.grab_focus();
            }
        }
    }

    fn make_row(self: &Rc<Self>, place: i64, item: Option<&Item>, is_kit: bool) -> gtk::ListBoxRow {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let nr = gtk::Label::builder().label(place.to_string()).width_chars(3).xalign(1.0).build();
        nr.add_css_class("numeric");
        line.append(&nr);
        let name = match item {
            Some(i) => fsx::stem_of(&i.path),
            None => t!("kit.empty_slot"),
        };
        let label = gtk::Label::builder()
            .label(&name)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        label.set_tooltip_text(Some(name.as_str()).filter(|n| n.chars().count() > 24));
        if item.is_none() {
            label.add_css_class("dim-label");
        }
        line.append(&label);
        if item.is_some_and(|i| i.is_missing) {
            let gone = gtk::Image::from_icon_name("dialog-warning-symbolic");
            ui::set_label(&gone, &t!("kit.missing"));
            line.append(&gone);
        }
        let key = keys::SLOT_KEYS.chars().nth(place as usize - 1).filter(|_| is_kit);
        if let Some(key) = key {
            let key = key.to_uppercase().to_string();
            let cap =
                gtk::Label::builder().label(&key).css_classes(["dim-label", "caption", "monospace"]).build();
            cap.set_tooltip_text(Some(&t!("kit.slot_key", key = key)));
            line.append(&cap);
        }
        let row = gtk::ListBoxRow::builder().child(&line).build();
        row.update_property(&[gtk::accessible::Property::Label(&t!("kit.slot", nr = place, name = name))]);

        let drop =
            gtk::DropTarget::new(Dragged::static_type(), gdk::DragAction::COPY | gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |_, value, _, _| {
            let (Some(p), Ok(dragged)) = (weak.upgrade(), value.get::<Dragged>()) else { return false };
            let act = match dragged {
                Dragged::Sounds(ids) => Act::Drop(ids, Some(place)),
                Dragged::Slot(from) => Act::Swap(from, place),
            };
            // (The row goes away with what this does: not in the middle of the drop.)
            glib::idle_add_local_once(move || p.act(act));
            true
        });
        row.add_controller(drop);
        if item.is_some() {
            let drag = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).build();
            drag.connect_prepare(move |_, _, _| {
                Some(gdk::ContentProvider::for_value(&Dragged::Slot(place).to_value()))
            });
            row.add_controller(drag);
        }
        row
    }

    fn add_input(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.rows.connect_row_selected(move |_, row| {
            let (Some(p), Some(row)) = (weak.upgrade(), row) else { return };
            if p.is_restoring.get() {
                return;
            }
            if let Some(path) = p.path_at(i64::from(row.index()) + 1) {
                p.act(Act::Choose(path));
            }
        });
        let weak = Rc::downgrade(self);
        self.rows.connect_row_activated(move |_, row| {
            let Some(p) = weak.upgrade() else { return };
            if let Some(path) = p.path_at(i64::from(row.index()) + 1) {
                p.act(Act::Play(path));
            }
        });
        // Something dropped below a pack's last sound goes to its end.
        let drop = gtk::DropTarget::new(Dragged::static_type(), gdk::DragAction::COPY);
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |_, value, _, _| {
            let (Some(p), Ok(Dragged::Sounds(ids))) = (weak.upgrade(), value.get()) else { return false };
            glib::idle_add_local_once(move || p.act(Act::Drop(ids, None)));
            true
        });
        self.rows.add_controller(drop);

        let hears = gtk::EventControllerKey::new();
        hears.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        hears.connect_key_pressed(move |_, key, _, state| {
            use glib::Propagation::{Proceed, Stop};
            let Some(p) = weak.upgrade() else { return Proceed };
            let mods = state & gtk::accelerator_get_default_mod_mask();
            let place = p.place();
            let last = if p.is_kit() { SLOTS } else { p.items.borrow().len() as i64 };
            match key {
                gdk::Key::Up | gdk::Key::Down if mods == gdk::ModifierType::ALT_MASK => {
                    let Some(from) = place else { return Stop };
                    let to = if key == gdk::Key::Up { from - 1 } else { from + 1 };
                    if (1..=last).contains(&to) {
                        p.act(Act::Swap(from, to));
                    }
                    Stop
                }
                _ if !mods.is_empty() => Proceed,
                gdk::Key::Delete | gdk::Key::BackSpace => {
                    if let Some(place) = place.filter(|at| p.path_at(*at).is_some()) {
                        p.act(Act::Remove(place));
                    }
                    Stop
                }
                gdk::Key::space => {
                    p.act(Act::PlayOrStop);
                    Stop
                }
                _ => {
                    let slot = key.to_unicode().and_then(|c| keys::SLOT_KEYS.find(c.to_ascii_lowercase()));
                    let Some(slot) = slot.filter(|_| p.is_kit()) else { return Proceed };
                    if let Some(path) = p.path_at(slot as i64 + 1) {
                        p.act(Act::Play(path));
                    }
                    Stop
                }
            }
        });
        self.rows.add_controller(hears);
    }
}
