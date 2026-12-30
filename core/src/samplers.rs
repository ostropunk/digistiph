//! The samplers that kits and packs are made for, and the formats of programs that play them. Each has a file of its own
//! in `samplers/`, with all that Digistiph knows about it; the rest of the program only uses `Sampler`. To add one, write
//! its `SamplerModel` and put it in `SAMPLER_MODELS`. Nothing here depends on the window.

mod cards;
mod digitakt_2;
mod mpc;
pub mod mpc_sample;
mod polyend_tracker;
mod sfz;

use std::io::Read;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::audio::ChannelMode;
use crate::export::{self, WrittenSound};
use crate::fsx;
use crate::library::CollectionKind;

/// All samplers that Digistiph knows. The first is used for a kit or pack that doesn't say which one it is for.
const SAMPLER_MODELS: &[&dyn SamplerModel] =
    &[&digitakt_2::Digitakt2, &mpc_sample::MpcSample, &mpc::Mpc, &polyend_tracker::PolyendTracker, &sfz::Sfz];

/// Any error, to be shown to the user as text.
pub type AnyError = Box<dyn std::error::Error + Send + Sync>;

/// The format of the WAV files that a sampler takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavFormat {
    pub rate: u32,
    /// 16 or 24.
    pub bits: u16,
}

/// What one sampler is like. Every sampler needs `saved_name`, `name` and `wav_format`. The rest is only for a
/// sampler that takes more than a plain folder of WAV files.
pub trait SamplerModel: Sync {
    /// What the library and the settings call it. This must never change, or saved kits would lose their sampler.
    fn saved_name(&self) -> &'static str;

    fn name(&self) -> String;

    fn wav_format(&self) -> WavFormat;

    /// The most sounds that a project on the sampler has room for. None if there is no such limit to warn about.
    fn max_sounds(&self) -> Option<usize> {
        None
    }

    /// The name of a file or folder, with only the characters that the sampler can show.
    fn safe_name(&self, name: &str) -> String {
        export::safe_file_name(name)
    }

    /// Whether the folder is the sampler's own memory card or disk.
    fn is_card(&self, _folder: &Path) -> bool {
        false
    }

    /// The folder that an export goes into, when the user chose `chosen_folder`: on the sampler's card, projects and
    /// sounds may have places of their own. `is_project`: the export is a project, not only sounds.
    fn export_folder(&self, chosen_folder: &Path, _is_project: bool) -> PathBuf {
        chosen_folder.to_path_buf()
    }

    /// What projects are made from, if a kit (or a pack) can become a project on this sampler. The user has to give
    /// it.
    fn project_template(&self, _kind: CollectionKind) -> Option<ProjectTemplate> {
        None
    }

    /// The file that loads a whole kit, if the sampler has such files. It is written into the kit's folder, beside the
    /// sounds.
    fn kit_file(&self) -> Option<KitFile> {
        None
    }

    /// What sends sounds straight to the sampler. None if that can't be done on this computer.
    fn connection(&self) -> Option<Box<dyn SamplerConnection>> {
        None
    }
}

/// A file that loads a whole kit on a sampler, and how it is made.
pub struct KitFile {
    /// The ending of its name, without a dot.
    pub ending: &'static str,
    /// Gives the bytes of the file. It is called with the name of the kit, the folder that its sounds have been written
    /// into, and those sounds.
    pub build: fn(&str, &Path, &[WrittenSound]) -> Result<Vec<u8>, AnyError>,
}

/// The name with only characters that a sampler with a simple screen is sure to show: "å" becomes "a", and other
/// unusual characters become "-".
fn ascii_name(name: &str) -> String {
    let is_accent_mark = |character: &char| ('\u{300}'..='\u{36f}').contains(character);
    let shown_char =
        |character: char| if character == ' ' || character.is_ascii_graphic() { character } else { '-' };
    let decomposed = glib::normalize(name, glib::NormalizeMode::Default);
    let without_accents = decomposed.chars().filter(|character| !is_accent_mark(character));
    export::safe_file_name(&without_accents.map(shown_char).collect::<String>())
}

/// An empty project that the user has saved on their own sampler: Digistiph makes projects by adding sounds to it.
/// This says how such a file is read and kept, and has the texts for the row where the user chooses it.
pub struct ProjectTemplate {
    /// The file name of the copy that Digistiph keeps.
    pub copy_name: &'static str,
    /// The ending of the names of such files, without a dot.
    pub file_ending: &'static str,
    pub title: String,
    /// The text that says what the file is for, shown until the user has given one.
    pub missing_text: String,
    /// The text that is shown once the user has given one: what an export becomes with it.
    pub chosen_text: String,
    pub choose_text: String,
    pub parse_project: fn(&[u8]) -> Result<Box<dyn ProjectBuilder>, AnyError>,
}

/// No more than this is read of a project file, packed or unpacked.
const MAX_PROJECT_BYTES: u64 = 64 << 20;

fn read_project_file(path: &Path) -> std::io::Result<Vec<u8>> {
    // (Opening a pipe would wait for somebody to write to it, for ever.)
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::Error::other(t!("error.not_a_file", name = path.display())));
    }
    let mut bytes = vec![];
    std::fs::File::open(path)?.take(MAX_PROJECT_BYTES).read_to_end(&mut bytes)?;
    Ok(bytes)
}

impl ProjectTemplate {
    /// The path of the copy that Digistiph keeps, beside the library.
    pub fn copy_path(&self, library_path: &Path) -> PathBuf {
        library_path.with_file_name(self.copy_name)
    }

