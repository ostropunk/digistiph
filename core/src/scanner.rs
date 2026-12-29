//! Keeps the library up to date in the background: scans when asked and when the folders change.

use std::collections::HashSet;
use std::path::{Component, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};

use crate::library;

pub enum Command {
    /// Scan the folders: something in them has changed, or the user has added a genre or a machine.
    Scan,
    AddRoot(PathBuf),
    RemoveRoot(PathBuf),
    LeaveOut(PathBuf),
    TakeBackIn(PathBuf),
}

pub enum Event {
    /// A scan has begun (true) or ended (false).
    Busy(bool),
    /// A scan is done. `is_quiet`: nothing had changed in the folders for a moment before it. If not, files are still
    /// coming, and there will be another scan. `has_changes`: the library is no longer as it was.
    Scanned {
        is_quiet: bool,
        has_changes: bool,
    },
    /// How many new or changed files have been read, and how many there are to read.
    Progress(usize, usize),
    /// The library's folders have been changed by a command.
    Changed,
    Error(String),
    /// The library file is damaged or gone. Nothing is scanned until another takes its place.
    Damaged(String),
    /// The day's backup couldn't be made.
    NoBackup(String),
}

/// Sends commands to the scanner's thread.
#[derive(Clone)]
pub struct Scanner {
    tx: mpsc::Sender<Command>,
}

/// How long the folders must be left alone after a change before they are scanned. So when many files are copied,
/// there is one scan and not many.
const SETTLE: Duration = Duration::from_millis(800);

/// The longest wait for the folders to be left alone. After this they are scanned anyway: else a file that is written
/// to for an hour, such as a recording, would keep other new sounds from showing.
const LONGEST_SETTLE: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 30 });

/// How long to wait before trying again after a scan has failed, perhaps because another program has the library
/// locked. The wait doubles with each failure in a row, up to `MAX_RETRY_DELAY`: some faults last, such as a full
/// disk.
const TRY_AGAIN: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 5000 });
const LONGEST_WAIT: Duration = Duration::from_secs(5 * 60);

/// The scans that have failed since the last one that worked.
#[derive(Default)]
struct Failures {
    count: u32,
    /// When to try again.
    next: Option<Instant>,
}

impl Failures {
    fn wait(&self) -> Duration {
        let doubled = 2u32.saturating_pow(self.count.saturating_sub(1));
        TRY_AGAIN.saturating_mul(doubled).min(LONGEST_WAIT)
    }

    /// Counts a failed scan and decides when to try again. Gives whether it is the first since one worked.
    fn add(&mut self) -> bool {
        self.count += 1;
        self.next = Some(Instant::now() + self.wait());
        self.count == 1
    }

    /// Tries again sooner, because something changed in the folders and the user may be waiting for new sounds. The
    /// wait is then at most `RETRY_DELAY`, as after a first failure.
    fn folders_changed(&mut self) {
        if let Some(next) = &mut self.next {
            *next = (*next).min(Instant::now() + TRY_AGAIN);
        }
    }

    fn time_left(&self) -> Option<Duration> {
        self.next.map(|next| next.saturating_duration_since(Instant::now()))
    }
}

/// How often to check whether a library folder that is missing or empty has come back.
const LOOK_AGAIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// How often to check whether today's backup is still to be made.
const BACKUP_CHECK: Duration = Duration::from_secs(3600);

/// Whether the path has a file or folder in it that begins with a dot.
fn hidden(p: &std::path::Path) -> bool {
    p.components().any(|c| matches!(c, Component::Normal(n) if n.to_string_lossy().starts_with('.')))
}

