//! The samplers that kits and packs are made for. Each has a file of its own in `samplers/`, with all that Digistiph
//! knows of it; the rest of Digistiph only knows a `Sampler`. To add one: write its `Device`, and put it in `ALL`.
//! Nothing here knows of the window.

mod digitakt_2;
pub mod mpc_sample;

use std::io::Read;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::audio::ChannelMode;
use crate::export::{self, WrittenSound};
use crate::fsx;
use crate::library::Kind;

/// All there are; the first is for what isn't said to be for another.
const DEVICES: &[&dyn Device] = &[&digitakt_2::Digitakt2, &mpc_sample::MpcSample];

/// What went wrong, to be shown.
pub type Fault = Box<dyn std::error::Error + Send + Sync>;

/// What a WAV file is to be like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavFormat {
    pub rate: u32,
    /// 16 or 24.
    pub bits: u16,
}

/// What one sampler is like. Only what differs from a plain folder of WAV files needs to be said.
pub trait Device: Sync {
    /// As the library and the settings have it: never changed.
    fn saved_name(&self) -> &'static str;

    fn name(&self) -> String;

    fn wav_format(&self) -> WavFormat;

    /// The most sounds that a project on it has room for, if a kit or pack can have more.
    fn max_sounds(&self) -> Option<usize> {
        None
    }

    /// A file's or folder's name as it can show it.
    fn safe_name(&self, name: &str) -> String {
        export::safe_file_name(name)
    }

    /// Whether `folder` is its card or disk.
    fn is_card(&self, _folder: &Path) -> bool {
        false
    }

    /// Where in `folder`, that the user chose, an export goes. `is_project`: not only sounds.
    fn export_folder(&self, chosen_folder: &Path, _is_project: bool) -> PathBuf {
        chosen_folder.to_path_buf()
    }

    /// If these can be a project on it: the file that the user has to give for that.
    fn project_template(&self, _kind: Kind) -> Option<ProjectTemplate> {
        None
    }

    /// What sends sounds straight to it, if that can be done on this computer.
    fn connection(&self) -> Option<Box<dyn SamplerConnection>> {
        None
    }
}

/// A file from the user's own sampler, that projects are made from.
pub struct ProjectTemplate {
    /// What the copy that Digistiph keeps is called.
    pub copy_name: &'static str,
    /// The ending of such files.
    pub file_ending: &'static str,
    pub title: String,
    /// What it is for, while there is none.
    pub missing_text: String,
    /// What comes of it, once it is there.
    pub chosen_text: String,
    pub choose_text: String,
    pub parse: fn(&[u8]) -> Result<Box<dyn ProjectBuilder>, Fault>,
}

/// Nothing larger is read as a pattern.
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
    /// Where the copy is, beside the library.
    pub fn copy_path(&self, library: &Path) -> PathBuf {
        library.with_file_name(self.copy_name)
    }

    /// Keeps a copy of the user's file, if it will do.
    pub fn save_copy(&self, user_file: &Path, library: &Path) -> Result<(), Fault> {
        let bytes = read_project_file(user_file)?;
        (self.parse)(&bytes)?;
        Ok(fsx::write_atomic(&self.copy_path(library), &bytes)?)
    }

    /// None: the user hasn't given one.
    pub fn load(&self, library: &Path) -> Result<Option<Box<dyn ProjectBuilder>>, Fault> {
        let copy = self.copy_path(library);
        if copy.is_file() { (self.parse)(&read_project_file(&copy)?).map(Some) } else { Ok(None) }
    }
}

/// A project to be: a file, and a folder with the sounds beside it.
pub trait ProjectBuilder: Send {
    fn file_name(&self, name: &str) -> String;

    fn folder_name(&self, name: &str) -> String;

    /// The file's bytes, with these sounds in it.
    fn build(self: Box<Self>, sounds: &[WrittenSound]) -> std::io::Result<Vec<u8>>;
}

/// The way to a sampler that is connected.
pub trait SamplerConnection {
    /// Whether it is there, and answers.
    fn check_connected(&self) -> Result<(), Fault>;

    /// What sending so many sounds does, for the user to say yes to.
    fn confirmation_text(&self, sound_count: usize) -> String;

    /// Sends `sounds` (each with its number) into a new folder on it. Each is made in `work` first, a folder to
    /// write in.
    fn send_sounds(
        &self,
        sounds: &[(i64, PathBuf)],
        name: &str,
        channel_mode: ChannelMode,
        work_folder: &Path,
        should_stop: &AtomicBool,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<SendResult, Fault>;
}

#[derive(Debug, Default, PartialEq)]
pub struct SendResult {
    /// Where they are on the sampler.
    pub folder: String,
    pub sound_count: usize,
    /// Those that couldn't be, and why.
    pub failed: Vec<(String, String)>,
    pub was_stopped: bool,
}

/// One of them.
#[derive(Clone, Copy)]
pub struct Sampler(&'static dyn Device);

impl Sampler {
    pub fn all() -> impl Iterator<Item = Sampler> {
        DEVICES.iter().map(|device| Sampler(*device))
    }

    pub fn from_saved_name(saved_name: &str) -> Option<Sampler> {
        Sampler::all().find(|sampler| sampler.saved_name() == saved_name)
    }
}

impl Deref for Sampler {
    type Target = dyn Device;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl Default for Sampler {
    fn default() -> Self {
        Sampler(DEVICES[0])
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
        let keys: std::collections::HashSet<_> = Sampler::all().map(|sampler| sampler.saved_name()).collect();
        assert_eq!(keys.len(), DEVICES.len(), "two have the same key");
        // What libraries have from before there were several.
        assert_eq!(Sampler::default().saved_name(), "digitakt-2");
        for sampler in Sampler::all() {
            assert_eq!(Sampler::from_saved_name(sampler.saved_name()), Some(sampler));
            assert!([16, 24].contains(&sampler.wav_format().bits), "{sampler:?}");
            // A name stays one that any disk takes.
            let name = sampler.safe_name("Ba/ss: å 1");
            assert!(name == export::safe_file_name(&name) && name.ends_with(" 1"), "{sampler:?}: {name}");
        }
        assert_eq!(Sampler::from_saved_name("something newer"), None);
    }

    #[test]
    fn the_users_own_pattern_is_kept() {
        let temp_dir = TempDir::new("pattern");
        let (user_file, library) = (temp_dir.path().join("Empty.xpj"), temp_dir.path().join("library.db"));
        let template = mpc_sample::MpcSample.project_template(Kind::Kit).unwrap();
        assert!(template.load(&library).unwrap().is_none());
        std::fs::write(&user_file, mpc_sample::tests::project_bytes(|_| ())).unwrap();
        template.save_copy(&user_file, &library).unwrap();
        assert_eq!(std::fs::read(template.copy_path(&library)).unwrap(), std::fs::read(&user_file).unwrap());
        // What isn't one leaves the one there is.
        std::fs::write(&user_file, "no").unwrap();
        assert!(
            template.save_copy(&user_file, &library).is_err()
                && template.save_copy(temp_dir.path(), &library).is_err()
        );
        assert!(template.load(&library).unwrap().is_some());
    }
}