    /// Saves a copy of the user's file. Gives an error, and saves nothing, if no projects can be made from it.
    pub fn save_copy(&self, user_file: &Path, library_path: &Path) -> Result<(), AnyError> {
        let bytes = read_project_file(user_file)?;
        (self.parse_project)(&bytes)?;
        Ok(fsx::write_atomic(&self.copy_path(library_path), &bytes)?)
    }

    /// Reads the copy that Digistiph keeps. None if the user hasn't given a file.
    pub fn load(&self, library_path: &Path) -> Result<Option<Box<dyn ProjectBuilder>>, AnyError> {
        let copy = self.copy_path(library_path);
        if copy.is_file() { (self.parse_project)(&read_project_file(&copy)?).map(Some) } else { Ok(None) }
    }
}

/// Builds a project for a sampler: a file, and beside it a folder with the sounds.
pub trait ProjectBuilder: Send {
    fn file_name(&self, name: &str) -> String;

    fn folder_name(&self, name: &str) -> String;

    /// The bytes of the project's file, with these sounds in the project.
    fn build(self: Box<Self>, sounds: &[WrittenSound]) -> std::io::Result<Vec<u8>>;
}

/// Sends sounds to a sampler that is connected to the computer.
pub trait SamplerConnection {
    /// Gives an error if the sampler isn't connected, or doesn't answer.
    fn check_connected(&self) -> Result<(), AnyError>;

    /// The text that asks the user before sending: what happens when this many sounds are sent.
    fn confirmation_text(&self, sound_count: usize) -> String;

    /// Sends a kit or pack into a new folder on the sampler. The folder gets the name of the kit or pack, with a number
    /// if that is taken. If the sounds have to be converted on the computer first, that is done in `work_folder`.
    /// `progress` is called with how many are done, and how many there are.
    fn send_sounds(
        &self,
        collection: &SoundsToSend,
        work_folder: &Path,
        should_stop: &AtomicBool,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<SendResult, AnyError>;
}

/// A kit or pack that is sent to a sampler.
pub struct SoundsToSend {
    pub name: String,
    pub kind: CollectionKind,
    /// The file of each sound, with the number of its slot or its place in the pack.
    pub sounds: Vec<(i64, PathBuf)>,
    pub channel_mode: ChannelMode,
    /// The library's file: the user's empty project is kept beside it (`ProjectTemplate`).
    pub library_path: PathBuf,
}

#[derive(Debug, Default, PartialEq)]
pub struct SendResult {
    /// The folder on the sampler that has the sounds, or the file of the project that they are in.
    pub place: String,
    pub sound_count: usize,
    /// The names of the files that couldn't be sent, and why.
    pub failed: Vec<(String, String)>,
    pub was_stopped: bool,
}

/// One of the samplers in `SAMPLER_MODELS`. It has all the methods of `SamplerModel`.
#[derive(Clone, Copy)]
pub struct Sampler(&'static dyn SamplerModel);

impl Sampler {
    /// The folder of the sampler's memory card, if it is in the computer now. (This reads from the disk, so not on the
    /// window's thread.)
    pub fn find_card(self) -> Option<PathBuf> {
        cards::mounted_cards().into_iter().find(|folder| self.is_card(folder))
    }

    pub fn all() -> impl Iterator<Item = Sampler> {
        SAMPLER_MODELS.iter().map(|device| Sampler(*device))
    }

    pub fn from_saved_name(saved_name: &str) -> Option<Sampler> {
        Sampler::all().find(|sampler| sampler.saved_name() == saved_name)
    }
}

impl Deref for Sampler {
    type Target = dyn SamplerModel;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl Default for Sampler {
    fn default() -> Self {
        Sampler(SAMPLER_MODELS[0])
    }
}

impl PartialEq for Sampler {
    fn eq(&self, other: &Self) -> bool {
        self.saved_name() == other.saved_name()
    }
}

impl std::fmt::Debug for Sampler {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.saved_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn each_has_what_it_needs() {
        let saved_names: std::collections::HashSet<_> =
            Sampler::all().map(|sampler| sampler.saved_name()).collect();
        assert_eq!(saved_names.len(), SAMPLER_MODELS.len(), "two have the same saved name");
        // Libraries from before there were several samplers are for the Digitakt II, so it has to stay the first.
        assert_eq!(Sampler::default().saved_name(), "digitakt-2");
        for sampler in Sampler::all() {
            assert_eq!(Sampler::from_saved_name(sampler.saved_name()), Some(sampler));
            assert!([16, 24].contains(&sampler.wav_format().bits), "{sampler:?}");
            // A name that a sampler can show is also one that any file system takes.
            let name = sampler.safe_name("Ba/ss: å 1");
            assert!(name == export::safe_file_name(&name) && name.ends_with(" 1"), "{sampler:?}: {name}");
        }
        assert_eq!(Sampler::from_saved_name("something newer"), None);
    }

    #[test]
    fn the_users_project_template_is_kept() {
        let temp_dir = TempDir::new("template");
        let (user_file, library) = (temp_dir.path().join("Empty.xpj"), temp_dir.path().join("library.db"));
        let template = mpc_sample::MpcSample.project_template(CollectionKind::Kit).unwrap();
        assert!(template.load(&library).unwrap().is_none());
        std::fs::write(&user_file, mpc_sample::tests::project_bytes(|_| ())).unwrap();
        template.save_copy(&user_file, &library).unwrap();
        assert_eq!(std::fs::read(template.copy_path(&library)).unwrap(), std::fs::read(&user_file).unwrap());
        // A file that isn't a project gives an error, and the copy from before stays.
        std::fs::write(&user_file, "no").unwrap();
        assert!(
            template.save_copy(&user_file, &library).is_err()
                && template.save_copy(temp_dir.path(), &library).is_err()
        );
        assert!(template.load(&library).unwrap().is_some());
    }
}
