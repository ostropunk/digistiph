//! The memory cards of samplers: those in a card reader, and those in a sampler that shows its card as a disk over USB.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use super::{AnyError, Sampler, SamplerConnection, SendResult, SoundsToSend};
use crate::export::{self, Destination};

/// Sends to a sampler by writing to its memory card. Nothing on the card is replaced.
pub(super) struct CardConnection {
    pub sampler: Sampler,
    /// The text for the user if the card isn't in the computer: what to do about it.
    pub not_found_text: fn() -> String,
    pub confirmation_text: fn(usize) -> String,
}

impl CardConnection {
    fn find_card(&self) -> Result<PathBuf, AnyError> {
        self.sampler.find_card().ok_or_else(|| (self.not_found_text)().into())
    }

    fn write_to_card(
        &self,
        card: &Path,
        collection: &SoundsToSend,
        should_stop: &AtomicBool,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<SendResult, AnyError> {
        let SoundsToSend { name, kind, sounds, channel_mode, library_path } = collection;
        let destination = Destination::create(card, name, *kind, self.sampler, library_path)?;
        let folder = destination.folder.clone();
        let project_file = destination.project_file().map(Path::to_path_buf);
        let exported = export::export_sounds(sounds, destination, *channel_mode, should_stop, progress);
        let mut failed = exported.failed;
        let place = project_file.as_ref().unwrap_or(&folder);
        let place = place.strip_prefix(card).unwrap_or(place).to_string_lossy().into_owned();
        // The computer writes to a card with a delay. Only when all is really there may the user be told that it is done.
        if exported.sound_count > 0
            && let Err(e) = finish_writing(&folder, project_file.as_deref())
        {
            failed.push((place.clone(), e.to_string()));
        }
        Ok(SendResult { place, sound_count: exported.sound_count, failed, was_stopped: exported.was_stopped })
    }
}

impl SamplerConnection for CardConnection {
    fn check_connected(&self) -> Result<(), AnyError> {
        self.find_card().map(drop)
    }

    fn confirmation_text(&self, sound_count: usize) -> String {
        (self.confirmation_text)(sound_count)
    }

    /// (The work folder isn't needed: the card is a disk, and what is half done there never gets its real name.)
    fn send_sounds(
        &self,
        collection: &SoundsToSend,
        _work_folder: &Path,
        should_stop: &AtomicBool,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<SendResult, AnyError> {
        self.write_to_card(&self.find_card()?, collection, should_stop, progress)
    }
}

/// Waits until the files in a folder, the folder itself and the project's file beside it are really on the disk.
fn finish_writing(folder: &Path, project_file: Option<&Path>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        File::open(entry?.path())?.sync_all()?;
    }
    for path in [Some(folder), project_file, folder.parent()].into_iter().flatten() {
        File::open(path)?.sync_all()?;
    }
    Ok(())
}

/// The folders that memory cards are mounted on. Disks of other kinds are left out: a sampler's card has FAT or exFAT.
#[cfg(target_os = "linux")]
pub fn mounted_cards() -> Vec<PathBuf> {
    cards_in_mount_list(&std::fs::read("/proc/self/mounts").unwrap_or_default())
}

/// The folders of all disks except the Mac's own.
#[cfg(target_os = "macos")]
pub fn mounted_cards() -> Vec<PathBuf> {
    let volumes = std::fs::read_dir("/Volumes").into_iter().flatten().flatten();
    // (The Mac's own disk is there as a link.)
    let is_folder = |entry: &std::fs::DirEntry| entry.file_type().is_ok_and(|kind| kind.is_dir());
    volumes.filter(is_folder).map(|entry| entry.path()).collect()
}

/// `mount_list`: Linux's list, a line for each disk, with its device, folder and file system first.
#[cfg(target_os = "linux")]
fn cards_in_mount_list(mount_list: &[u8]) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    const CARD_FILE_SYSTEMS: [&[u8]; 3] = [b"vfat", b"exfat", b"msdos"];
    let card_in_line = |line: &[u8]| {
        let mut fields = line.split(|byte| *byte == b' ').skip(1);
        let (folder, file_system) = (fields.next()?, fields.next()?);
        CARD_FILE_SYSTEMS
            .contains(&file_system)
            .then(|| PathBuf::from(std::ffi::OsString::from_vec(unescape_folder(folder))))
    };
    mount_list.split(|byte| *byte == b'\n').filter_map(card_in_line).collect()
}

