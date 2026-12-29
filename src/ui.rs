//! Small GTK parts that the window and the dialogs share: actions, buttons, a yes-or-no question.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

/// An action that calls `on_activate` with `this`. It does nothing once `this` is gone.
pub fn make_action<T: 'static>(
    name: &str,
    this: &Rc<T>,
    on_activate: impl Fn(&Rc<T>) + 'static,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new(name, None);
    let weak = Rc::downgrade(this);
    action.connect_activate(move |_, _| {
        if let Some(this) = weak.upgrade() {
            on_activate(&this);
        }
    });
    action
}

/// The same, for an action with a parameter, such as the id of a kit.
pub fn make_action_with_parameter<T: 'static, A: glib::variant::FromVariant + 'static>(
    name: &str,
    this: &Rc<T>,
    on_activate: impl Fn(&Rc<T>, A) + 'static,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new(name, Some(&A::static_variant_type()));
    let weak = Rc::downgrade(this);
    action.connect_activate(move |_, parameter| {
        if let (Some(this), Some(parameter)) = (weak.upgrade(), parameter.and_then(A::from_variant)) {
            on_activate(&this, parameter);
        }
    });
    action
}

/// An action that is on or off. `is_on`: what it is at first. `on_change` is called with the new value at each change.
pub fn make_switch_action(name: &str, is_on: bool, on_change: impl Fn(bool) + 'static) -> gio::SimpleAction {
    let action = gio::SimpleAction::new_stateful(name, None, &is_on.to_variant());
    // (No handler for `activate` is needed: GTK then switches a true or false state by itself.)
    action.connect_change_state(move |action, value| {
        let Some(is_on) = value.and_then(|state| state.get::<bool>()) else { return };
        action.set_state(&is_on.to_variant());
        on_change(is_on);
    });
    action
}

/// Says what a widget is for: its tooltip, and what a screen reader says.
pub fn set_tooltip_and_label(widget: &impl IsA<gtk::Widget>, text: &str) {
    let widget = widget.as_ref();
    widget.set_tooltip_text(Some(text));
    widget.update_property(&[gtk::accessible::Property::Label(text)]);
}

/// What has the focus, if it is in `widget`.
pub fn focus_within(widget: &impl IsA<gtk::Widget>) -> Option<gtk::Widget> {
    let widget = widget.as_ref();
    widget.root()?.focus().filter(|focus| focus == widget || focus.is_ancestor(widget))
}

/// Calls a function when something has been still for a while, such as the typing in a field or a slider that is moved.
#[derive(Clone, Default)]
pub struct DelayedCall(Rc<Cell<Option<glib::SourceId>>>);

impl DelayedCall {
    /// Calls `call` in `delay_ms` milliseconds. If this method is used again before that, only the later call is made.
    pub fn call_after(&self, delay_ms: u64, call: impl FnOnce() + 'static) {
        if let Some(timer_id) = self.0.take() {
            timer_id.remove();
        }
        let pending_timer = self.0.clone();
        self.0.set(Some(glib::timeout_add_local_once(
            std::time::Duration::from_millis(delay_ms),
            move || {
                pending_timer.set(None);
                call();
            },
        )));
    }
}

/// A menu of texts and the actions they run.
pub fn make_menu<A: AsRef<str>>(items: &[(String, A)]) -> gio::Menu {
    let menu = gio::Menu::new();
    for (text, action) in items {
        menu.append(Some(text), Some(action.as_ref()));
    }
    menu
}

/// The name of an action together with its parameter, as a menu needs it.
pub fn action_name_with(name: &str, parameter: &impl ToVariant) -> String {
    gio::Action::print_detailed_name(name, Some(&parameter.to_variant())).into()
}

/// Shows that a widget stands for something that is chosen.
pub fn mark_chosen(widget: &impl IsA<gtk::Widget>, is_chosen: bool) {
    if is_chosen {
        widget.add_css_class("digistiph-on");
    } else {
        widget.remove_css_class("digistiph-on");
    }
}

/// A button with an icon that runs `action`; `label` is its tooltip and what a screen reader says.
pub fn icon_button(icon: &str, label: &str, action: &str) -> gtk::Button {
    let button = gtk::Button::builder().icon_name(icon).action_name(action).focus_on_click(false).build();
    set_tooltip_and_label(&button, label);
    button
}

/// A flat icon button for the end of a list's row.
pub fn row_button(icon: &str, label: &str) -> gtk::Button {
    let button =
        gtk::Button::builder().icon_name(icon).valign(gtk::Align::Center).css_classes(["flat"]).build();
    set_tooltip_and_label(&button, label);
    button
}

/// Puts `button` at the end of `row`. A click anywhere on the row presses it.
pub fn add_button_pressed_by_row(row: &adw::ActionRow, button: &gtk::Button) {
    row.add_suffix(button);
    row.set_activatable_widget(Some(button));
    // libadwaita names the button after the row; its own name says what it does.
    button.reset_relation(gtk::AccessibleRelation::LabelledBy);
}

