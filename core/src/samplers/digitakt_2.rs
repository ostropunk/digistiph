//! The Elektron Digitakt II. It takes plain folders of WAV files. Sounds can also be sent straight to it over USB
//! with `elektroid-cli`, a program that comes with Elektroid. They go into a new folder: nothing on the Digitakt is
//! replaced, moved or deleted.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::audio::ChannelMode;
use crate::{export, fsx};

use super::{AnyError, SamplerConnection, SamplerModel, SendResult, SoundsToSend, WavFormat};

pub struct Digitakt2;

impl SamplerModel for Digitakt2 {
    fn saved_name(&self) -> &'static str {
        "digitakt-2"
    }

    fn name(&self) -> String {
        t!("digitakt_2.name")
    }

    /// The format that the Digitakt II itself uses, from its manual for OS 1.17.
    fn wav_format(&self) -> WavFormat {
        WavFormat { rate: 48000, bits: 16 }
    }

    /// This number is also from its manual.
    fn max_sounds(&self) -> Option<usize> {
        Some(1016)
    }

    fn connection(&self) -> Option<Box<dyn SamplerConnection>> {
        Some(Box::new(Elektroid::find_installed()?))
    }
}

/// The folder on the Digitakt that Digistiph makes all its folders in. A kit or pack whose own name can't be used
/// gets a folder with this name too.
const PARENT_FOLDER: &str = "Digistiph";
/// The name that shows which of Elektroid's devices is the Digitakt II.
const DEVICE_NAME: &str = "Digitakt II";
/// The most characters in the name of a file or folder on the Digitakt, according to Elektroid.
const MAX_NAME_CHARS: usize = 32;
/// How long to wait for an answer from Elektroid. Sending a sound gets more time, by its size.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
/// The slowest speed that a sound may be sent at before it is given up. (About 60,000 bytes a second is usual.)
const SLOWEST_BYTES_PER_SEC: u64 = 10_000;
/// How long Elektroid gets to end by itself when it is asked to, before it is forced to.
const EXIT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{}", t!("digitakt_2.not_there"))]
    NotConnected,
    #[error("{}", t!("digitakt_2.no_answer"))]
    NoAnswer,
    /// The new folder isn't on the Digitakt, or isn't empty. Nothing is sent then, as that could replace something.
    #[error("{}", t!("digitakt_2.no_folder"))]
    FolderNotNew,
    #[error("{}", t!("window.stopping"))]
    Stopped,
    /// Elektroid reported an error: this is its message.
    #[error("{0}")]
    ElektroidFailed(String),
    #[error(transparent)]
    Audio(#[from] crate::audio::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// The path of `elektroid-cli`, Elektroid's program for the command line.
struct Elektroid(PathBuf);

impl Elektroid {
    /// None if Elektroid isn't installed. (It is only looked for the first time, so Digistiph has to be started again
    /// after Elektroid is installed.)
    fn find_installed() -> Option<Elektroid> {
        static PROGRAM: OnceLock<Option<PathBuf>> = OnceLock::new();
        PROGRAM.get_or_init(|| glib::find_program_in_path("elektroid-cli")).clone().map(Elektroid)
    }

    /// Runs Elektroid with these arguments. Gives what it writes as its answer, and what it writes about errors. It
    /// is ended if it takes longer than `timeout`, or when `should_stop` becomes true.
    fn run(
        &self,
        args: &[&str],
        timeout: Duration,
        should_stop: &AtomicBool,
    ) -> Result<(String, String), Error> {
        let mut child = Command::new(&self.0)
            .args(args)
            .env("LC_ALL", "C.UTF-8")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // (Its output is read while it runs. Otherwise it would stand still once there is no room for more output.)
        fn read_in_background(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<String> {
            std::thread::spawn(move || {
                let mut bytes = vec![];
                let _ = pipe.map(|mut pipe| pipe.read_to_end(&mut bytes));
                String::from_utf8_lossy(&bytes).into_owned()
            })
        }
        let (output_reader, error_reader) =
            (read_in_background(child.stdout.take()), read_in_background(child.stderr.take()));
        let Some(status) = wait_for_exit(&mut child, timeout, should_stop)? else {
            stop_process(&mut child);
            return Err(if should_stop.load(Ordering::Relaxed) { Error::Stopped } else { Error::NoAnswer });
        };
        let (output, errors) =
            (output_reader.join().unwrap_or_default(), error_reader.join().unwrap_or_default());
        if status.success() { Ok((output, errors)) } else { Err(Error::ElektroidFailed(last_error(&errors))) }
    }

    /// Runs a command that only asks for something, and gives the answer. The user can't stop it.
    fn run_query(&self, args: &[&str]) -> Result<String, Error> {
        self.run(args, ANSWER_TIMEOUT, &AtomicBool::new(false)).map(|(output, _)| output)
    }

    /// Runs a command that changes something on the Digitakt. If the Digitakt refuses, Elektroid may still end as if
    /// all went well, and only write a line that begins with "ERROR:". That counts as an error here.
    fn run_action(&self, args: &[&str], timeout: Duration, should_stop: &AtomicBool) -> Result<(), Error> {
        let (_, errors) = self.run(args, timeout, should_stop)?;
        if errors.lines().any(|line| line.starts_with("ERROR:")) {
            Err(Error::ElektroidFailed(last_error(&errors)))
        } else {
            Ok(())
        }
    }

    /// The number that Elektroid gives the Digitakt II. It is asked for each time, as it can change when another
    /// device is connected.
    fn device_number(&self) -> Result<String, Error> {
        let device_list = self.run_query(&["ld"])?;
        let line = device_list.lines().find(|line| line.contains(DEVICE_NAME)).ok_or(Error::NotConnected)?;
        let number = line.split(':').next().unwrap_or_default().trim();
        if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(Error::NotConnected);
        }
        Ok(number.to_owned())
    }

    /// The names of the files and folders in a folder on the Digitakt.
    fn names_in_folder(&self, folder: &str) -> Result<Vec<String>, Error> {
        let file_list =
            self.run_query(&["elektron:sample:ls", &format!("{}:{folder}", self.device_number()?)])?;
        Ok(file_list.lines().filter_map(name_in_line).collect())
    }

    fn make_folder(&self, folder: &str) -> Result<(), Error> {
        let target = format!("{}:{folder}", self.device_number()?);
        self.run_action(&["elektron:sample:mkdir", &target], ANSWER_TIMEOUT, &AtomicBool::new(false))
    }

    /// Makes a new folder called `name`, with a number if that name is taken, and gives its path on the Digitakt. The
    /// folder has to be new, because a sound that is sent replaces one with the same name.
    fn make_new_folder(&self, name: &str) -> Result<String, Error> {
        // (The Digitakt may take "Kit" and "KIT" for the same name.)
        let is_same_name = |name: &str, other: &str| name.to_lowercase() == other.to_lowercase();
        let find_parent =
            |names: Vec<String>| names.into_iter().find(|name| is_same_name(name, PARENT_FOLDER));
        let parent_name = match find_parent(self.names_in_folder("/")?) {
            Some(existing) => existing,
            None => {
                self.make_folder(&format!("/{PARENT_FOLDER}"))?;
                find_parent(self.names_in_folder("/")?).ok_or(Error::FolderNotNew)?
            }
        };
        let taken_names = self.names_in_folder(&format!("/{parent_name}"))?;
        let wanted_name = Some(name_for_digitakt(name, MAX_NAME_CHARS))
            .filter(|name| !name.is_empty())
            .unwrap_or(PARENT_FOLDER.into());
        let mut free_name = wanted_name.clone();
        let mut number = 1;
        while taken_names.iter().any(|taken| is_same_name(taken, &free_name)) {
            number += 1;
            let suffix = format!(" {number}");
            free_name = name_for_digitakt(&wanted_name, MAX_NAME_CHARS - suffix.len()) + &suffix;
        }
        let folder = format!("/{parent_name}/{free_name}");
        self.make_folder(&folder)?;
        // Checks that the folder is there with exactly that name, and is empty.
        let is_new = self.names_in_folder(&format!("/{parent_name}"))?.contains(&free_name)
            && self.names_in_folder(&folder)?.is_empty();
        if is_new { Ok(folder) } else { Err(Error::FolderNotNew) }
    }

    fn send_sound(
        &self,
        sound_path: &Path,
        channel_mode: ChannelMode,
        wav_file: &Path,
        folder: &str,
        should_stop: &AtomicBool,
    ) -> Result<(), Error> {
        let bytes = export::convert_sound(sound_path, channel_mode, Digitakt2.wav_format())?.bytes;
        std::fs::write(wav_file, &bytes)?;
        let timeout = ANSWER_TIMEOUT + Duration::from_secs(bytes.len() as u64 / SLOWEST_BYTES_PER_SEC);
        let target = format!("{}:{folder}", self.device_number()?);
        self.run_action(&["elektron:sample:ul", &wav_file.to_string_lossy(), &target], timeout, should_stop)
    }
}

impl SamplerConnection for Elektroid {
    fn check_connected(&self) -> Result<(), AnyError> {
        Ok(self.device_number().map(drop)?)
    }

    fn confirmation_text(&self, sound_count: usize) -> String {
        tn!("digitakt_2.about", sound_count)
    }

    fn send_sounds(
        &self,
        collection: &SoundsToSend,
        work_folder: &Path,
        should_stop: &AtomicBool,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<SendResult, AnyError> {
        let SoundsToSend { name, sounds, channel_mode, .. } = collection;
        let work_folder = fsx::Unfinished::in_folder(work_folder)?;
        let folder = self.make_new_folder(name)?;
        let mut send_result =
            SendResult { place: folder.trim_start_matches('/').to_owned(), ..SendResult::default() };
        let mut sent_sounds: Vec<(String, String)> = vec![];
        for (index, (number, path)) in sounds.iter().enumerate() {
            progress(index, sounds.len());
            let name = name_for_digitakt(&export::numbered_name(sounds, *number, path), MAX_NAME_CHARS);
            let file = work_folder.path().join(format!("{name}.wav"));
            let result = if should_stop.load(Ordering::Relaxed) {
                Err(Error::Stopped)
            } else {
                self.send_sound(path, *channel_mode, &file, &folder, should_stop)
            };
            let _ = std::fs::remove_file(&file);
            match result {
                Ok(()) => sent_sounds.push((name, fsx::name_of(path))),
                Err(Error::Stopped) => {
                    send_result.was_stopped = true;
                    break;
                }
                Err(e) => {
                    let is_about_the_sound = matches!(e, Error::Audio(_));
                    send_result.failed.push((fsx::name_of(path), e.to_string()));
                    // (If the Digitakt doesn't answer any more, there is no use in trying to send the rest.)
                    if !is_about_the_sound && let Err(e) = self.names_in_folder(&folder) {
                        let not_tried =
                            sounds[index + 1..].iter().map(|(_, path)| (fsx::name_of(path), e.to_string()));
                        send_result.failed.extend(not_tried);
                        break;
                    }
                }
            }
        }
        send_result.sound_count = sent_sounds.len();
        // Asks the Digitakt which sounds it has. Those that it doesn't list count as failed.
        if !sent_sounds.is_empty() {
            match self.names_in_folder(&folder) {
                Ok(shown_names) => {
                    sent_sounds.retain(|(name, _)| !shown_names.contains(name));
                    send_result.sound_count -= sent_sounds.len();
                    send_result.failed.extend(
                        sent_sounds.into_iter().map(|(_, file_name)| (file_name, t!("digitakt_2.not_shown"))),
                    );
                }
                Err(_) => send_result.failed.push((send_result.place.clone(), t!("digitakt_2.not_checked"))),
            }
        }
        Ok(send_result)
    }
}

/// Waits until the process has ended. None if it took longer than `timeout`, or `should_stop` became true: the
/// process then still runs.
fn wait_for_exit(
    child: &mut Child,
    timeout: Duration,
    should_stop: &AtomicBool,
) -> std::io::Result<Option<ExitStatus>> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if started.elapsed() > timeout || should_stop.load(Ordering::Relaxed) {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Ends the process. It is asked to end first, so that it can finish what it is sending to the Digitakt, and forced
/// to if it doesn't.
fn stop_process(child: &mut Child) {
    // SAFETY: nobody has waited for the end of this process yet, so its number can't have gone to another process.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    if !matches!(wait_for_exit(child, EXIT_TIMEOUT, &AtomicBool::new(false)), Ok(Some(_))) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// The name as the Digitakt can have it: at most `max_chars` characters, all from the character set Windows-1252,
/// with "-" for any others. (If any other character were left in the name, Elektroid would change the whole path, and
/// the sound would go to another folder.)
fn name_for_digitakt(name: &str, max_chars: usize) -> String {
    const EXTRA_CHARS: &str = "€‚ƒ„…†‡ˆ‰Š‹ŒŽ‘’“”•–—˜™š›œžŸ";
    let is_known = |character: char| {
        (' '..='~').contains(&character)
            || ('\u{a0}'..='\u{ff}').contains(&character)
            || EXTRA_CHARS.contains(character)
    };
    let name = export::safe_file_name(&glib::normalize(name, glib::NormalizeMode::DefaultCompose));
    let name: String = name
        .chars()
        .map(|character| if is_known(character) { character } else { '-' })
        .take(max_chars)
        .collect();
    name.trim().trim_end_matches('.').trim_end().to_owned()
}

/// The name in a line of Elektroid's list of files, such as "F   42.41KiB 0a0c69dd Kick 1". The line begins with F
/// for a file and D for a folder.
fn name_in_line(line: &str) -> Option<String> {
    let rest = line.strip_prefix(['F', 'D'])?.trim_start();
    let (_size, rest) = rest.split_once(' ')?;
    let (_code, name) = rest.trim_start().split_once(' ')?;
    Some(name.trim_end().to_owned())
}

/// The message in the last error that Elektroid wrote: "This" from "ERROR:file.c:12:function: Error: This".
fn last_error(errors: &str) -> String {
    let line = errors.lines().rev().find(|line| line.starts_with("ERROR:")).unwrap_or_else(|| errors.trim());
    let text = line.split_once(": ").map_or(line, |(_, text)| text);
    text.trim_start_matches("Error: ").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{self, tests::tone};
    use crate::testutil::TempDir;
    use std::os::unix::fs::PermissionsExt;

    fn ignore_progress(_: usize, _: usize) {}

    /// A script that takes the place of `elektroid-cli` in the tests, with a folder as its Digitakt. Nothing is sent
    /// to a real one. A sound with "Bad", "Pull", "Lose", "Quiet" or "Slow" in its name fails, each in its own way.
    const FAKE_ELEKTROID: &str = r#"#!/bin/sh
D="$(dirname "$0")/device"
path() { echo "$D/${1#*:}"; }
case "$1" in
ld) echo "0: id: SYSTEM_ID; name: computer"
    if [ -e "$D" ]; then echo "3: id: hw:3,0,0; name: hw:3,0,0: Elektron Digitakt II MIDI 1"; fi;;
elektron:sample:ls) [ -d "$(path "$2")" ] || { echo "ERROR:cli.c:1:main: Error: Not a directory" >&2; exit 1; }
    for f in "$(path "$2")"/*; do [ -e "$f" ] || continue
    if [ -d "$f" ]; then echo "D         0B 00000000 ${f##*/}"; else echo "F   42.41KiB 0a0c69dd ${f##*/}"; fi; done;;
elektron:sample:mkdir) mkdir -p "$(path "$2")";;
elektron:sample:ul) case "$2" in
    *Bad*) echo "ERROR:cli.c:1:main: Error: No room" >&2; exit 1;;
    *Pull*) mv "$D" "$D.gone"; echo "ERROR:cli.c:1:main: Error: Broken pipe" >&2; exit 1;;
    *Lose*) exit 0;;
    *Quiet*) echo "ERROR:e.c:1:up: Unexpected status" >&2; exit 0;;
    *Slow*) : > "$D.slow"; exec sleep 30;; esac
    cp "$2" "$(path "$3")/$(basename "$2" .wav)";;