/// In the list, a space in a name is written as `\040`: its number with three digits from 0 to 7.
#[cfg(target_os = "linux")]
fn unescape_folder(escaped: &[u8]) -> Vec<u8> {
    let mut folder = vec![];
    let mut rest = escaped;
    while let Some((first, after)) = rest.split_first() {
        let number =
            after.get(..3).filter(|_| *first == b'\\').and_then(|digits| std::str::from_utf8(digits).ok());
        match number.and_then(|digits| u8::from_str_radix(digits, 8).ok()) {
            Some(byte) => {
                folder.push(byte);
                rest = &after[3..];
            }
            None => {
                folder.push(*first);
                rest = after;
            }
        }
    }
    folder
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{self, ChannelMode};
    use crate::fsx;
    use crate::library::CollectionKind;
    use crate::samplers::mpc_sample;
    use crate::testutil::TempDir;

    #[cfg(target_os = "linux")]
    #[test]
    fn only_cards_are_found() {
        let mount_list = "/dev/a / ext4 rw 0 0\n/dev/b /run/media/me/MY\\040CÅRD\\134x vfat rw 0 0\n\
            /dev/c /mnt/music btrfs rw 0 0\nnas:/x /mnt/nas nfs4 rw 0 0\n/dev/d /mnt/tracker\\ exfat rw 0 0\nbad\n";
        assert_eq!(
            cards_in_mount_list(mount_list.as_bytes()),
            [PathBuf::from("/run/media/me/MY CÅRD\\x"), PathBuf::from("/mnt/tracker\\")]
        );
    }

    /// A folder that is like the card of a sampler, and what is sent to it.
    struct TestCard {
        temp_dir: TempDir,
        connection: CardConnection,
        kick: PathBuf,
    }

    impl TestCard {
        fn new(saved_name: &str, folders: &[&str]) -> TestCard {
            let temp_dir = TempDir::new(&format!("card-{saved_name}"));
            for folder in folders {
                std::fs::create_dir_all(temp_dir.path().join("card").join(folder)).unwrap();
            }
            let sampler = Sampler::from_saved_name(saved_name).unwrap();
            assert!(sampler.is_card(&temp_dir.path().join("card")));
            let connection =
                CardConnection { sampler, not_found_text: String::new, confirmation_text: |_| String::new() };
            let kick = temp_dir.path().join("Kick.wav");
            std::fs::write(&kick, audio::to_wav_16(&audio::tests::tone(44100, 1, 0.1, 60.0))).unwrap();
            TestCard { temp_dir, connection, kick }
        }

        fn library_path(&self) -> PathBuf {
            self.temp_dir.path().join("library.db")
        }

        fn send(&self, kind: CollectionKind, sounds: Vec<(i64, PathBuf)>, should_stop: bool) -> SendResult {
            let collection = SoundsToSend {
                name: "My Kit".into(),
                kind,
                sounds,
                channel_mode: ChannelMode::AsTheyAre,
                library_path: self.library_path(),
            };
            let card = self.temp_dir.path().join("card");
            let should_stop = AtomicBool::new(should_stop);
            self.connection.write_to_card(&card, &collection, &should_stop, &mut |_, _| {}).unwrap()
        }

        fn names_in(&self, folder: &str) -> Vec<String> {
            let entries = std::fs::read_dir(self.temp_dir.path().join("card").join(folder)).unwrap();
            let mut names: Vec<String> = entries.map(|entry| fsx::name_of(&entry.unwrap().path())).collect();
            names.sort();
            names
        }
    }

    #[test]
    fn a_kit_on_a_trackers_card_replaces_nothing() {
        let card =
            TestCard::new("polyend-tracker", &["Instruments", "Projects", "Workspace", "Samples/My Kit"]);
        // The user has a folder with the kit's name already.
        let users_file = card.temp_dir.path().join("card/Samples/My Kit/01 Kick.wav");
        std::fs::write(&users_file, "mine").unwrap();
        let missing_file = card.temp_dir.path().join("Gone.wav");
        let sent = card.send(CollectionKind::Kit, vec![(1, card.kick.clone()), (2, missing_file)], false);
        assert_eq!((sent.place.as_str(), sent.sound_count, sent.was_stopped), ("Samples/My Kit 2", 1, false));
        assert_eq!(sent.failed.len(), 1);
        assert_eq!(card.names_in("Samples/My Kit 2"), ["01 Kick.wav", "My Kit 2.pti"]);
        // A pack has no instrument. If it is stopped before the first sound, no folder is left.
        let sent = card.send(CollectionKind::Pack, vec![(1, card.kick.clone())], false);
        assert_eq!(sent.place, "Samples/My Kit 3");
        assert_eq!(card.names_in("Samples/My Kit 3"), ["01 Kick.wav"]);
        assert!(card.send(CollectionKind::Kit, vec![(1, card.kick.clone())], true).was_stopped);
        assert_eq!(card.names_in("Samples"), ["My Kit", "My Kit 2", "My Kit 3"]);
        assert_eq!(std::fs::read_to_string(&users_file).unwrap(), "mine");
    }

    #[test]
    fn a_kit_on_the_card_of_an_mpc_sample() {
        let card = TestCard::new("mpc-sample", &["MPC-Sample/Projects/My Kit_[ProjectData]"]);
        let users_project = card.temp_dir.path().join("card/MPC-Sample/Projects/My Kit.xpj");
        std::fs::write(&users_project, "mine").unwrap();
        let send = |kind, should_stop| card.send(kind, vec![(1, card.kick.clone())], should_stop);
        // Without an empty project from the user, there are only sounds.
        assert_eq!(send(CollectionKind::Kit, false).place, "MPC-Sample/Samples/My Kit");
        let template = card.connection.sampler.project_template(CollectionKind::Kit).unwrap();
        let users_empty_project = card.temp_dir.path().join("Empty.xpj");
        std::fs::write(&users_empty_project, mpc_sample::tests::project_bytes(|_| ())).unwrap();
        template.save_copy(&users_empty_project, &card.library_path()).unwrap();
        let sent = send(CollectionKind::Kit, false);
        assert_eq!((sent.place.as_str(), sent.sound_count), ("MPC-Sample/Projects/My Kit 2.xpj", 1));
        assert_eq!(sent.failed, []);
        assert_eq!(card.names_in("MPC-Sample/Projects/My Kit 2_[ProjectData]"), ["01 Kick.wav"]);
        // A pack is never a project, and nothing is left of a project that was stopped.
        assert_eq!(send(CollectionKind::Pack, false).place, "MPC-Sample/Samples/My Kit 2");
        assert_eq!(send(CollectionKind::Kit, true).sound_count, 0);
        assert_eq!(
            card.names_in("MPC-Sample/Projects"),
            ["My Kit 2.xpj", "My Kit 2_[ProjectData]", "My Kit.xpj", "My Kit_[ProjectData]"]
        );
        assert_eq!(std::fs::read_to_string(&users_project).unwrap(), "mine");
    }
}
