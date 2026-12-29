//! Digistiph: finds, sorts and plays samples, and builds kits and packs for the Digitakt II.

#[macro_use]
mod lang;
mod audio;
mod browse;
mod classify;
mod dialogs;
mod digitakt;
mod export;
mod filterbar;
mod format;
mod fsx;
mod grid;
mod groups;
mod items;
mod keys;
mod library;
mod list;
mod midi;
mod names;
mod panel;
mod playbar;
mod player;
mod rows;
mod scanner;
mod settings;
mod shapes;
mod sidebar;
mod system_sound;
#[cfg(test)]
mod testutil;
mod threads;
mod ui;
mod window;
mod zips;

use std::process::ExitCode;

use adw::prelude::*;
use gtk::glib;

pub const APP_ID: &str = "io.github.ostropunk.Digistiph";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        [] => {}
        ["backups"] => {
            println!("{}", library::backup::list_text(&library::default_path()));
            return ExitCode::SUCCESS;
        }
        ["restore", name] => {
            return match library::backup::restore(&library::default_path(), name) {
                Ok(done) => {
                    println!("{}", done.text());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            };
        }
        _ => {
            println!("{}", t!("error.usage"));
            return if matches!(words[..], ["--help" | "-h"]) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            };
        }
    }
    // A second start only brings up the window there is.
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(keys::bind_window_keys);
    app.connect_activate(|app| match app.active_window() {
        Some(w) => w.present(),
        None => window::Window::new(app).window.present(),
    });
    glib::set_application_name("Digistiph");
    let code = app.run_with_args::<&str>(&[]);
    ExitCode::from(code.get())
}
