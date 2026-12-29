//! Keeps the library up to date in the background: scans when asked and when the folders change.

use std::collections::HashSet;
use std::path::{Component, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};

use crate::library;

pub enum Command {
    /// Something changed in the folders.
    Scan,
    AddRoot(PathBuf),
    RemoveRoot(PathBuf),
    LeaveOut(PathBuf),
    TakeBackIn(PathBuf),
}

pub enum Event {
    Busy(bool),
    /// A scan is done. Not quiet: the folders kept changing until it had to be made, so more is to come.
    Scanned {
        is_quiet: bool,
        has_changes: bool,
    },
    /// So many of so many new sounds have been read.
    Progress(usize, usize),
    Changed,
    Error(String),
    /// The library file is damaged or gone. Nothing is scanned until another takes its place.
    Damaged(String),
    /// The day's backup couldn't be made.
    NoBackup(String),
}

#[derive(Clone)]
pub struct Scanner {
    tx: mpsc::Sender<Command>,
}

/// Wait this long after a change in the folders before scanning, so a copy of many files is
/// one scan.
const SETTLE: Duration = Duration::from_millis(800);

/// But no longer than this in all: a file that is written to for an hour (a recording being made) doesn't
/// keep the sounds that came meanwhile from showing.
const LONGEST_SETTLE: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 30 });

/// Wait this long after a scan that failed (another program has the library locked), and twice as long
/// after each more, but never longer than the second: it may fail for ever (a full disk).
const TRY_AGAIN: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 5000 });
const LONGEST_WAIT: Duration = Duration::from_secs(5 * 60);

/// The scans that failed since one worked.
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

    /// Another one failed. Whether it is the first.
    fn add(&mut self) -> bool {
        self.count += 1;
        self.next = Some(Instant::now() + self.wait());
        self.count == 1
    }

    /// Something changed in the folders: no reason to think that it works now, but the user may wait
    /// for the new sounds. As soon as after the first failure, however many changes there are.
    fn folders_changed(&mut self) {
        if let Some(next) = &mut self.next {
            *next = (*next).min(Instant::now() + TRY_AGAIN);
        }
    }

    fn time_left(&self) -> Option<Duration> {
        self.next.map(|next| next.saturating_duration_since(Instant::now()))
    }
}

/// How often to look whether a library folder that isn't there has come back.
const LOOK_AGAIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// How often to look whether the day's backup is due.
const BACKUP_CHECK: Duration = Duration::from_secs(3600);

fn hidden(p: &std::path::Path) -> bool {
    p.components().any(|c| matches!(c, Component::Normal(n) if n.to_string_lossy().starts_with('.')))
}

impl Scanner {
    /// Starts the worker on its own thread, with its own connection to the library at `db`.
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
                // Changes in the folders become scans of the folders they happened in.
                let watcher_tx = wtx.clone();
                let watched_roots = Arc::new(Mutex::new(HashSet::<PathBuf>::new()));
                let roots_now = watched_roots.clone();
                let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                    let Ok(ev) = res else { return };
                    // (A folder that is hidden itself, chosen by the user, is no reason to look away.)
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
                // Watches the library's folders that are there; gives those that aren't, or are empty
                // (`away`: those it gave before).
                let mut rewatch = |conn: &rusqlite::Connection, away: &HashSet<PathBuf>| {
                    let roots: HashSet<PathBuf> =
                        library::roots(conn).unwrap_or_default().into_iter().collect();
                    *crate::fsx::lock(&watched_roots) = roots.clone();
                    let now_away: HashSet<PathBuf> =
                        roots.iter().filter(|f| library::is_away(f)).cloned().collect();
                    if let Some(w) = watcher.as_mut() {
                        // One that is back is another folder than the one watched: its disk's.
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
                // (As the last scan found them.)
                let mut away_before = away.clone();
                // There is something to scan.
                let mut pending = true;
                let mut failures = Failures::default();
                // Since when there is something to scan.
                let mut waiting_since: Option<Instant> = None;
                loop {
                    if !pending {
                        waiting_since = None;
                    }
                    // (Not before the first scan: what that finds is in it then.)
                    if !pending && !is_damaged && Instant::now() >= next_backup {
                        next_backup = Instant::now() + BACKUP_CHECK;
                        // (A library without folders has nothing to go back to.)
                        let is_empty = library::roots(&conn).is_ok_and(|r| r.is_empty());
                        match if is_empty { Ok(None) } else { library::backup::make_daily(&conn, &db) } {
                            Ok(made) => {
                                if let Some(b) = made {
                                    gtk::glib::g_debug!("digistiph", "backup {}", b.path.display());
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
                        // Its disk may be plugged in at any time, and nothing tells of that.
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
                                    // (Of what is found in it there is to be a backup as soon as it's in.)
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
                            gtk::glib::g_debug!("digistiph", "scan in {} ms: {r:?}", t.elapsed().as_millis());
                            // Also after a scan that failed: some of it may be in the library. And what is on
                            // a disk that came or went can be used now, or no longer.
                            let has_changes = r.has_changes() || away != away_before;
                            away_before = away.clone();
                            let _ = etx.send_blocking(Event::Scanned { is_quiet, has_changes });
                            match result {
                                Ok(()) => failures = Failures::default(),
                                Err(e) if library::backup::is_damage(&e) => {
                                    is_damaged = true;
                                    tell_damage(e.to_string());
                                }
                                // What was asked for is still to be done; said once.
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