/// Says `text` to a screen reader; `widget`: any that is on screen (the window).
pub fn announce(widget: &impl IsA<gtk::Widget>, text: &str) {
    let widget = widget.as_ref();
    // Without an accessibility bus (a container, a minimal session) GTK gives widgets its test
    // context, which can't announce, and `gtk_accessible_announce` calls it all the same: a crash
    // (GTK 4.24). Nobody listens then anyway.
    //
    // SAFETY: the call gives a reference of our own, or null (`GTK_A11Y=none`), which gtk-rs'
    // `at_context` doesn't expect.
    let context: Option<gtk::ATContext> = unsafe {
        use gtk::glib::translate::{ToGlibPtr, from_glib_full};
        let accessible: &gtk::Accessible = widget.upcast_ref();
        from_glib_full(gtk::ffi::gtk_accessible_get_at_context(accessible.to_glib_none().0))
    };
    if context.is_none_or(|context| context.type_().name() == "GtkTestATContext") {
        return;
    }
    widget.announce(text, gtk::AccessibleAnnouncementPriority::Medium);
}

/// A button that opens a menu.
pub fn menu_button(icon: &str, label: &str, menu: &gio::Menu) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder().icon_name(icon).menu_model(menu).build();
    set_tooltip_and_label(&button, label);
    button
}

/// Calls `visit` for the widget and for every widget inside it.
fn for_each_widget_in(widget: &gtk::Widget, visit: &dyn Fn(&gtk::Widget)) {
    visit(widget);
    let mut next_child = widget.first_child();
    while let Some(child) = next_child {
        for_each_widget_in(&child, visit);
        next_child = child.next_sibling();
    }
}

/// Lets the labels of a question's buttons go on in a new line when there is little room. libadwaita would cut them short,
/// but they say what is about to happen. (This is done when the question shows, because it has no buttons before that.)
pub fn wrap_button_labels(question: &adw::AlertDialog) {
    question.connect_map(|question| {
        for_each_widget_in(question.upcast_ref(), &|widget| {
            let label = widget
                .downcast_ref::<gtk::Button>()
                .and_then(|button| button.child())
                .and_downcast::<gtk::Label>();
            if let Some(label) = label {
                label.set_ellipsize(gtk::pango::EllipsizeMode::None);
                label.set_wrap(true);
                label.set_justify(gtk::Justification::Center);
                widget.set_layout_manager(Some(glib::Object::new::<WrappedLabelLayout>()));
            }
        });
    });
}

glib::wrapper! {
    /// The layout of a button with a label on several lines. libadwaita asks how high the button is without saying how wide,
    /// and would give it room for only one line. So this layout answers for the width that the button had last.
    pub struct WrappedLabelLayout(ObjectSubclass<wrapped_label_layout::WrappedLabelLayout>) @extends gtk::LayoutManager;
}

mod wrapped_label_layout {
    use super::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct WrappedLabelLayout {
        /// The width the button had last; 0: none yet.
        last_width: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WrappedLabelLayout {
        const NAME: &'static str = "DigistiphWrappedLabelLayout";
        type Type = super::WrappedLabelLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for WrappedLabelLayout {}

    impl LayoutManagerImpl for WrappedLabelLayout {
        fn request_mode(&self, _: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            button: &gtk::Widget,
            orientation: gtk::Orientation,
            other_size: i32,
        ) -> (i32, i32, i32, i32) {
            let Some(label) = button.first_child() else { return (0, 0, -1, -1) };
            let should_use_last_width =
                orientation == gtk::Orientation::Vertical && other_size < 0 && self.last_width.get() > 0;
            label.measure(orientation, if should_use_last_width { self.last_width.get() } else { other_size })
        }

        fn allocate(&self, button: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            if let Some(label) = button.first_child() {
                label.allocate(width, height, baseline, None);
            }
            if self.last_width.replace(width) != width {
                // (GTK doesn't allow a new layout to be asked for while it is laying out widgets.)
                let button = button.clone();
                glib::idle_add_local_once(move || button.queue_resize());
            }
        }
    }
}

/// The header of a dialog; its title goes on in a new line rather than being cut short.
pub fn dialog_header(title: &str) -> adw::HeaderBar {
    let label = gtk::Label::builder().label(title).wrap(true).justify(gtk::Justification::Center).build();
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.add_css_class("title");
    adw::HeaderBar::builder().title_widget(&label).build()
}

/// Asks `question`. True: the user chose the button named `button`. Return chooses that button too, unless `is_removal`:
/// then Return means Cancel.
pub async fn ask_yes_no(
    question: &adw::AlertDialog,
    parent: &impl IsA<gtk::Widget>,
    button_label: &str,
    is_removal: bool,
) -> bool {
    let (appearance, return_response) = if is_removal {
        (adw::ResponseAppearance::Destructive, "cancel")
    } else {
        (adw::ResponseAppearance::Suggested, "yes")
    };
    question.add_responses(&[("cancel", &t!("common.cancel")), ("yes", button_label)]);
    question.set_response_appearance("yes", appearance);
    question.set_default_response(Some(return_response));
    question.set_close_response("cancel");
    wrap_button_labels(question);
    question.clone().choose_future(Some(parent)).await == "yes"
}

/// Asks before something is removed. True: the user agreed.
pub async fn confirm_removal(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    button_label: &str,
) -> bool {
    ask_yes_no(&adw::AlertDialog::new(Some(heading), Some(body)), parent, button_label, true).await
}
