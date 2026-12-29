//! Digistiph: finds, sorts and plays samples, and builds kits and packs for samplers. Here: the command line, then the
//! window. How the code is laid out: docs/specs.md, "The code".

#[macro_use]
extern crate digistiph_core;

mod dialogs;
mod filterbar;
mod grid;
mod items;
mod keys;
#[cfg(test)]
mod lang_tests;
mod list;
#[cfg(target_os = "macos")]
mod mac_app;
mod midi;
mod panel;
mod playbar;
mod rows;
mod shapes;
mod sidebar;
mod system_sound;
mod ui;
mod window;

use std::process::ExitCode;

use adw::prelude::*;
use gtk::glib;

use digistiph_core::commands;

pub const APP_ID: &str = "io.github.ostropunk.Digistiph";

fn main() -> ExitCode {
    #[cfg(target_os = "macos")]
    mac_app::prepare_environment();
    digistiph_core::start();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        return commands::run(&args.iter().map(String::as_str).collect::<Vec<_>>());
    }
    // A second start only brings up the window there is.
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(keys::bind_window_keys);
    #[cfg(target_os = "macos")]
    app.connect_startup(|app| {
        mac_app::add_quit_action(app);
        mac_app::avoid_faded_text(app);
    });
    app.connect_activate(|app| match app.active_window() {
        Some(window) => window.present(),
        None => window::Window::new(app).window.present(),
    });
    glib::set_application_name("Digistiph");
    let code = app.run_with_args::<&str>(&[]);
    ExitCode::from(code.get())
}