*) exit 1;;
esac
"#;

    fn fake_elektroid(temp_dir: &TempDir) -> Elektroid {
        let program = temp_dir.path().join("elektroid-cli");
        std::fs::write(&program, FAKE_ELEKTROID).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(temp_dir.path().join("device/factory")).unwrap();
        Elektroid(program)
    }

    fn write_sounds(temp_dir: &TempDir, names: &[&str]) -> Vec<(i64, PathBuf)> {
        let write_sound = |(number, name): (usize, &&str)| {
            let file = temp_dir.path().join(format!("{name}.wav"));
            std::fs::write(&file, audio::to_wav_16(&tone(48000, 1, 0.05, 60.0))).unwrap();
            (number as i64 + 1, file)
        };
        names.iter().enumerate().map(write_sound).collect()
    }

    fn kit_of(name: &str, sounds: &[(i64, PathBuf)]) -> SoundsToSend {
        let (name, kind) = (name.to_owned(), crate::library::CollectionKind::Kit);
        SoundsToSend {
            name,
            kind,
            sounds: sounds.to_vec(),
            channel_mode: ChannelMode::AsTheyAre,
            library_path: PathBuf::new(),
        }
    }

    fn send_to_fake(
        elektroid: &Elektroid,
        temp_dir: &TempDir,
        sounds: &[(i64, PathBuf)],
        name: &str,
    ) -> Result<SendResult, AnyError> {
        let work_folder = temp_dir.path().join("work");
        let sent = elektroid.send_sounds(
            &kit_of(name, sounds),
            &work_folder,
            &AtomicBool::new(false),
            &mut ignore_progress,
        );
        assert_eq!(std::fs::read_dir(&work_folder).unwrap().count(), 0, "nothing is left over");
        sent
    }

    /// The names of all files in a folder on the fake Digitakt.
    fn names_on_fake(temp_dir: &TempDir, folder: &str) -> Vec<String> {
        let entries = std::fs::read_dir(temp_dir.path().join("device").join(folder)).unwrap().flatten();
        let mut names: Vec<String> = entries.map(|entry| fsx::name_of(&entry.path())).collect();
        names.sort();
        names
    }

    #[test]
    fn a_kit_goes_into_a_new_folder_each_time() {
        let temp_dir = TempDir::new("digitakt");
        let elektroid = fake_elektroid(&temp_dir);
        assert_eq!(elektroid.device_number().unwrap(), "3");
        let sounds = write_sounds(&temp_dir, &["Kick", "Snare 2"]);
        let sent = send_to_fake(&elektroid, &temp_dir, &sounds, "My Kit").unwrap();
        assert_eq!(
            sent,
            SendResult { place: "Digistiph/My Kit".into(), sound_count: 2, ..SendResult::default() }
        );
        assert_eq!(names_on_fake(&temp_dir, "Digistiph/My Kit"), ["01 Kick", "02 Snare 2"]);
        assert_eq!(
            send_to_fake(&elektroid, &temp_dir, &sounds, "my kit").unwrap().place,
            "Digistiph/my kit 2"
        );
    }

    #[test]
    fn nothing_there_is_replaced() {
        let temp_dir = TempDir::new("digitakt-same");
        let elektroid = fake_elektroid(&temp_dir);
        let sounds = write_sounds(&temp_dir, &["Kick"]);
        // The user already has a folder with the same name in capital letters.
        std::fs::create_dir_all(temp_dir.path().join("device/DIGISTIPH/My Kit")).unwrap();
        std::fs::write(temp_dir.path().join("device/DIGISTIPH/My Kit/01 Kick"), "mine").unwrap();
        assert_eq!(
            send_to_fake(&elektroid, &temp_dir, &sounds, "My Kit").unwrap().place,
            "DIGISTIPH/My Kit 2"
        );
        // Names that the Digitakt can't have, and one that is too long. Each is sent twice, and gets two folders.
        let long_name = "A very long name of a kit that goes on";
        for name in ["キック", "Trap ♥", long_name] {
            let folders = [(); 2].map(|()| send_to_fake(&elektroid, &temp_dir, &sounds, name).unwrap().place);
            assert_ne!(folders[0], folders[1]);
            for folder in &folders {
                assert!(
                    folder.trim_start_matches("DIGISTIPH/").chars().count() <= MAX_NAME_CHARS,
                    "{folder}"
                );
            }
        }
        // Here Elektroid says that it made the folder, but didn't. Then nothing is sent.
        let script = std::fs::read_to_string(&elektroid.0).unwrap();
        let changed_script = script.replace(r#"mkdir) mkdir -p "$(path "$2")""#, "mkdir) true");
        assert_ne!(script, changed_script);
        std::fs::write(&elektroid.0, changed_script).unwrap();
        let e = send_to_fake(&elektroid, &temp_dir, &sounds, "New").unwrap_err();
        assert!(matches!(e.downcast_ref(), Some(Error::FolderNotNew)));
        assert_eq!(std::fs::read(temp_dir.path().join("device/DIGISTIPH/My Kit/01 Kick")).unwrap(), b"mine");
    }

    #[test]
    fn names_for_the_digitakt() {
        assert_eq!(name_for_digitakt("01 Café – ½ på", 32), "01 Café – ½ på");
        // Here the accent is a character of its own. The result is the same.
        assert_eq!(name_for_digitakt("Cafe\u{301}", 32), "Café");
        assert_eq!(name_for_digitakt("01 日本 a/b:c", 32), "01 -- a-b-c");
        assert_eq!(name_for_digitakt("One two", 4), "One");
    }

    #[test]
    fn what_goes_wrong_is_told() {
        let temp_dir = TempDir::new("digitakt-wrong");
        let elektroid = fake_elektroid(&temp_dir);
        let sent = send_to_fake(
            &elektroid,
            &temp_dir,
            &write_sounds(&temp_dir, &["Kick", "Bad", "Quiet", "Snare"]),
            "A",
        )
        .unwrap();
        let failed =
            vec![("Bad.wav".into(), "No room".into()), ("Quiet.wav".into(), "Unexpected status".into())];
        assert_eq!((sent.sound_count, sent.failed), (2, failed));
        // Elektroid said that all went well, but the sound isn't on the Digitakt.
        let sent =
            send_to_fake(&elektroid, &temp_dir, &write_sounds(&temp_dir, &["Kick", "Lose"]), "B").unwrap();
        assert_eq!(
            (sent.sound_count, sent.failed),
            (1, vec![("Lose.wav".into(), t!("digitakt_2.not_shown"))])
        );
        // A sound file that can't be read.
        let missing_sound = [(1, temp_dir.path().join("gone.wav"))];
        assert_eq!(send_to_fake(&elektroid, &temp_dir, &missing_sound, "C").unwrap().failed.len(), 1);
        // The cable is pulled out: the remaining sounds aren't tried. The one that was sent still counts.
        let sent =
            send_to_fake(&elektroid, &temp_dir, &write_sounds(&temp_dir, &["Kick", "Pull", "Snare"]), "D")
                .unwrap();
        assert_eq!((sent.sound_count, sent.failed.len()), (1, 3));
        assert_eq!(sent.failed[2].1, t!("digitakt_2.not_checked"));
        let e = send_to_fake(&elektroid, &temp_dir, &write_sounds(&temp_dir, &["Kick"]), "E").unwrap_err();
        assert!(matches!(e.downcast_ref(), Some(Error::NotConnected)));
    }

    #[test]
    fn a_sound_being_sent_can_be_stopped() {
        let temp_dir = TempDir::new("digitakt-stop");
        let elektroid = fake_elektroid(&temp_dir);
        let (sounds, should_stop, started) =
            (write_sounds(&temp_dir, &["Kick", "Slow", "Snare"]), AtomicBool::new(false), Instant::now());
        let sent = std::thread::scope(|scope| {
            scope.spawn(|| {
                // (Waits until the second sound is being sent.)
                while !temp_dir.path().join("device.slow").exists()
                    && started.elapsed() < Duration::from_secs(20)
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                should_stop.store(true, Ordering::Relaxed);
            });
            elektroid
                .send_sounds(
                    &kit_of("Kit", &sounds),
                    &temp_dir.path().join("work"),
                    &should_stop,
                    &mut ignore_progress,
                )
                .unwrap()
        });
        assert!(sent.was_stopped && sent.sound_count == 1 && sent.failed.is_empty(), "{sent:?}");
        assert!(started.elapsed() < Duration::from_secs(20));
        // It is also ended when it takes too long.
        let slow_upload = ["elektron:sample:ul", "Slow", "3:/"];
        let result = elektroid.run(&slow_upload, Duration::from_millis(100), &AtomicBool::new(false));
        assert!(matches!(result, Err(Error::NoAnswer)));
    }

    #[test]
    fn elektroids_lines_are_understood() {
        assert_eq!(name_in_line("F   42.41KiB 0a0c69dd 01 Kick One 02").unwrap(), "01 Kick One 02");
        assert_eq!(name_in_line("D         0B 00000000 1-Drum hits").unwrap(), "1-Drum hits");
        assert_eq!(name_in_line("something else"), None);
        assert_eq!(
            last_error("x\nERROR:elektroid-cli.c:1335:main: Error: Not a directory\n"),
            "Not a directory"
        );
    }
}
