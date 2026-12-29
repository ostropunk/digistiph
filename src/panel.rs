//! The panel on the right: the kit or pack that is open. A kit's 16 slots are always there, empty or not.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::items::Dragged;
use crate::{keys, ui};
use digistiph_core::fsx;
use digistiph_core::library::{Collection, CollectionItem, CollectionKind, SLOT_COUNT};
use digistiph_core::samplers::Sampler;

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
    /// It is for another sampler.
    For(Sampler),
}

pub struct Panel {
    pub widget: adw::ToolbarView,
    title: adw::WindowTitle,
    rows: gtk::ListBox,
    /// Which sampler it is for.
    sampler: gtk::DropDown,
    send: gtk::Button,
    export: gtk::Button,
    pub open: RefCell<Option<Collection>>,
    pub items: RefCell<Vec<CollectionItem>>,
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
        let names: Vec<String> = Sampler::all().map(|s| s.name()).collect();
        let sampler = gtk::DropDown::from_strings(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let label = gtk::Label::builder().label(t!("kit.for")).css_classes(["dim-label"]).build();
        sampler.update_relation(&[gtk::accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
        let line = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).build();
        line.append(&label);
        line.append(&sampler);
        buttons.append(&line);
        let add_button = |label: String, action: &str| {
            let button =
                gtk::Button::builder().label(label).action_name(action).css_classes(["pill"]).build();
            buttons.append(&button);
            button
        };
        let send = add_button(String::new(), "win.send");
        send.add_css_class("suggested-action");
        let export = add_button(t!("kit.export"), "win.export");
        let widget = adw::ToolbarView::builder().content(&scroll).build();
        widget.add_top_bar(&header);
        widget.add_bottom_bar(&buttons);
        let panel = Rc::new(Panel {
            widget,
            title,
            rows,
            sampler,
            send,
            export,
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

    /// The sound in a slot of the open kit.
    pub fn slot(&self, slot: i64) -> Option<PathBuf> {
        self.path_at(slot).filter(|_| self.is_kit())
    }

    pub fn is_kit(&self) -> bool {
        self.open.borrow().as_ref().is_some_and(|c| c.kind == CollectionKind::Kit)
    }

    /// Whether what is open can go straight to the sampler it is for.
    pub fn can_send(&self) -> bool {
        self.open.borrow().as_ref().is_some_and(|c| c.sampler.connection().is_some())
    }

    /// Shows which sampler it is for, and what can be done for that.
    pub fn show_sampler(&self, sampler: Sampler) {
        if let Some(open) = self.open.borrow_mut().as_mut() {
            open.sampler = sampler;
        }
        let can_send = self.can_send();
        self.send.set_label(&t!("kit.send", sampler = sampler.name()));
        self.send.set_visible(can_send);
        self.export.set_css_classes(if can_send { &["pill"] } else { &["pill", "suggested-action"] });
        self.is_restoring.set(true);
        self.sampler.set_selected(Sampler::all().position(|s| s == sampler).unwrap_or(0) as u32);
        self.is_restoring.set(false);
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

    pub fn show(self: &Rc<Self>, open: Collection, items: Vec<CollectionItem>) {
        let is_other = self.open_id() != Some(open.id);
        let (place, has_focus) = (self.place().filter(|_| !is_other), ui::focus_in(&self.rows).is_some());
        self.title.set_title(&open.name);
        self.title.set_subtitle(&match open.kind {
            CollectionKind::Kit => t!("kit.kit"),
            CollectionKind::Pack => tn!("count.sounds", items.len()),
        });
        let is_kit = open.kind == CollectionKind::Kit;
        let last = if is_kit { SLOT_COUNT } else { items.len() as i64 };
        let sampler = open.sampler;
        self.open.replace(Some(open));
        self.show_sampler(sampler);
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

    fn make_row(self: &Rc<Self>, place: i64, item: Option<&CollectionItem>, is_kit: bool) -> gtk::ListBoxRow {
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
        self.sampler.connect_selected_notify(move |d| {
            let Some(p) = weak.upgrade().filter(|p| !p.is_restoring.get()) else { return };
            if let Some(sampler) = Sampler::all().nth(d.selected() as usize) {
                p.act(Act::For(sampler));
            }
        });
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
            let last = if p.is_kit() { SLOT_COUNT } else { p.items.borrow().len() as i64 };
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
                _ => Proceed,
            }
        });
        self.rows.add_controller(hears);
    }
}
