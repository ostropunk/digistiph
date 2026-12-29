//! Small GTK pieces the pages and dialogs share: actions, buttons, a yes-or-no question.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

/// An action that calls `f` with `this`, for as long as `this` is there.
pub fn action<T: 'static>(name: &str, this: &Rc<T>, f: impl Fn(&Rc<T>) + 'static) -> gio::SimpleAction {
    let action = gio::SimpleAction::new(name, None);
    let weak = Rc::downgrade(this);
    action.connect_activate(move |_, _| {
        if let Some(this) = weak.upgrade() {
            f(&this);
        }
    });
    action
}

/// The same for an action that is told what it is about.
pub fn action_with<T: 'static, A: glib::variant::FromVariant + 'static>(
    name: &str,
    this: &Rc<T>,
    f: impl Fn(&Rc<T>, A) + 'static,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new(name, Some(&A::static_variant_type()));
    let weak = Rc::downgrade(this);
    action.connect_activate(move |_, about| {
        if let (Some(this), Some(about)) = (weak.upgrade(), about.and_then(A::from_variant)) {
            f(&this, about);
        }
    });
    action
}

/// An on/off action: `on` now, and `set` told each change.
pub fn switch_action(name: &str, on: bool, set: impl Fn(bool) + 'static) -> gio::SimpleAction {
    let action = gio::SimpleAction::new_stateful(name, None, &on.to_variant());
    // Without a handler of its own, activating turns a bool state round.
    action.connect_change_state(move |a, value| {
        let Some(on) = value.and_then(|v| v.get::<bool>()) else { return };
        a.set_state(&on.to_variant());
        set(on);
    });
    action
}

/// Says what a widget is for: its tooltip, and what a screen reader says.
pub fn set_label(widget: &impl IsA<gtk::Widget>, text: &str) {
    let widget = widget.as_ref();
    widget.set_tooltip_text(Some(text));
    widget.update_property(&[gtk::accessible::Property::Label(text)]);
}

/// What has the focus, if it is in `widget`.
pub fn focus_in(widget: &impl IsA<gtk::Widget>) -> Option<gtk::Widget> {
    let widget = widget.as_ref();
    widget.root()?.focus().filter(|f| f == widget || f.is_ancestor(widget))
}

/// Puts off what is only worth doing once something rests: the typing in an entry, a slider.
#[derive(Clone, Default)]
pub struct Rest(Rc<Cell<Option<glib::SourceId>>>);

impl Rest {
    /// Does `f` in so many milliseconds, unless this is called again before that.
    pub fn after(&self, ms: u64, f: impl FnOnce() + 'static) {
        if let Some(id) = self.0.take() {
            id.remove();
        }
        let waiting = self.0.clone();
        self.0.set(Some(glib::timeout_add_local_once(std::time::Duration::from_millis(ms), move || {
            waiting.set(None);
            f();
        })));
    }
}

/// A menu of texts and the actions they run.
pub fn menu<A: AsRef<str>>(items: &[(String, A)]) -> gio::Menu {
    let menu = gio::Menu::new();
    for (text, action) in items {
        menu.append(Some(text), Some(action.as_ref()));
    }
    menu
}

/// The name of an action with what it is about, for a menu.
pub fn action_on(name: &str, on: &impl ToVariant) -> String {
    gio::Action::print_detailed_name(name, Some(&on.to_variant())).into()
}

/// Shows that a widget stands for something that is chosen.
pub fn mark_on(widget: &impl IsA<gtk::Widget>, on: bool) {
    if on {
        widget.add_css_class("digistiph-on");
    } else {
        widget.remove_css_class("digistiph-on");
    }
}

/// A button with an icon that runs `action`; `label` is its tooltip and what a screen reader says.
pub fn icon_button(icon: &str, label: &str, action: &str) -> gtk::Button {
    let b = gtk::Button::builder().icon_name(icon).action_name(action).focus_on_click(false).build();
    set_label(&b, label);
    b
}

/// A flat icon button for the end of a list's row.
pub fn row_button(icon: &str, label: &str) -> gtk::Button {
    let b = gtk::Button::builder().icon_name(icon).valign(gtk::Align::Center).css_classes(["flat"]).build();
    set_label(&b, label);
    b
}

