//! The Elektron Digitakt II. It takes plain folders of WAV files. A kit's or pack's sounds are sent to it with `elektroid-cli` from Elektroid. They go into a new folder
//! there: nothing on the Digitakt is replaced, moved or deleted.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::audio::Channels;
use crate::{export, fsx};

use super::{Device, Fault, Format, Link, Sent};

pub struct Digitakt2;

impl Device for Digitakt2 {
    fn key(&self) -> &'static str {
        "digitakt-2"
    }

    fn name(&self) -> String {
        t!("digitakt_2.name")
    }

    /// Its own (its manual, OS 1.17).
    fn format(&self) -> Format {
        Format { rate: 48000, bits: 16 }
    }

    /// (Its manual too.)
    fn most(&self) -> Option<usize> {
        Some(1016)
    }

    fn link(&self) -> Option<Box<dyn Link>> {
        Some(Box::new(Elektroid::find()?))
    }
}

/// The folder on the Digitakt that all others are made in.
const PARENT: &str = "Digistiph";
/// What the Digitakt II calls itself.
const NAME: &str = "Digitakt II";
/// The longest name it has, as Elektroid knows it.
const LONGEST_NAME: usize = 32;
/// An answer takes no longer than this, unless a sound is sent.
const ANSWER: Duration = Duration::from_secs(20);
/// The slowest that a sound is sent, in bytes a second. (Some 60 KB is usual.)
const SLOWEST: u64 = 10_000;
/// How long Elektroid gets to end by itself.
const ENDING: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{}", t!("digitakt_2.not_there"))]
    NotThere,
    #[error("{}", t!("digitakt_2.no_answer"))]
    NoAnswer,
    /// The new folder isn't there, or isn't empty: sending could replace something.
    #[error("{}", t!("digitakt_2.no_folder"))]
    NoFolder,
    #[error("{}", t!("window.stopping"))]
    Stopped,
    /// What Elektroid says.
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Sound(#[from] crate::audio::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Elektroid's program for the command line.
struct Elektroid(PathBuf);

impl Elektroid {
    /// None: it isn't installed. (Looked for once.)
    fn find() -> Option<Elektroid> {
        static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
        FOUND.get_or_init(|| glib::find_program_in_path("elektroid-cli")).clone().map(Elektroid)
    }

    /// What it answers, and what it says of errors. It is ended if it takes longer than `most`, or at `stop`.
    fn run(&self, args: &[&str], most: Duration, stop: &AtomicBool) -> Result<(String, String), Error> {
        let mut child = Command::new(&self.0)
            .args(args)
            .env("LC_ALL", "C.UTF-8")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // (Read all the while: it would wait if nobody did.)
        fn all(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<String> {
            std::thread::spawn(move || {
                let mut bytes = vec![];
                let _ = pipe.map(|mut p| p.read_to_end(&mut bytes));
                String::from_utf8_lossy(&bytes).into_owned()
            })
        }
        let (out, err) = (all(child.stdout.take()), all(child.stderr.take()));
        let Some(status) = wait(&mut child, most, stop)? else {
            end(&mut child);
            return Err(if stop.load(Ordering::Relaxed) { Error::Stopped } else { Error::NoAnswer });
        };
        let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
        if status.success() { Ok((out, err)) } else { Err(Error::Refused(reason(&err))) }
    }

    /// A question, that nothing stops.
    fn ask(&self, args: &[&str]) -> Result<String, Error> {
        self.run(args, ANSWER, &AtomicBool::new(false)).map(|(out, _)| out)
    }

    /// Something to do. Elektroid can end well though the Digitakt said no: then it only tells.
    fn act(&self, args: &[&str], most: Duration, stop: &AtomicBool) -> Result<(), Error> {
        let (_, err) = self.run(args, most, stop)?;
        if err.lines().any(|l| l.starts_with("ERROR:")) { Err(Error::Refused(reason(&err))) } else { Ok(()) }
    }

    /// The number that Elektroid has for the Digitakt II now. It can change when something is connected.
    fn digitakt(&self) -> Result<String, Error> {
        let list = self.ask(&["ld"])?;
        let line = list.lines().find(|l| l.contains(NAME)).ok_or(Error::NotThere)?;
        let number = line.split(':').next().unwrap_or_default().trim();
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::NotThere);
        }
        Ok(number.to_owned())
    }

    /// The names in a folder of samples.
    fn names(&self, folder: &str) -> Result<Vec<String>, Error> {
        let list = self.ask(&["elektron:sample:ls", &format!("{}:{folder}", self.digitakt()?)])?;
        Ok(list.lines().filter_map(name_in).collect())
    }

    fn make_folder(&self, folder: &str) -> Result<(), Error> {
        let to = format!("{}:{folder}", self.digitakt()?);
        self.act(&["elektron:sample:mkdir", &to], ANSWER, &AtomicBool::new(false))
    }

    /// Makes a folder called `name`, or that with a number if there is one already; gives where it is. An upload
    /// replaces what has the same name, so the folder has to be new.
    fn new_folder(&self, name: &str) -> Result<String, Error> {
        // (The Digitakt may not tell big letters from small ones.)
        let is_same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
        let parent = |names: Vec<String>| names.into_iter().find(|n| is_same(n, PARENT));
        let parent = match parent(self.names("/")?) {
            Some(there) => there,
            None => {
                self.make_folder(&format!("/{PARENT}"))?;
                parent(self.names("/")?).ok_or(Error::NoFolder)?
            }
        };
        let there = self.names(&format!("/{parent}"))?;
        let name = Some(for_device(name, LONGEST_NAME)).filter(|n| !n.is_empty()).unwrap_or(PARENT.into());
        let mut free = name.clone();
        let mut n = 1;
        while there.iter().any(|t| is_same(t, &free)) {
            n += 1;
            let number = format!(" {n}");
            free = for_device(&name, LONGEST_NAME - number.len()) + &number;
        }
        let folder = format!("/{parent}/{free}");
        self.make_folder(&folder)?;
        // Is it there under just that name, and empty?
        let is_new = self.names(&format!("/{parent}"))?.contains(&free) && self.names(&folder)?.is_empty();
        if is_new { Ok(folder) } else { Err(Error::NoFolder) }
    }

    fn send_one(
        &self,
        sound: &Path,
        channels: Channels,
        file: &Path,
        folder: &str,
        stop: &AtomicBool,
    ) -> Result<(), Error> {
        let bytes = export::convert(sound, channels, Digitakt2.format())?.bytes;
        std::fs::write(file, &bytes)?;
        let most = ANSWER + Duration::from_secs(bytes.len() as u64 / SLOWEST);
        let to = format!("{}:{folder}", self.digitakt()?);
        self.act(&["elektron:sample:ul", &file.to_string_lossy(), &to], most, stop)
    }
}