impl Scanner {
    /// Starts the scanner on a thread of its own, with its own connection to the library file. Gives what to send
    /// commands with, and where its events come.
    pub fn start(db: PathBuf) -> (Scanner, async_channel::Receiver<Event>) {
        let (tx, rx) = mpsc::channel::<Command>();
        let (etx, erx) = async_channel::unbounded();
        let wtx = tx.clone();
        std::thread::Builder::new()
            .name("digistiph-scanner".into())
            .spawn(move || {
                let conn = match library::open(&db) {
                    Ok(c) => c,
                    Err(e) => {
                        let is_damaged = library::backup::is_damage(&e);
                        let event = if is_damaged { Event::Damaged } else { Event::Error };
                        let _ = etx.send_blocking(event(e.to_string()));
                        return;
                    }
                };
                let mut is_damaged = false;
                let tell_damage = |error: String| {
                    let _ = etx.send_blocking(Event::Damaged(error));
                };
                if let Err(e) = library::backup::check(&conn) {
                    is_damaged = e.is_damage();
                    if is_damaged {
                        tell_damage(e.to_string());
                    }
                }
                let mut next_backup = Instant::now();
                let mut has_told_no_backup = false;
                // A change in a library folder asks for a scan of them all.
                let watcher_tx = wtx.clone();
                let watched_roots = Arc::new(Mutex::new(HashSet::<PathBuf>::new()));
                let roots_now = watched_roots.clone();
                let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                    let Ok(ev) = res else { return };
                    // (Changes in hidden folders don't count. But if the user has chosen a library folder that is
                    // hidden itself, those in it do.)
                    let is_ours = |p: &PathBuf| {
                        let roots = crate::fsx::lock(&roots_now);
                        roots.iter().any(|r| p.strip_prefix(r).is_ok_and(|below| !hidden(below)))
                    };
                    if !ev.kind.is_access() && ev.paths.iter().any(is_ours) {
                        let _ = watcher_tx.send(Command::Scan);
                    }
                })
                .ok();
                let mut watched = HashSet::<PathBuf>::new();
                // Watches the library's folders for changes, and gives those that are missing or empty.
                // `unavailable_before`: what it gave the last time.
                let mut rewatch = |conn: &rusqlite::Connection, away: &HashSet<PathBuf>| {
                    let roots: HashSet<PathBuf> =
                        library::roots(conn).unwrap_or_default().into_iter().collect();
                    *crate::fsx::lock(&watched_roots) = roots.clone();
                    let now_away: HashSet<PathBuf> =
                        roots.iter().filter(|f| library::is_away(f)).cloned().collect();
                    if let Some(w) = watcher.as_mut() {
                        // When a disk is plugged in again, its folder is a new one to the system, and has to be
                        // watched anew.
                        watched.retain(|folder| {
                            let stays = roots.contains(folder) && !away.contains(folder);
                            if !stays {
                                let _ = w.unwatch(folder);
                            }
                            stays
                        });
                        for new in roots {
                            if !watched.contains(&new) && w.watch(&new, RecursiveMode::Recursive).is_ok() {
                                watched.insert(new);
                            }
                        }
                    }
                    now_away
                };
                let mut away = rewatch(&conn, &HashSet::new());
                // The folders that were missing or empty at the last scan.
                let mut away_before = away.clone();
                // Whether a scan is to be made.
                let mut pending = true;
                let mut failures = Failures::default();
                // Since when a scan has been waiting to be made.
                let mut waiting_since: Option<Instant> = None;
                loop {
                    if !pending {
                        waiting_since = None;
                    }
                    // (The first backup waits for the first scan, so that what that finds is in it.)
                    if !pending && !is_damaged && Instant::now() >= next_backup {
                        next_backup = Instant::now() + BACKUP_CHECK;
                        // (A library without folders has nothing to go back to.)
                        let is_empty = library::roots(&conn).is_ok_and(|r| r.is_empty());
                        match if is_empty { Ok(None) } else { library::backup::make_daily(&conn, &db) } {
                            Ok(made) => {
                                if let Some(b) = made {
                                    glib::g_debug!("digistiph", "backup {}", b.path.display());
                                }
                                has_told_no_backup = false;
                            }
                            Err(e) if e.is_damage() => {
                                is_damaged = true;
                                tell_damage(e.to_string());
                            }
                            Err(e) => {
                                if !has_told_no_backup {
                                    let _ = etx.send_blocking(Event::NoBackup(e.to_string()));
                                }
                                has_told_no_backup = true;
                            }
                        }
                    }
                    let cmd = if is_damaged {
                        match rx.recv() {
                            Ok(c) => Some(c),
                            Err(_) => return,
                        }
                    } else if pending {
                        let waited = waiting_since.get_or_insert_with(Instant::now).elapsed();
                        let settling = SETTLE.min(LONGEST_SETTLE.saturating_sub(waited));
                        match rx.recv_timeout(failures.time_left().unwrap_or(settling)) {
                            Ok(c) => Some(c),
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    } else if !away.is_empty() {
                        // A library folder is missing. The system doesn't say when its disk is plugged in, so look
                        // now and then.
                        match rx.recv_timeout(LOOK_AGAIN) {
                            Ok(c) => Some(c),
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                if away.iter().any(|r| !library::is_away(r)) {
                                    away = rewatch(&conn, &away);
                                    pending = true;
                                }
                                continue;
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    } else {
                        match rx.recv_timeout(next_backup.saturating_duration_since(Instant::now())) {
                            Ok(c) => Some(c),
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    };
                    match cmd {
                        Some(Command::Scan) if is_damaged => {}
                        Some(Command::Scan) => {
                            pending = true;
                            failures.folders_changed();
                        }
                        Some(
                            c @ (Command::AddRoot(_)
                            | Command::RemoveRoot(_)
                            | Command::LeaveOut(_)
                            | Command::TakeBackIn(_)),
                        ) => {
                            let done = match &c {
                                Command::AddRoot(p) => {
                                    // (Make a backup as soon as the new folder has been scanned.)
                                    next_backup = Instant::now();
                                    library::add_root(&conn, p)
                                }
                                Command::RemoveRoot(p) => library::remove_root(&conn, p),
                                Command::LeaveOut(p) => library::leave_out(&conn, p),
                                Command::TakeBackIn(p) => library::take_back_in(&conn, p),
                                _ => Ok(()),
                            };
                            if let Err(e) = done {
                                let _ = etx.send_blocking(Event::Error(e.to_string()));
                            }
                            away = rewatch(&conn, &away);
                            let _ = etx.send_blocking(Event::Changed);
                            pending = true;
                            failures = Failures::default();
                        }
                        None => {
                            pending = false;
                            let is_quiet = waiting_since.is_none_or(|t| t.elapsed() < LONGEST_SETTLE);
                            away = rewatch(&conn, &away);
                            let _ = etx.send_blocking(Event::Busy(true));
                            let t = std::time::Instant::now();
                            let mut r = library::ScanReport::default();
                            let progress = |done, total| {
                                let _ = etx.send_blocking(Event::Progress(done, total));
                            };
                            let result = library::scan(&conn, &progress, &mut r);
                            glib::g_debug!("digistiph", "scan in {} ms: {r:?}", t.elapsed().as_millis());
                            // (Even a scan that failed may have changed the library. And when a disk is plugged in or
                            // out, the library is the same, but its sounds can be played now, or no longer.)
                            let has_changes = r.has_changes() || away != away_before;
                            away_before = away.clone();
                            let _ = etx.send_blocking(Event::Scanned { is_quiet, has_changes });
                            match result {
                                Ok(()) => failures = Failures::default(),
                                Err(e) if library::backup::is_damage(&e) => {
                                    is_damaged = true;
                                    tell_damage(e.to_string());
                                }
                                // The scan is still to be made. The user is told of the first failure only.
                                Err(e) => {
                                    pending = true;
                                    if failures.add() {
                                        let _ = etx.send_blocking(Event::Error(e.to_string()));
                                    }
                                }
                            }
                            let _ = etx.send_blocking(Event::Busy(false));
                        }
                    }
                }
            })
            .expect("a thread for the scanner");
        (Scanner { tx }, erx)
    }

    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
    }
}
