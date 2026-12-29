//! The Elektron Digitakt II. It takes plain folders of WAV files. A kit's or pack's sounds are sent to it with `elektroid-cli` from Elektroid. They go into a new folder
//! there: nothing on the Digitakt is replaced, moved or deleted.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::audio::ChannelMode;
use crate::{export, fsx};

use super::{Device, Fault, SamplerConnection, SendResult, WavFormat};

pub struct Digitakt2;

impl Device for Digitakt2 {
    fn saved_name(&self) -> &'static str {
        "digitakt-2"
    }

    fn name(&self) -> String {
        t!("digitakt_2.name")
    }

    /// Its own (its manual, OS 1.17).
    fn wav_format(&self) -> WavFormat {
        WavFormat { rate: 48000, bits: 16 }
    }

    /// (Its manual too.)
    fn max_sounds(&self) -> Option<usize> {
        Some(1016)
    }

    fn connection(&self) -> Option<Box<dyn SamplerConnection>> {
        Some(Box::new(Elektroid::find_installed()?))
    }
}

/// The folder on the Digitakt that all others are made in.
const PARENT_FOLDER: &str = "Digistiph";
/// What the Digitakt II calls itself.
const DEVICE_NAME: &str = "Digitakt II";
/// The longest name it has, as Elektroid knows it.
const MAX_NAME_CHARS: usize = 32;
/// An answer takes no longer than this, unless a sound is sent.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
/// The slowest that a sound is sent, in bytes a second. (Some 60 KB is usual.)
const SLOWEST_BYTES_PER_SEC: u64 = 10_000;
/// How long Elektroid gets to end by itself.
const EXIT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{}", t!("digitakt_2.not_there"))]
    NotConnected,
    #[error("{}", t!("digitakt_2.no_answer"))]
    NoAnswer,
    /// The new folder isn't there, or isn't empty: sending could replace something.
    #[error("{}", t!("digitakt_2.no_folder"))]
    FolderNotNew,
    #[error("{}", t!("window.stopping"))]
    Stopped,
    /// What Elektroid says.
    #[error("{0}")]
    ElektroidFailed(String),
    #[error(transparent)]
    Audio(#[from] crate::audio::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Elektroid's program for the command line.
struct Elektroid(PathBuf);

impl Elektroid {
    /// None: it isn't installed. (Looked for once.)
    fn find_installed() -> Option<Elektroid> {
        static PROGRAM: OnceLock<Option<PathBuf>> = OnceLock::new();
        PROGRAM.get_or_init(|| glib::find_program_in_path("elektroid-cli")).clone().map(Elektroid)
    }

    /// What it answers, and what it says of errors. It is ended if it takes longer than `most`, or at `stop`.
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
        // (Read all the while: it would wait if nobody did.)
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

    /// A question, that nothing stops.
    fn run_query(&self, args: &[&str]) -> Result<String, Error> {
        self.run(args, ANSWER_TIMEOUT, &AtomicBool::new(false)).map(|(output, _)| output)
    }

    /// Something to do. Elektroid can end well though the Digitakt said no: then it only tells.
    fn run_action(&self, args: &[&str], timeout: Duration, should_stop: &AtomicBool) -> Result<(), Error> {
        let (_, errors) = self.run(args, timeout, should_stop)?;
        if errors.lines().any(|line| line.starts_with("ERROR:")) {
            Err(Error::ElektroidFailed(last_error(&errors)))
        } else {
            Ok(())
        }
    }

    /// The number that Elektroid has for the Digitakt II now. It can change when something is connected.
    fn device_number(&self) -> Result<String, Error> {
        let device_list = self.run_query(&["ld"])?;
        let line = device_list.lines().find(|line| line.contains(DEVICE_NAME)).ok_or(Error::NotConnected)?;
        let number = line.split(':').next().unwrap_or_default().trim();
        if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(Error::NotConnected);
        }
        Ok(number.to_owned())
    }

    /// The names in a folder of samples.
    fn names_in_folder(&self, folder: &str) -> Result<Vec<String>, Error> {
        let file_list =
            self.run_query(&["elektron:sample:ls", &format!("{}:{folder}", self.device_number()?)])?;
        Ok(file_list.lines().filter_map(name_in_line).collect())
    }

    fn make_folder(&self, folder: &str) -> Result<(), Error> {
        let target = format!("{}:{folder}", self.device_number()?);
        self.run_action(&["elektron:sample:mkdir", &target], ANSWER_TIMEOUT, &AtomicBool::new(false))
    }

    /// Makes a folder called `name`, or that with a number if there is one already; gives where it is. An upload
    /// replaces what has the same name, so the folder has to be new.
    fn make_new_folder(&self, name: &str) -> Result<String, Error> {
        // (The Digitakt may not tell big letters from small ones.)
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
        let wanted_name = Some(digitakt_name(name, MAX_NAME_CHARS))
            .filter(|name| !name.is_empty())
            .unwrap_or(PARENT_FOLDER.into());
        let mut free_name = wanted_name.clone();
        let mut number = 1;
        while taken_names.iter().any(|taken| is_same_name(taken, &free_name)) {
            number += 1;
            let suffix = format!(" {number}");
            free_name = digitakt_name(&wanted_name, MAX_NAME_CHARS - suffix.len()) + &suffix;
        }
        let folder = format!("/{parent_name}/{free_name}");
        self.make_folder(&folder)?;
        // Is it there under just that name, and empty?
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
    fn check_connected(&self) -> Result<(), Fault> {
        Ok(self.device_number().map(drop)?)
    }

    fn confirmation_text(&self, sound_count: usize) -> String {
        tn!("digitakt_2.about", sound_count)
    }

    /// (The folder is called `name`, or that with a number if there is one already.)
    fn send_sounds(
        &self,
        sounds: &[(i64, PathBuf)],
        name: &str,
        channel_mode: ChannelMode,
        work_folder: &Path,
        should_stop: &AtomicBool,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<SendResult, Fault> {
        let work_folder = fsx::Unfinished::in_folder(work_folder)?;
        let folder = self.make_new_folder(name)?;
        let mut sent =
            SendResult { folder: folder.trim_start_matches('/').to_owned(), ..SendResult::default() };
        let mut sent_sounds: Vec<(String, String)> = vec![];
        for (index, (number, path)) in sounds.iter().enumerate() {
            progress(index, sounds.len());
            let name = digitakt_name(&export::numbered_name(sounds, *number, path), MAX_NAME_CHARS);
            let file = work_folder.path().join(format!("{name}.wav"));
            let result = if should_stop.load(Ordering::Relaxed) {
                Err(Error::Stopped)
            } else {
                self.send_sound(path, channel_mode, &file, &folder, should_stop)
            };
            let _ = std::fs::remove_file(&file);
            match result {
                Ok(()) => sent_sounds.push((name, fsx::name_of(path))),
                Err(Error::Stopped) => {
                    sent.was_stopped = true;
                    break;
                }
                Err(e) => {
                    let is_about_the_sound = matches!(e, Error::Audio(_));
                    sent.failed.push((fsx::name_of(path), e.to_string()));
                    // (Without a Digitakt that answers there is no use in trying the others.)
                    if !is_about_the_sound && let Err(e) = self.names_in_folder(&folder) {
                        let not_tried =
                            sounds[index + 1..].iter().map(|(_, path)| (fsx::name_of(path), e.to_string()));
                        sent.failed.extend(not_tried);
                        break;
                    }
                }
            }
        }
        sent.sound_count = sent_sounds.len();
        // What the Digitakt itself says is there.
        if !sent_sounds.is_empty() {
            match self.names_in_folder(&folder) {
                Ok(shown_names) => {
                    sent_sounds.retain(|(name, _)| !shown_names.contains(name));
                    sent.sound_count -= sent_sounds.len();
                    sent.failed.extend(
                        sent_sounds.into_iter().map(|(_, file_name)| (file_name, t!("digitakt_2.not_shown"))),
                    );
                }
                Err(_) => sent.failed.push((sent.folder.clone(), t!("digitakt_2.not_checked"))),
            }
        }
        Ok(sent)
    }
}

/// None: it took longer than `most`, or was stopped.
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

/// Lets it end what it says to the Digitakt first.
fn stop_process(child: &mut Child) {
    // SAFETY: the child hasn't been waited for to its end, so the number is still its own.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    if !matches!(wait_for_exit(child, EXIT_TIMEOUT, &AtomicBool::new(false)), Ok(Some(_))) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// `name` as the Digitakt can have it: only characters of Windows-1252, and at most `most` of them. (Elektroid
/// changes the whole path for one that isn't, and then it leads to another folder.)
fn digitakt_name(name: &str, max_chars: usize) -> String {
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

/// The name in a line such as "F   42.41KiB 0a0c69dd Kick 1".
fn name_in_line(line: &str) -> Option<String> {
    let rest = line.strip_prefix(['F', 'D'])?.trim_start();
    let (_size, rest) = rest.split_once(' ')?;
    let (_code, name) = rest.trim_start().split_once(' ')?;
    Some(name.trim_end().to_owned())
}

/// The last thing that went wrong: "ERROR:file.c:12:function: Error: This" is "This".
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

    /// A stand-in for Elektroid, whose Digitakt is a folder. It never sends to a real one.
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

    fn send_to_fake(
        elektroid: &Elektroid,
        temp_dir: &TempDir,
        sounds: &[(i64, PathBuf)],
        name: &str,
    ) -> Result<SendResult, Fault> {
        let work_folder = temp_dir.path().join("work");
        let sent = elektroid.send_sounds(
            sounds,
            name,
            ChannelMode::AsTheyAre,
            &work_folder,
            &AtomicBool::new(false),
            &mut ignore_progress,
        );
        assert_eq!(std::fs::read_dir(&work_folder).unwrap().count(), 0, "nothing is left over");
        sent
    }

    /// All files on the stand-in's Digitakt.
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
            SendResult { folder: "Digistiph/My Kit".into(), sound_count: 2, ..SendResult::default() }
        );
        assert_eq!(names_on_fake(&temp_dir, "Digistiph/My Kit"), ["01 Kick", "02 Snare 2"]);
        assert_eq!(
            send_to_fake(&elektroid, &temp_dir, &sounds, "my kit").unwrap().folder,
            "Digistiph/my kit 2"
        );
    }

    #[test]
    fn nothing_there_is_replaced() {
        let temp_dir = TempDir::new("digitakt-same");
        let elektroid = fake_elektroid(&temp_dir);
        let sounds = write_sounds(&temp_dir, &["Kick"]);
        // The user's own folder, in other letters.
        std::fs::create_dir_all(temp_dir.path().join("device/DIGISTIPH/My Kit")).unwrap();
        std::fs::write(temp_dir.path().join("device/DIGISTIPH/My Kit/01 Kick"), "mine").unwrap();
        assert_eq!(
            send_to_fake(&elektroid, &temp_dir, &sounds, "My Kit").unwrap().folder,
            "DIGISTIPH/My Kit 2"
        );
        // Names that the Digitakt can't have, and long ones, twice.
        let long_name = "A very long name of a kit that goes on";
        for name in ["キック", "Trap ♥", long_name] {
            let folders =
                [(); 2].map(|()| send_to_fake(&elektroid, &temp_dir, &sounds, name).unwrap().folder);
            assert_ne!(folders[0], folders[1]);
            for folder in &folders {
                assert!(
                    folder.trim_start_matches("DIGISTIPH/").chars().count() <= MAX_NAME_CHARS,
                    "{folder}"
                );
            }
        }
        // It gives another name than asked for, one that is there: nothing is sent.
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
        assert_eq!(digitakt_name("01 Café – ½ på", 32), "01 Café – ½ på");
        // The same, with the accent on its own.
        assert_eq!(digitakt_name("Cafe\u{301}", 32), "Café");
        assert_eq!(digitakt_name("01 日本 a/b:c", 32), "01 -- a-b-c");
        assert_eq!(digitakt_name("One two", 4), "One");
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
        // It said that all is well, but the sound isn't there.
        let sent =
            send_to_fake(&elektroid, &temp_dir, &write_sounds(&temp_dir, &["Kick", "Lose"]), "B").unwrap();
        assert_eq!(
            (sent.sound_count, sent.failed),
            (1, vec![("Lose.wav".into(), t!("digitakt_2.not_shown"))])
        );
        // One that can't be read.
        let missing_sound = [(1, temp_dir.path().join("gone.wav"))];
        assert_eq!(send_to_fake(&elektroid, &temp_dir, &missing_sound, "C").unwrap().failed.len(), 1);
        // The cable comes out: the rest isn't tried. What was sent is still told.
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
                // (Until the second is on its way.)
                while !temp_dir.path().join("device.slow").exists()
                    && started.elapsed() < Duration::from_secs(20)
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                should_stop.store(true, Ordering::Relaxed);
            });
            elektroid
                .send_sounds(
                    &sounds,
                    "Kit",
                    ChannelMode::AsTheyAre,
                    &temp_dir.path().join("work"),
                    &should_stop,
                    &mut ignore_progress,
                )
                .unwrap()
        });
        assert!(sent.was_stopped && sent.sound_count == 1 && sent.failed.is_empty(), "{sent:?}");
        assert!(started.elapsed() < Duration::from_secs(20));
        // Or by the time.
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