impl Link for Elektroid {
    fn check(&self) -> Result<(), Fault> {
        Ok(self.digitakt().map(drop)?)
    }

    fn about(&self, count: usize) -> String {
        tn!("digitakt_2.about", count)
    }

    /// (The folder is called `name`, or that with a number if there is one already.)
    fn send(
        &self,
        sounds: &[(i64, PathBuf)],
        name: &str,
        channels: Channels,
        work: &Path,
        stop: &AtomicBool,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<Sent, Fault> {
        let work = fsx::Unfinished::in_folder(work)?;
        let folder = self.new_folder(name)?;
        let mut sent = Sent { folder: folder.trim_start_matches('/').to_owned(), ..Sent::default() };
        let mut names: Vec<(String, String)> = vec![];
        for (at, (nr, path)) in sounds.iter().enumerate() {
            progress(at, sounds.len());
            let name = for_device(&export::numbered(sounds, *nr, path), LONGEST_NAME);
            let file = work.path().join(format!("{name}.wav"));
            let result = if stop.load(Ordering::Relaxed) {
                Err(Error::Stopped)
            } else {
                self.send_one(path, channels, &file, &folder, stop)
            };
            let _ = std::fs::remove_file(&file);
            match result {
                Ok(()) => names.push((name, fsx::name_of(path))),
                Err(Error::Stopped) => {
                    sent.was_stopped = true;
                    break;
                }
                Err(e) => {
                    let is_about_the_sound = matches!(e, Error::Sound(_));
                    sent.failed.push((fsx::name_of(path), e.to_string()));
                    // (Without a Digitakt that answers there is no use in trying the others.)
                    if !is_about_the_sound && let Err(e) = self.names(&folder) {
                        let left = sounds[at + 1..].iter().map(|(_, p)| (fsx::name_of(p), e.to_string()));
                        sent.failed.extend(left);
                        break;
                    }
                }
            }
        }
        sent.sounds = names.len();
        // What the Digitakt itself says is there.
        if !names.is_empty() {
            match self.names(&folder) {
                Ok(there) => {
                    names.retain(|(name, _)| !there.contains(name));
                    sent.sounds -= names.len();
                    sent.failed
                        .extend(names.into_iter().map(|(_, sound)| (sound, t!("digitakt_2.not_shown"))));
                }
                Err(_) => sent.failed.push((sent.folder.clone(), t!("digitakt_2.not_checked"))),
            }
        }
        Ok(sent)
    }
}

/// None: it took longer than `most`, or was stopped.
fn wait(child: &mut Child, most: Duration, stop: &AtomicBool) -> std::io::Result<Option<ExitStatus>> {
    let begun = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if begun.elapsed() > most || stop.load(Ordering::Relaxed) {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Lets it end what it says to the Digitakt first.
fn end(child: &mut Child) {
    // SAFETY: the child hasn't been waited for to its end, so the number is still its own.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    if !matches!(wait(child, ENDING, &AtomicBool::new(false)), Ok(Some(_))) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// `name` as the Digitakt can have it: only characters of Windows-1252, and at most `most` of them. (Elektroid
/// changes the whole path for one that isn't, and then it leads to another folder.)
fn for_device(name: &str, most: usize) -> String {
    const MORE: &str = "€‚ƒ„…†‡ˆ‰Š‹ŒŽ‘’“”•–—˜™š›œžŸ";
    let is_known =
        |c: char| (' '..='~').contains(&c) || ('\u{a0}'..='\u{ff}').contains(&c) || MORE.contains(c);
    let name = export::safe(&glib::normalize(name, glib::NormalizeMode::DefaultCompose));
    let name: String = name.chars().map(|c| if is_known(c) { c } else { '-' }).take(most).collect();
    name.trim().trim_end_matches('.').trim_end().to_owned()
}

/// The name in a line such as "F   42.41KiB 0a0c69dd Kick 1".
fn name_in(line: &str) -> Option<String> {
    let rest = line.strip_prefix(['F', 'D'])?.trim_start();
    let (_size, rest) = rest.split_once(' ')?;
    let (_code, name) = rest.trim_start().split_once(' ')?;
    Some(name.trim_end().to_owned())
}

/// The last thing that went wrong: "ERROR:file.c:12:function: Error: This" is "This".
fn reason(err: &str) -> String {
    let line = err.lines().rev().find(|l| l.starts_with("ERROR:")).unwrap_or_else(|| err.trim());
    let text = line.split_once(": ").map_or(line, |(_, text)| text);
    text.trim_start_matches("Error: ").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{self, tests::tone};
    use crate::testutil::TempDir;
    use std::os::unix::fs::PermissionsExt;

    fn none(_: usize, _: usize) {}

    /// A stand-in for Elektroid, whose Digitakt is a folder. It never sends to a real one.
    const STAND_IN: &str = r#"#!/bin/sh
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

    fn setup(d: &TempDir) -> Elektroid {
        let program = d.path().join("elektroid-cli");
        std::fs::write(&program, STAND_IN).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(d.path().join("device/factory")).unwrap();
        Elektroid(program)
    }

    fn sounds(d: &TempDir, names: &[&str]) -> Vec<(i64, PathBuf)> {
        let write = |(nr, name): (usize, &&str)| {
            let file = d.path().join(format!("{name}.wav"));
            std::fs::write(&file, audio::wav_16(&tone(48000, 1, 0.05, 60.0))).unwrap();
            (nr as i64 + 1, file)
        };
        names.iter().enumerate().map(write).collect()
    }

    fn send(e: &Elektroid, d: &TempDir, sounds: &[(i64, PathBuf)], name: &str) -> Result<Sent, Fault> {
        let work = d.path().join("work");
        let sent = e.send(sounds, name, Channels::AsTheyAre, &work, &AtomicBool::new(false), &mut none);
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0, "nothing is left over");
        sent
    }

    /// All files on the stand-in's Digitakt.
    fn there(d: &TempDir, folder: &str) -> Vec<String> {
        let entries = std::fs::read_dir(d.path().join("device").join(folder)).unwrap().flatten();
        let mut names: Vec<String> = entries.map(|e| fsx::name_of(&e.path())).collect();
        names.sort();
        names
    }

    #[test]
    fn a_kit_goes_into_a_new_folder_each_time() {
        let d = TempDir::new("digitakt");
        let e = setup(&d);
        assert_eq!(e.digitakt().unwrap(), "3");
        let all = sounds(&d, &["Kick", "Snare 2"]);
        let sent = send(&e, &d, &all, "My Kit").unwrap();
        assert_eq!(sent, Sent { folder: "Digistiph/My Kit".into(), sounds: 2, ..Sent::default() });
        assert_eq!(there(&d, "Digistiph/My Kit"), ["01 Kick", "02 Snare 2"]);
        assert_eq!(send(&e, &d, &all, "my kit").unwrap().folder, "Digistiph/my kit 2");
    }

    #[test]
    fn nothing_there_is_replaced() {
        let d = TempDir::new("digitakt-same");
        let e = setup(&d);
        let all = sounds(&d, &["Kick"]);
        // The user's own folder, in other letters.
        std::fs::create_dir_all(d.path().join("device/DIGISTIPH/My Kit")).unwrap();
        std::fs::write(d.path().join("device/DIGISTIPH/My Kit/01 Kick"), "mine").unwrap();
        assert_eq!(send(&e, &d, &all, "My Kit").unwrap().folder, "DIGISTIPH/My Kit 2");
        // Names that the Digitakt can't have, and long ones, twice.
        let long = "A very long name of a kit that goes on";
        for name in ["キック", "Trap ♥", long] {
            let folders = [(); 2].map(|()| send(&e, &d, &all, name).unwrap().folder);
            assert_ne!(folders[0], folders[1]);
            for f in &folders {
                assert!(f.trim_start_matches("DIGISTIPH/").chars().count() <= LONGEST_NAME, "{f}");
            }
        }
        // It gives another name than asked for, one that is there: nothing is sent.
        let program = std::fs::read_to_string(&e.0).unwrap();
        let other = program.replace(r#"mkdir) mkdir -p "$(path "$2")""#, "mkdir) true");
        assert_ne!(program, other);
        std::fs::write(&e.0, other).unwrap();
        let e = send(&e, &d, &all, "New").unwrap_err();
        assert!(matches!(e.downcast_ref(), Some(Error::NoFolder)));
        assert_eq!(std::fs::read(d.path().join("device/DIGISTIPH/My Kit/01 Kick")).unwrap(), b"mine");
    }

    #[test]
    fn names_for_the_digitakt() {
        assert_eq!(for_device("01 Café – ½ på", 32), "01 Café – ½ på");
        // The same, with the accent on its own.
        assert_eq!(for_device("Cafe\u{301}", 32), "Café");
        assert_eq!(for_device("01 日本 a/b:c", 32), "01 -- a-b-c");
        assert_eq!(for_device("One two", 4), "One");
    }

    #[test]
    fn what_goes_wrong_is_told() {
        let d = TempDir::new("digitakt-wrong");
        let e = setup(&d);
        let sent = send(&e, &d, &sounds(&d, &["Kick", "Bad", "Quiet", "Snare"]), "A").unwrap();
        let failed =
            vec![("Bad.wav".into(), "No room".into()), ("Quiet.wav".into(), "Unexpected status".into())];
        assert_eq!((sent.sounds, sent.failed), (2, failed));
        // It said that all is well, but the sound isn't there.
        let sent = send(&e, &d, &sounds(&d, &["Kick", "Lose"]), "B").unwrap();
        assert_eq!((sent.sounds, sent.failed), (1, vec![("Lose.wav".into(), t!("digitakt_2.not_shown"))]));
        // One that can't be read.
        let gone = [(1, d.path().join("gone.wav"))];
        assert_eq!(send(&e, &d, &gone, "C").unwrap().failed.len(), 1);
        // The cable comes out: the rest isn't tried. What was sent is still told.
        let sent = send(&e, &d, &sounds(&d, &["Kick", "Pull", "Snare"]), "D").unwrap();
        assert_eq!((sent.sounds, sent.failed.len()), (1, 3));
        assert_eq!(sent.failed[2].1, t!("digitakt_2.not_checked"));
        let e = send(&e, &d, &sounds(&d, &["Kick"]), "E").unwrap_err();
        assert!(matches!(e.downcast_ref(), Some(Error::NotThere)));
    }

    #[test]
    fn a_sound_being_sent_can_be_stopped() {
        let d = TempDir::new("digitakt-stop");
        let e = setup(&d);
        let (all, stop, begun) =
            (sounds(&d, &["Kick", "Slow", "Snare"]), AtomicBool::new(false), Instant::now());
        let sent = std::thread::scope(|s| {
            s.spawn(|| {
                // (Until the second is on its way.)
                while !d.path().join("device.slow").exists() && begun.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                stop.store(true, Ordering::Relaxed);
            });
            e.send(&all, "Kit", Channels::AsTheyAre, &d.path().join("work"), &stop, &mut none).unwrap()
        });
        assert!(sent.was_stopped && sent.sounds == 1 && sent.failed.is_empty(), "{sent:?}");
        assert!(begun.elapsed() < Duration::from_secs(20));
        // Or by the time.
        let slow = ["elektron:sample:ul", "Slow", "3:/"];
        let result = e.run(&slow, Duration::from_millis(100), &AtomicBool::new(false));
        assert!(matches!(result, Err(Error::NoAnswer)));
    }

    #[test]
    fn lines_of_elektroid() {
        assert_eq!(name_in("F   42.41KiB 0a0c69dd 01 Kick One 02").unwrap(), "01 Kick One 02");
        assert_eq!(name_in("D         0B 00000000 1-Drum hits").unwrap(), "1-Drum hits");
        assert_eq!(name_in("something else"), None);
        assert_eq!(reason("x\nERROR:elektroid-cli.c:1335:main: Error: Not a directory\n"), "Not a directory");
    }
}
