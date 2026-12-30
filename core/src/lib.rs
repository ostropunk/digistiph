//! What Digistiph does without its window: the library, sound, groups, zip files, exports for samplers, and the commands
//! of the terminal. It has no GTK, so none of it needs a screen. The window is the package `digistiph`. How the code is
//! laid out: docs/specs.md, "The code".

#[macro_use]
pub mod lang;
pub mod audio;
pub mod browse;
pub mod classify;
pub mod commands;
pub mod covers;
pub mod export;
pub mod format;
pub mod groups;
pub mod library;
pub mod names;
pub mod player;
pub mod ready_kits;
pub mod samplers;
pub mod scanner;
pub mod settings;
#[cfg(any(test, feature = "testing"))]
pub mod testutil;
pub mod threads;
pub mod zips;

pub use tiph::fsx;

/// What `tiph`, the package with what Digistiph shares with Apertiph, needs to know about Digistiph.
pub static APP: tiph::App = tiph::App {
    command: "digistiph",
    name: "Digistiph",
    old_commands: &[],
    languages: lang::BUILT_IN,
    language: settings::language,
};

/// Tells `tiph` which program this is, and takes the system's locale. The program calls it first of all, before there
/// are other threads. Later calls do nothing.
pub fn start() {
    tiph::start(&APP);
}
