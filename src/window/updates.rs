//! Tells when there is a newer version of Digistiph. Only for copies that no package manager keeps up to date, and only
//! if the user has agreed: it asks GitHub.

use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use tiph::updates::Releases;

use super::{This, Window};
use crate::ui;
use digistiph_core::settings;

const OWN_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES: Releases = Releases { repository: "ostropunk/digistiph", file_ending: "-mac-arm64.zip" };
/// How often a window that stays open checks whether a day has gone since GitHub was asked.
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Whether this copy of Digistiph tells about new versions: the Mac app does, on Macs with Apple's own chip. In a build for development,
/// DIGISTIPH_TRY_UPDATES turns it on, to try it on any system.
pub fn is_supported() -> bool {
    #[cfg(target_os = "macos")]
    if cfg!(target_arch = "aarch64") && crate::mac_app::is_run_from_app() {
        return true;
    }
    cfg!(debug_assertions) && std::env::var_os("DIGISTIPH_TRY_UPDATES").is_some()
}

impl Window {
    /// Adds the switch in the menu and the button on the banner, and looks for a new version now and then.
    pub(super) fn set_up_updates(self: &This) {
        if !is_supported() {
            return;
        }
        let weak = Rc::downgrade(self);
        let is_on = settings::looks_for_updates().unwrap_or(false);
        self.window.add_action(&ui::make_switch_action("look-for-updates", is_on, move |on| {
            settings::set_looks_for_updates(on);
            let Some(w) = weak.upgrade() else { return };
            if on {
                w.look_for_update(true);
            } else {
                w.update_banner.set_revealed(false);
            }
        }));
        self.window.add_action(&ui::make_action("open-update-page", self, |w| w.open_update_page()));
        if is_on {
            self.look_for_update(false);
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(CHECK_INTERVAL, move || {
            let Some(w) = weak.upgrade() else { return glib::ControlFlow::Break };
            if w.is_action_on("look-for-updates") {
                w.look_for_update(false);
            }
            glib::ControlFlow::Continue
        });
    }

    /// Looks for a newer version, and shows the banner if there is one. `is_asked_for`: the user has just turned this
    /// on. Then GitHub is asked at once, and the user is also told if there is nothing new, or if it failed.
    fn look_for_update(self: &This, is_asked_for: bool) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || RELEASES.newer_version(OWN_VERSION, is_asked_for)).await;
            // (The user may have turned it off, or closed the window, in the meantime.)
            let Some(w) = weak.upgrade().filter(|w| w.is_action_on("look-for-updates")) else { return };
            match result {
                Ok(Ok(Some(version))) => {
                    w.show_update(&version.to_string(), RELEASES.page(&version), is_asked_for)
                }
                Ok(Ok(None)) if is_asked_for => {
                    w.show_message(&t!("update.newest", version = OWN_VERSION));
                }
                Ok(Ok(None)) => {}
                Ok(Err(e)) => {
                    glib::g_message!("digistiph", "couldn't look for new versions: {e}");
                    if is_asked_for {
                        w.show_message(&t!("update.failed"));
                    }
                }
                Err(_) => glib::g_warning!("digistiph", "looking for new versions stopped by a fault"),
            }
        });
    }

    /// Shows the banner. If it has been shown for this version since the start, only when `is_asked_for`: the user may
    /// have been to the page already.
    fn show_update(&self, version: &str, page: String, is_asked_for: bool) {
        let is_new = self.update_page.borrow().as_ref() != Some(&page);
        if is_new || is_asked_for {
            self.update_banner.set_title(&t!("update.is_out", version = version));
            self.update_page.replace(Some(page));
            self.update_banner.set_revealed(true);
        }
    }

    /// Opens the page where the user can download the new version, and hides the banner.
    fn open_update_page(self: &This) {
        let Some(page) = self.update_page.borrow().clone() else { return };
        self.update_banner.set_revealed(false);
        let handle_failure = self.open_failure_handler();
        gtk::UriLauncher::new(&page).launch(Some(&self.window), gio::Cancellable::NONE, handle_failure);
    }

    /// Asks the user, once, whether Digistiph may look for new versions. It waits until there are sounds, so that it
    /// isn't the first thing that a new user meets. At most once in each window.
    pub(super) fn ask_about_updates(self: &This) {
        let has_sounds = !self.data.borrow().sounds.is_empty();
        if !is_supported()
            || !has_sounds
            || settings::looks_for_updates().is_some()
            || self.window.visible_dialog().is_some()
            || self.is_working.get()
            || self.has_asked_about_updates.replace(true)
        {
            return;
        }
        let question = adw::AlertDialog::new(Some(&t!("update.ask_title")), Some(&t!("update.ask_body")));
        question.add_responses(&[
            ("later", &t!("update.later")),
            ("no", &t!("update.no")),
            ("yes", &t!("update.yes")),
        ]);
        question.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
        // The question comes by itself, so a key that was meant for something else must not answer it. "Later", like
        // Escape, saves nothing: the question comes again at the next start.
        question.set_default_response(Some("later"));
        question.set_close_response("later");
        ui::wrap_button_labels(&question);
        let (window, weak) = (self.window.clone(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let answer = question.choose_future(Some(&window)).await;
            let Some(w) = weak.upgrade() else { return };
            match answer.as_str() {
                "yes" => w.window.change_action_state("look-for-updates", &true.to_variant()),
                "no" => settings::set_looks_for_updates(false),
                _ => {}
            }
        });
    }
}
