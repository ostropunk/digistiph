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
pub mod fsx;
pub mod groups;
pub mod library;
pub mod names;
pub mod player;
pub mod samplers;
pub mod scanner;
pub mod settings;
#[cfg(any(test, feature = "testing"))]
pub mod testutil;
pub mod threads;
pub mod zips;