/// Puts `button` at the end of `row`, pressed by a click on the row too.
pub fn row_presses(row: &adw::ActionRow, button: &gtk::Button) {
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
    if context.is_none_or(|c| c.type_().name() == "GtkTestATContext") {
        return;
    }
    widget.announce(text, gtk::AccessibleAnnouncementPriority::Medium);
}

/// A button that opens a menu.
pub fn menu_button(icon: &str, label: &str, menu: &gio::Menu) -> gtk::MenuButton {
    let b = gtk::MenuButton::builder().icon_name(icon).menu_model(menu).build();
    set_label(&b, label);
    b
}

/// `f` for the widget and everything in it.
fn for_all_in(widget: &gtk::Widget, f: &dyn Fn(&gtk::Widget)) {
    f(widget);
    let mut child = widget.first_child();
    while let Some(c) = child {
        for_all_in(&c, f);
        child = c.next_sibling();
    }
}

/// With little room, the buttons of a question have their words on several lines: libadwaita would cut
/// them short, and what is about to happen is said there. (They are in it once it's shown.)
pub fn whole_buttons(question: &adw::AlertDialog) {
    question.connect_map(|q| {
        for_all_in(q.upcast_ref(), &|w| {
            let label = w.downcast_ref::<gtk::Button>().and_then(|b| b.child()).and_downcast::<gtk::Label>();
            if let Some(label) = label {
                label.set_ellipsize(gtk::pango::EllipsizeMode::None);
                label.set_wrap(true);
                label.set_justify(gtk::Justification::Center);
                w.set_layout_manager(Some(glib::Object::new::<HighAsItsLines>()));
            }
        });
    });
}

glib::wrapper! {
    /// For a button with its words on several lines: libadwaita asks how high it is without saying how
    /// wide, and would give it the room of one line. The width it had last tells.
    pub struct HighAsItsLines(ObjectSubclass<high_as_its_lines::HighAsItsLines>) @extends gtk::LayoutManager;
}

mod high_as_its_lines {
    use super::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct HighAsItsLines {
        /// The width the button had last; 0: none yet.
        width: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for HighAsItsLines {
        const NAME: &'static str = "DigistiphHighAsItsLines";
        type Type = super::HighAsItsLines;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for HighAsItsLines {}

    impl LayoutManagerImpl for HighAsItsLines {
        fn request_mode(&self, _: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, button: &gtk::Widget, side: gtk::Orientation, room: i32) -> (i32, i32, i32, i32) {
            let Some(label) = button.first_child() else { return (0, 0, -1, -1) };
            let is_width_unknown = side == gtk::Orientation::Vertical && room < 0 && self.width.get() > 0;
            label.measure(side, if is_width_unknown { self.width.get() } else { room })
        }

        fn allocate(&self, button: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            if let Some(label) = button.first_child() {
                label.allocate(width, height, baseline, None);
            }
            if self.width.replace(width) != width {
                // (Not while GTK is giving out the room.)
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

/// Asks `question`: true once the button named `button` is chosen. Return chooses it too, unless it takes
/// something away.
pub async fn ask(
    question: &adw::AlertDialog,
    parent: &impl IsA<gtk::Widget>,
    button: &str,
    takes_away: bool,
) -> bool {
    let (look, on_return) = if takes_away {
        (adw::ResponseAppearance::Destructive, "cancel")
    } else {
        (adw::ResponseAppearance::Suggested, "yes")
    };
    question.add_responses(&[("cancel", &t!("common.cancel")), ("yes", button)]);
    question.set_response_appearance("yes", look);
    question.set_default_response(Some(on_return));
    question.set_close_response("cancel");
    whole_buttons(question);
    question.clone().choose_future(Some(parent)).await == "yes"
}

/// Asks before something is taken away.
pub async fn confirm(parent: &impl IsA<gtk::Widget>, heading: &str, body: &str, button: &str) -> bool {
    ask(&adw::AlertDialog::new(Some(heading), Some(body)), parent, button, true).await
}
