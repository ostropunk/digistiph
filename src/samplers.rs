//! The samplers that kits and packs are made for. Each has a file of its own in `samplers/`, with all that Digistiph
//! knows of it; the rest of Digistiph only knows a `Sampler`. To add one: write its `Device`, and put it in `ALL`.
//! Nothing here knows of the window.

mod digitakt_2;
pub mod mpc_sample;

use std::io::Read;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::audio::Channels;
use crate::export::{self, Written};
use crate::fsx;
use crate::library::Kind;

/// All there are; the first is for what isn't said to be for another.
const ALL: &[&dyn Device] = &[&digitakt_2::Digitakt2, &mpc_sample::MpcSample];

/// What went wrong, to be shown.
pub type Fault = Box<dyn std::error::Error + Send + Sync>;

/// What a WAV file is to be like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    /// 16 or 24.
    pub bits: u16,
}

/// What one sampler is like. Only what differs from a plain folder of WAV files needs to be said.
pub trait Device: Sync {
    /// As the library and the settings have it: never changed.
    fn key(&self) -> &'static str;

    fn name(&self) -> String;

    fn format(&self) -> Format;

    /// The most sounds that a project on it has room for, if a kit or pack can have more.
    fn most(&self) -> Option<usize> {
        None
    }

    /// A file's or folder's name as it can show it.
    fn safe_name(&self, name: &str) -> String {
        export::safe(name)
    }

    /// Whether `folder` is its card or disk.
    fn is_card(&self, _folder: &Path) -> bool {
        false
    }

    /// Where in `folder`, that the user chose, an export goes. `is_project`: not only sounds.
    fn place_in(&self, folder: &Path, _is_project: bool) -> PathBuf {
        folder.to_path_buf()
    }

    /// If these can be a project on it: the file that the user has to give for that.
    fn pattern(&self, _kind: Kind) -> Option<Pattern> {
        None
    }

    /// What sends sounds straight to it, if that can be done on this computer.
    fn link(&self) -> Option<Box<dyn Link>> {
        None
    }
}

/// A file from the user's own sampler, that projects are made from.
pub struct Pattern {
    /// What the copy that Digistiph keeps is called.
    pub file: &'static str,
    /// The ending of such files.
    pub ending: &'static str,
    pub title: String,
    /// What it is for, while there is none.
    pub missing: String,
    /// What comes of it, once it is there.
    pub there: String,
    pub choose: String,
    pub read: fn(&[u8]) -> Result<Box<dyn Project>, Fault>,
}

/// Nothing larger is read as a pattern.
const LARGEST: u64 = 64 << 20;

fn read_whole(path: &Path) -> std::io::Result<Vec<u8>> {
    // (Opening a pipe would wait for somebody to write to it, for ever.)
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::Error::other(t!("error.not_a_file", name = path.display())));
    }
    let mut bytes = vec![];
    std::fs::File::open(path)?.take(LARGEST).read_to_end(&mut bytes)?;
    Ok(bytes)
}

impl Pattern {
    /// Where the copy is, beside the library.
    pub fn kept_at(&self, library: &Path) -> PathBuf {
        library.with_file_name(self.file)
    }

    /// Keeps a copy of the user's file, if it will do.
    pub fn keep(&self, from: &Path, library: &Path) -> Result<(), Fault> {
        let bytes = read_whole(from)?;
        (self.read)(&bytes)?;
        Ok(fsx::write_atomic(&self.kept_at(library), &bytes)?)
    }

    /// None: the user hasn't given one.
    pub fn load(&self, library: &Path) -> Result<Option<Box<dyn Project>>, Fault> {
        let kept = self.kept_at(library);
        if kept.is_file() { (self.read)(&read_whole(&kept)?).map(Some) } else { Ok(None) }
    }
}

/// A project to be: a file, and a folder with the sounds beside it.
pub trait Project: Send {
    fn file(&self, name: &str) -> String;

    fn folder(&self, name: &str) -> String;

    /// The file's bytes, with these sounds in it.
    fn with(self: Box<Self>, sounds: &[Written]) -> std::io::Result<Vec<u8>>;
}

/// The way to a sampler that is connected.
pub trait Link {
    /// Whether it is there, and answers.
    fn check(&self) -> Result<(), Fault>;

    /// What sending so many sounds does, for the user to say yes to.
    fn about(&self, count: usize) -> String;

    /// Sends `sounds` (each with its number) into a new folder on it. Each is made in `work` first, a folder to
    /// write in.
    fn send(
        &self,
        sounds: &[(i64, PathBuf)],
        name: &str,
        channels: Channels,
        work: &Path,
        stop: &AtomicBool,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<Sent, Fault>;
}

#[derive(Debug, Default, PartialEq)]
pub struct Sent {
    /// Where they are on the sampler.
    pub folder: String,
    pub sounds: usize,
    /// Those that couldn't be, and why.
    pub failed: Vec<(String, String)>,
    pub was_stopped: bool,
}

/// One of them.
#[derive(Clone, Copy)]
pub struct Sampler(&'static dyn Device);

impl Sampler {
    pub fn all() -> impl Iterator<Item = Sampler> {
        ALL.iter().map(|d| Sampler(*d))
    }

    pub fn from_key(key: &str) -> Option<Sampler> {
        Sampler::all().find(|s| s.key() == key)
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
        Sampler(ALL[0])
    }
}

impl PartialEq for Sampler {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl std::fmt::Debug for Sampler {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.key())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn each_has_what_it_needs() {
        let keys: std::collections::HashSet<_> = Sampler::all().map(|s| s.key()).collect();
        assert_eq!(keys.len(), ALL.len(), "two have the same key");
        // What libraries have from before there were several.
        assert_eq!(Sampler::default().key(), "digitakt-2");
        for s in Sampler::all() {
            assert_eq!(Sampler::from_key(s.key()), Some(s));
            assert!([16, 24].contains(&s.format().bits), "{s:?}");
            // A name stays one that any disk takes.
            let name = s.safe_name("Ba/ss: å 1");
            assert!(name == export::safe(&name) && name.ends_with(" 1"), "{s:?}: {name}");
        }
        assert_eq!(Sampler::from_key("something newer"), None);
    }

    #[test]
    fn the_users_own_pattern_is_kept() {
        let d = TempDir::new("pattern");
        let (from, library) = (d.path().join("Empty.xpj"), d.path().join("library.db"));
        let pattern = mpc_sample::MpcSample.pattern(Kind::Kit).unwrap();
        assert!(pattern.load(&library).unwrap().is_none());
        std::fs::write(&from, mpc_sample::tests::project(|_| ())).unwrap();
        pattern.keep(&from, &library).unwrap();
        assert_eq!(std::fs::read(pattern.kept_at(&library)).unwrap(), std::fs::read(&from).unwrap());
        // What isn't one leaves the one there is.
        std::fs::write(&from, "no").unwrap();
        assert!(pattern.keep(&from, &library).is_err() && pattern.keep(d.path(), &library).is_err());
        assert!(pattern.load(&library).unwrap().is_some());
    }
}
