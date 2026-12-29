//! The settings that Digistiph remembers, in `~/.config/digistiph/settings.toml`. The file has only what the user has
//! changed. A setting that is missing from it, or can't be read, has its default value.

use crate::samplers::Sampler;
use std::path::{Path, PathBuf};

pub fn path() -> PathBuf {
    glib::user_config_dir().join("digistiph").join("settings.toml")
}

fn read() -> toml::Table {
    read_from(&path()).unwrap_or_default()
}

/// The settings in the file; none if there is no file yet.
fn read_from(file: &Path) -> Result<toml::Table, String> {
    match std::fs::read_to_string(file) {
        Ok(s) => s.parse().map_err(|e: toml::de::Error| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(e) => Err(e.to_string()),
    }
}

/// Saves a setting with the others in the file. A file that can't be read (a mistake typed in it,
/// say) is left as it is: writing it anew would lose all that's in it.
fn change(edit: impl FnOnce(&mut toml::Table)) {
    if let Err(e) = change_in(&path(), edit) {
        glib::g_warning!("digistiph", "couldn't save {}: {e}", path().display());
    }
}

fn change_in(file: &Path, edit: impl FnOnce(&mut toml::Table)) -> Result<(), String> {
    let mut t = read_from(file)?;
    edit(&mut t);
    if let Some(dir) = file.parent() {
        crate::fsx::make_folder(dir).map_err(|e| e.to_string())?;
    }
    crate::fsx::write_atomic(file, t.to_string().as_bytes()).map_err(|e| e.to_string())
}

fn flag(key: &str, default: bool) -> bool {
    read().get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}

fn set_flag(key: &str, on: bool) {
    change(|t| {
        t.insert(key.into(), toml::Value::Boolean(on));
    });
}

fn word(key: &str) -> Option<String> {
    read().get(key).and_then(|v| v.as_str()).map(str::to_string)
}

fn set_word(key: &str, value: &str) {
    change(|t| {
        t.insert(key.into(), toml::Value::String(value.into()));
    });
}

/// The language chosen in settings.toml (`language = "sv"`), if any: else the system's.
pub fn language() -> Option<String> {
    word("language")
}

/// Whether a sound plays as soon as it is chosen.
pub fn plays_at_once() -> bool {
    flag("play-at-once", true)
}

pub fn set_plays_at_once(on: bool) {
    set_flag("play-at-once", on)
}

/// Whether the notes of an instrument, and the formats of a sound, show as one row.
pub fn groups() -> bool {
    flag("groups", true)
}

pub fn set_groups(on: bool) {
    set_flag("groups", on)
}

/// Whether a sound plays over and over.
pub fn repeats() -> bool {
    flag("repeat", false)
}

pub fn set_repeats(on: bool) {
    set_flag("repeat", on)
}

/// Whether the window shows sounds as tiles in the grid, and not in the list.
pub fn shows_grid() -> bool {
    flag("grid", false)
}

pub fn set_shows_grid(on: bool) {
    set_flag("grid", on)
}

/// How loud sounds play, 0 to 1.
pub fn volume() -> f64 {
    let t = read();
    let set = t.get("volume").and_then(|v| v.as_float().or(v.as_integer().map(|i| i as f64)));
    set.filter(|v| (0.0..=1.0).contains(v)).unwrap_or(0.8)
}

pub fn set_volume(volume: f64) {
    change(|t| {
        t.insert("volume".into(), toml::Value::Float((volume * 100.0).round() / 100.0));
    });
}

/// Whether Digistiph is silent.
pub fn is_muted() -> bool {
    flag("muted", false)
}

pub fn set_muted(on: bool) {
    set_flag("muted", on)
}

/// The names of the MIDI devices that aren't listened to.
pub fn midi_left_out() -> Vec<String> {
    let names = read().get("midi-left-out").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    names.iter().filter_map(|n| n.as_str().map(str::to_owned)).collect()
}

pub fn set_midi_left_out(names: &[String]) {
    change(|t| {
        t.insert("midi-left-out".into(), names.to_vec().into());
    });
}

/// Whether MIDI keys play the slots of the open kit, not the sound in the player.
pub fn midi_plays_kit() -> bool {
    flag("midi-plays-kit", false)
}

pub fn set_midi_plays_kit(on: bool) {
    set_flag("midi-plays-kit", on)
}

/// The folder packs from zip files are unpacked into.
pub fn packs_folder() -> Option<PathBuf> {
    word("packs-folder").map(PathBuf::from)
}

pub fn set_packs_folder(dir: &Path) {
    set_word("packs-folder", &dir.to_string_lossy())
}

/// The sampler that the user chose last for a kit or pack. A new one is for the same.
pub fn sampler() -> Sampler {
    word("sampler").and_then(|s| Sampler::from_saved_name(&s)).unwrap_or_default()
}

pub fn set_sampler(sampler: Sampler) {
    set_word("sampler", sampler.saved_name())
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
    word(&export_folder_key(sampler)).map(PathBuf::from)
}

pub fn set_export_folder(sampler: Sampler, dir: &Path) {
    set_word(&export_folder_key(sampler), &dir.to_string_lossy())
}

/// Whether exported sounds keep their channels, or become mono or stereo.
pub fn export_channels() -> crate::audio::ChannelMode {
    word("export-channels").and_then(|c| crate::audio::ChannelMode::from_saved_name(&c)).unwrap_or_default()
}

pub fn set_export_channels(channels: crate::audio::ChannelMode) {
    set_word("export-channels", channels.saved_name())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mistake_in_the_file_costs_nothing() {
        let d = crate::testutil::TempDir::new("settings");
        let (file, target) = (d.path().join("config/settings.toml"), d.path().join("mine.toml"));
        let set = |t: &mut toml::Table| drop(t.insert("tab".into(), "all".into()));
        change_in(&file, set).unwrap();
        assert_eq!(read_from(&file).unwrap().len(), 1);
        let typed = "language = \"sv\"\nshare-command = [\"a\"\n";
        std::fs::write(&file, typed).unwrap();
        assert!(change_in(&file, set).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), typed);
        // A link, to the user's dotfiles say, stays one.
        std::fs::write(&target, "language = \"sv\"\n").unwrap();
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&target, &file).unwrap();
        change_in(&file, set).unwrap();
        assert!(file.is_symlink());
        assert_eq!(read_from(&target).unwrap().len(), 2);
        // Its target gone (a disk that isn't there): the link is left as it is.
        std::fs::remove_file(&target).unwrap();
        assert!(change_in(&file, set).is_err());
        assert!(file.is_symlink() && !target.exists());
    }
}
