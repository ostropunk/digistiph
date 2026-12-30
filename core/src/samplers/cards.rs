//! Finds the memory cards in the computer: those in a card reader, and those in a sampler that shows its card as a disk
//! over USB.

use std::path::PathBuf;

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
#[cfg(target_os = "linux")]
mod tests {
    use super::*;

    #[test]
    fn only_cards_are_found() {
        let mount_list = "/dev/a / ext4 rw 0 0\n/dev/b /run/media/me/MY\\040CÅRD\\134x vfat rw 0 0\n\
            /dev/c /mnt/music btrfs rw 0 0\nnas:/x /mnt/nas nfs4 rw 0 0\n/dev/d /mnt/tracker\\ exfat rw 0 0\nbad\n";
        assert_eq!(
            cards_in_mount_list(mount_list.as_bytes()),
            [PathBuf::from("/run/media/me/MY CÅRD\\x"), PathBuf::from("/mnt/tracker\\")]
        );
    }
}
