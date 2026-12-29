//! The settings that Digistiph remembers, in `~/.config/digistiph/settings.toml`. The file has only what the user has
//! changed. A setting that is missing from it, or can't be read, has its default value.

use crate::samplers::Sampler;
use std::path::{Path, PathBuf};

pub fn path() -> PathBuf {
    glib::user_config_dir().join("digistiph").join("settings.toml")
}

fn read_settings() -> toml::Table {
    tiph::settings::read(&path()).unwrap_or_default()
}

/// Saves a setting with the others in the file. A file that can't be read (a mistake typed in it,
/// say) is left as it is: writing it anew would lose all that's in it.
fn save_change(edit: impl FnOnce(&mut toml::Table)) {
    if let Err(e) = tiph::settings::change(&path(), edit) {
        glib::g_warning!("digistiph", "couldn't save {}: {e}", path().display());
    }
}

fn read_flag(key: &str, default: bool) -> bool {
    read_settings().get(key).and_then(|value| value.as_bool()).unwrap_or(default)
}

fn set_flag(key: &str, is_on: bool) {
    save_change(|settings| {
        settings.insert(key.into(), toml::Value::Boolean(is_on));
    });
}

fn read_text(key: &str) -> Option<String> {
    read_settings().get(key).and_then(|value| value.as_str()).map(str::to_string)
}

/// (Not `set_text`: the check for words in the code would take it for a label of a widget.)
fn store_text(key: &str, value: &str) {
    save_change(|settings| {
        settings.insert(key.into(), toml::Value::String(value.into()));
    });
}

/// The language chosen in settings.toml (`language = "sv"`), if any: else the system's.
pub fn language() -> Option<String> {
    read_text("language")
}

/// Whether Digistiph may ask GitHub for new versions. None: the user hasn't been asked yet.
pub fn looks_for_updates() -> Option<bool> {
    read_settings().get("look-for-updates").and_then(|value| value.as_bool())
}

pub fn set_looks_for_updates(is_on: bool) {
    set_flag("look-for-updates", is_on)
}

/// Whether a sound plays as soon as it is chosen.
pub fn plays_when_chosen() -> bool {
    read_flag("play-at-once", true)
}

pub fn set_plays_when_chosen(is_on: bool) {
    set_flag("play-at-once", is_on)
}

/// Whether the notes of an instrument, and the formats of a sound, show as one row.
pub fn shows_groups() -> bool {
    read_flag("groups", true)
}

pub fn set_shows_groups(is_on: bool) {
    set_flag("groups", is_on)
}

/// Whether a sound plays over and over.
pub fn is_repeating() -> bool {
    read_flag("repeat", false)
}

pub fn set_repeating(is_on: bool) {
    set_flag("repeat", is_on)
}

/// Whether the window shows sounds as tiles in the grid, and not in the list.
pub fn shows_grid() -> bool {
    read_flag("grid", false)
}

pub fn set_shows_grid(is_on: bool) {
    set_flag("grid", is_on)
}

/// How loud sounds play, 0 to 1.
pub fn volume() -> f64 {
    let settings = read_settings();
    let saved_volume = settings
        .get("volume")
        .and_then(|value| value.as_float().or(value.as_integer().map(|number| number as f64)));
    saved_volume.filter(|value| (0.0..=1.0).contains(value)).unwrap_or(0.8)
}

pub fn set_volume(volume: f64) {
    save_change(|settings| {
        settings.insert("volume".into(), toml::Value::Float((volume * 100.0).round() / 100.0));
    });
}

/// Whether Digistiph is silent.
pub fn is_muted() -> bool {
    read_flag("muted", false)
}

pub fn set_muted(is_on: bool) {
    set_flag("muted", is_on)
}

/// The names of the MIDI devices that aren't listened to.
pub fn ignored_midi_devices() -> Vec<String> {
    let names =
        read_settings().get("midi-left-out").and_then(|value| value.as_array()).cloned().unwrap_or_default();
    names.iter().filter_map(|name| name.as_str().map(str::to_owned)).collect()
}

pub fn set_ignored_midi_devices(names: &[String]) {
    save_change(|settings| {
        settings.insert("midi-left-out".into(), names.to_vec().into());
    });
}

/// Whether MIDI keys play the slots of the open kit, not the sound in the player.
pub fn midi_plays_kit() -> bool {
    read_flag("midi-plays-kit", false)
}

pub fn set_midi_plays_kit(is_on: bool) {
    set_flag("midi-plays-kit", is_on)
}

/// The folder packs from zip files are unpacked into.
pub fn packs_folder() -> Option<PathBuf> {
    read_text("packs-folder").map(PathBuf::from)
}

pub fn set_packs_folder(dir: &Path) {
    store_text("packs-folder", &dir.to_string_lossy())
}

/// The sampler that the user chose last for a kit or pack. A new one is for the same.
pub fn last_sampler() -> Sampler {
    read_text("sampler").and_then(|saved_name| Sampler::from_saved_name(&saved_name)).unwrap_or_default()
}

pub fn set_last_sampler(sampler: Sampler) {
    store_text("sampler", sampler.saved_name())
}

fn export_folder_key(sampler: Sampler) -> String {
    // (The key for the default sampler has no name in it, because it is older than the support for several samplers.)
    if sampler == Sampler::default() {
        "export-folder".into()
    } else {
        format!("export-folder-{}", sampler.saved_name())
    }
}

/// The folder that kits and packs for this sampler were exported to last.
pub fn export_folder(sampler: Sampler) -> Option<PathBuf> {
    read_text(&export_folder_key(sampler)).map(PathBuf::from)
}

pub fn set_export_folder(sampler: Sampler, dir: &Path) {
    store_text(&export_folder_key(sampler), &dir.to_string_lossy())
}

/// Whether exported sounds keep their channels, or become mono or stereo.
pub fn export_channel_mode() -> crate::audio::ChannelMode {
    read_text("export-channels")
        .and_then(|saved_name| crate::audio::ChannelMode::from_saved_name(&saved_name))
        .unwrap_or_default()
}

pub fn set_export_channel_mode(channel_mode: crate::audio::ChannelMode) {
    store_text("export-channels", channel_mode.saved_name())
}
