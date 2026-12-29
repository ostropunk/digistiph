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
pub enum PanelAction {
    /// Play this sound.
    Play(PathBuf),
    /// Play this sound if sounds are to play as soon as they are chosen. Else only show it in the player.
    PlayOrShow(PathBuf),
    PlayOrStop,
    Remove(i64),
    Swap(i64, i64),
    /// Sounds from the list, by their ids, were dropped on a position, or below the last one (`None`).
    DropSounds(Vec<i64>, Option<i64>),
    /// Make the open kit or pack one for this sampler.
    SetSampler(Sampler),
}

pub struct Panel {
    pub widget: adw::ToolbarView,
    title: adw::WindowTitle,
    rows: gtk::ListBox,
    /// Where the user chooses which sampler the kit or pack is for.
    sampler_menu: gtk::DropDown,
    send_button: gtk::Button,
    export_button: gtk::Button,
    pub open_collection: RefCell<Option<Collection>>,
    pub collection_items: RefCell<Vec<CollectionItem>>,
    /// True while Digistiph itself changes what is chosen, so that it isn't taken for the user's choice.
    is_restoring_choice: Cell<bool>,
    on_action: RefCell<Option<Rc<dyn Fn(PanelAction)>>>,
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
        let menu = ui::make_menu(&[
            (t!("common.rename"), "win.rename-open"),
            (t!("common.delete"), "win.delete-open"),
        ]);
        let menu_button = ui::menu_button("view-more-symbolic", &t!("kit.more"), &menu);
        header.pack_end(&menu_button);
        let rows = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Browse)
            .css_classes(["navigation-sidebar"])
            .build();
        let empty_text = gtk::Label::builder()
            .label(t!("kit.pack_empty"))
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["dim-label"])
            .margin_top(24)
            .margin_start(18)
            .margin_end(18)
            .build();
        rows.set_placeholder(Some(&empty_text));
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
        let sampler_names: Vec<String> = Sampler::all().map(|sampler| sampler.name()).collect();
        let sampler_menu =
            gtk::DropDown::from_strings(&sampler_names.iter().map(String::as_str).collect::<Vec<_>>());
        let label = gtk::Label::builder().label(t!("kit.for")).css_classes(["dim-label"]).build();
        sampler_menu.update_relation(&[gtk::accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
        let sampler_line = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).build();
        sampler_line.append(&label);
        sampler_line.append(&sampler_menu);
        buttons.append(&sampler_line);
        let add_button = |label: String, action: &str| {
            let button =
                gtk::Button::builder().label(label).action_name(action).css_classes(["pill"]).build();
            buttons.append(&button);
            button
        };
        let send_button = add_button(String::new(), "win.send");
        send_button.add_css_class("suggested-action");
        let export_button = add_button(t!("kit.export"), "win.export");
        let widget = adw::ToolbarView::builder().content(&scroll).build();
        widget.add_top_bar(&header);
        widget.add_bottom_bar(&buttons);
        let panel = Rc::new(Panel {
            widget,
            title,
            rows,
            sampler_menu,
            send_button,
            export_button,
            open_collection: RefCell::default(),
            collection_items: RefCell::default(),
            is_restoring_choice: Cell::new(false),
            on_action: RefCell::default(),
        });
        panel.connect_signals();
        panel
    }

    pub fn connect_action(&self, callback: impl Fn(PanelAction) + 'static) {
        self.on_action.replace(Some(Rc::new(callback)));
    }

    fn report_action(&self, action: PanelAction) {
        let on_action = self.on_action.borrow().clone();
        if let Some(on_action) = on_action {
            on_action(action);
        }
    }

    pub fn open_collection_id(&self) -> Option<i64> {
        self.open_collection.borrow().as_ref().map(|collection| collection.id)
    }

    /// The file in a slot of the open kit. `None`: the slot is empty, or a pack is open.
    pub fn path_in_slot(&self, slot: i64) -> Option<PathBuf> {
        self.path_at(slot).filter(|_| self.is_kit_open())
    }

    pub fn is_kit_open(&self) -> bool {
        self.open_collection
            .borrow()
            .as_ref()
            .is_some_and(|collection| collection.kind == CollectionKind::Kit)
    }

    /// Whether what is open can go straight to the sampler it is for.
    pub fn can_send(&self) -> bool {
        self.open_collection
            .borrow()
            .as_ref()
            .is_some_and(|collection| collection.sampler.connection().is_some())
    }

    /// Shows which sampler the open kit or pack is for. The Send button shows only if sounds can
    /// be sent to that sampler.
    pub fn show_sampler(&self, sampler: Sampler) {
        if let Some(collection) = self.open_collection.borrow_mut().as_mut() {
            collection.sampler = sampler;
        }
        let can_send = self.can_send();
        self.send_button.set_label(&t!("kit.send", sampler = sampler.name()));
        self.send_button.set_visible(can_send);
        self.export_button.set_css_classes(if can_send { &["pill"] } else { &["pill", "suggested-action"] });
        self.is_restoring_choice.set(true);
        self.sampler_menu.set_selected(
            Sampler::all().position(|known_sampler| known_sampler == sampler).unwrap_or(0) as u32,
        );
        self.is_restoring_choice.set(false);
    }

    /// The position of the chosen row. The first is 1.
    pub fn chosen_position(&self) -> Option<i64> {
        self.rows.selected_row().map(|row| i64::from(row.index()) + 1)
    }

    fn path_at(&self, position: i64) -> Option<PathBuf> {
        self.collection_items
            .borrow()
            .iter()
            .find(|item| item.position == position)
            .map(|item| item.path.clone())
    }

    pub fn choose_position(&self, position: i64) {
        self.is_restoring_choice.set(true);
        self.rows.select_row(self.rows.row_at_index(position as i32 - 1).as_ref());
        self.is_restoring_choice.set(false);
    }

    pub fn show_collection(self: &Rc<Self>, collection: Collection, items: Vec<CollectionItem>) {
        let is_other_collection = self.open_collection_id() != Some(collection.id);
        let (old_position, has_focus) =
            (self.chosen_position().filter(|_| !is_other_collection), ui::focus_within(&self.rows).is_some());
        self.title.set_title(&collection.name);
        self.title.set_subtitle(&match collection.kind {
            CollectionKind::Kit => t!("kit.kit"),
            CollectionKind::Pack => tn!("count.sounds", items.len()),
        });
        let is_kit = collection.kind == CollectionKind::Kit;
        let last_position = if is_kit { SLOT_COUNT } else { items.len() as i64 };
        let sampler = collection.sampler;
        self.open_collection.replace(Some(collection));
        self.show_sampler(sampler);
        self.is_restoring_choice.set(true);
        self.rows.remove_all();
        for position in 1..=last_position {
            let item = items.iter().find(|item| item.position == position);
            self.rows.append(&self.make_row(position, item, is_kit));
        }
        self.collection_items.replace(items);
        self.is_restoring_choice.set(false);
        if last_position > 0 {
            self.choose_position(old_position.unwrap_or(1).min(last_position));
            if let Some(row) = self.rows.selected_row().filter(|_| has_focus) {
                row.grab_focus();
            }
        }
    }

    fn make_row(
        self: &Rc<Self>,
        position: i64,
        item: Option<&CollectionItem>,
        is_kit: bool,
    ) -> gtk::ListBoxRow {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let number_label =
            gtk::Label::builder().label(position.to_string()).width_chars(3).xalign(1.0).build();
        number_label.add_css_class("numeric");
        line.append(&number_label);
        let name = match item {
            Some(item) => fsx::stem_of(&item.path),
            None => t!("kit.empty_slot"),
        };
        let name_label = gtk::Label::builder()
            .label(&name)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        name_label.set_tooltip_text(Some(name.as_str()).filter(|name| name.chars().count() > 24));
        if item.is_none() {
            name_label.add_css_class("dim-label");
        }
        line.append(&name_label);
        if item.is_some_and(|item| item.is_missing) {
            let missing_icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
            ui::set_tooltip_and_label(&missing_icon, &t!("kit.missing"));
            line.append(&missing_icon);
        }
        let slot_key = keys::SLOT_KEYS.chars().nth(position as usize - 1).filter(|_| is_kit);
        if let Some(slot_key) = slot_key {
            let key_text = slot_key.to_uppercase().to_string();
            let key_label = gtk::Label::builder()
                .label(&key_text)
                .css_classes(["dim-label", "caption", "monospace"])
                .build();
            key_label.set_tooltip_text(Some(&t!("kit.slot_key", key = key_text)));
            line.append(&key_label);
        }
        let row = gtk::ListBoxRow::builder().child(&line).build();
        let spoken = if is_kit {
            t!("kit.slot", nr = position, name = name)
        } else {
            t!("kit.pack_sound", nr = position, name = name)
        };
        row.update_property(&[gtk::accessible::Property::Label(&spoken)]);

        let drop_target =
            gtk::DropTarget::new(Dragged::static_type(), gdk::DragAction::COPY | gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        drop_target.connect_drop(move |_, value, _, _| {
            let (Some(panel), Ok(dragged)) = (weak.upgrade(), value.get::<Dragged>()) else { return false };
            let action = match dragged {
                Dragged::Sounds(ids) => PanelAction::DropSounds(ids, Some(position)),
                Dragged::CollectionPosition(from_position) => PanelAction::Swap(from_position, position),
            };
            // (The action replaces this row, so it has to wait until the drop is over.)
            glib::idle_add_local_once(move || panel.report_action(action));
            true
        });
        row.add_controller(drop_target);
        if item.is_some() {
            let drag = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).build();
            drag.connect_prepare(move |_, _, _| {
                Some(gdk::ContentProvider::for_value(&Dragged::CollectionPosition(position).to_value()))
            });
            row.add_controller(drag);
        }
        row
    }

    fn connect_signals(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.sampler_menu.connect_selected_notify(move |dropdown| {
            let Some(panel) = weak.upgrade().filter(|panel| !panel.is_restoring_choice.get()) else { return };
            if let Some(sampler) = Sampler::all().nth(dropdown.selected() as usize) {
                panel.report_action(PanelAction::SetSampler(sampler));
            }
        });
        let weak = Rc::downgrade(self);
        self.rows.connect_row_selected(move |_, row| {
            let (Some(panel), Some(row)) = (weak.upgrade(), row) else { return };
            if panel.is_restoring_choice.get() {
                return;
            }
            if let Some(path) = panel.path_at(i64::from(row.index()) + 1) {
                panel.report_action(PanelAction::PlayOrShow(path));
            }
        });
        let weak = Rc::downgrade(self);
        self.rows.connect_row_activated(move |_, row| {
            let Some(panel) = weak.upgrade() else { return };
            if let Some(path) = panel.path_at(i64::from(row.index()) + 1) {
                panel.report_action(PanelAction::Play(path));
            }
        });
        // Something dropped below a pack's last sound goes to its end.
        let drop_target = gtk::DropTarget::new(Dragged::static_type(), gdk::DragAction::COPY);
        let weak = Rc::downgrade(self);
        drop_target.connect_drop(move |_, value, _, _| {
            let (Some(panel), Ok(Dragged::Sounds(ids))) = (weak.upgrade(), value.get()) else { return false };
            glib::idle_add_local_once(move || panel.report_action(PanelAction::DropSounds(ids, None)));
            true
        });
        self.rows.add_controller(drop_target);

        let key_controller = gtk::EventControllerKey::new();
        key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        key_controller.connect_key_pressed(move |_, key, _, modifiers| {
            use glib::Propagation::{Proceed, Stop};
            let Some(panel) = weak.upgrade() else { return Proceed };
            let held_modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
            let chosen_position = panel.chosen_position();
            let last_position =
                if panel.is_kit_open() { SLOT_COUNT } else { panel.collection_items.borrow().len() as i64 };
            match key {
                gdk::Key::Up | gdk::Key::Down if held_modifiers == gdk::ModifierType::ALT_MASK => {
                    let Some(from_position) = chosen_position else { return Stop };
                    let to_position = if key == gdk::Key::Up { from_position - 1 } else { from_position + 1 };
                    if (1..=last_position).contains(&to_position) {
                        panel.report_action(PanelAction::Swap(from_position, to_position));
                    }
                    Stop
                }
                _ if !held_modifiers.is_empty() => Proceed,
                gdk::Key::Delete | gdk::Key::BackSpace => {
                    if let Some(position) =
                        chosen_position.filter(|position| panel.path_at(*position).is_some())
                    {
                        panel.report_action(PanelAction::Remove(position));
                    }
                    Stop
                }
                gdk::Key::space => {
                    panel.report_action(PanelAction::PlayOrStop);
                    Stop
                }
                _ => Proceed,
            }
        });
        self.rows.add_controller(key_controller);
    }
}
