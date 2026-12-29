//! Keeps the library up to date in the background: scans when asked and when the folders change.

use std::collections::HashSet;
use std::path::{Component, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};

use crate::library;

pub enum ScannerCommand {
    /// Scan the folders: something in them has changed, or the user has added a genre or a machine.
    Scan,
    AddRoot(PathBuf),
    RemoveRoot(PathBuf),
    LeaveOut(PathBuf),
    TakeBackIn(PathBuf),
}

pub enum ScannerEvent {
    /// A scan has begun (true) or ended (false).
    ScanRunning(bool),
    /// A scan is done. `is_quiet`: nothing had changed in the folders for a moment before it. If not, files are still
    /// coming, and there will be another scan. `has_changes`: the library is no longer as it was.
    Scanned {
        is_settled: bool,
        has_changes: bool,
    },
    /// How many new or changed files have been read, and how many there are to read.
    Progress(usize, usize),
    /// The library's folders have been changed by a command.
    FoldersChanged,
    Error(String),
    /// The library file is damaged or gone. Nothing is scanned until another takes its place.
    Damaged(String),
    /// The day's backup couldn't be made.
    BackupFailed(String),
}

/// Sends commands to the scanner's thread.
#[derive(Clone)]
pub struct Scanner {
    command_sender: mpsc::Sender<ScannerCommand>,
}

/// How long the folders must be left alone after a change before they are scanned. So when many files are copied,
/// there is one scan and not many.
const SCAN_DELAY: Duration = Duration::from_millis(800);

/// The longest wait for the folders to be left alone. After this they are scanned anyway: else a file that is written
/// to for an hour, such as a recording, would keep other new sounds from showing.
const MAX_SCAN_DELAY: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// How long to wait before trying again after a scan has failed, perhaps because another program has the library
/// locked. The wait doubles with each failure in a row, up to `MAX_RETRY_DELAY`: some faults last, such as a full
/// disk.
const RETRY_DELAY: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 5000 });
const MAX_RETRY_DELAY: Duration = Duration::from_secs(5 * 60);

/// The scans that have failed since the last one that worked.
#[derive(Default)]
struct ScanFailures {
    count: u32,
    /// When to try again.
    next_try: Option<Instant>,
}

impl ScanFailures {
    fn retry_delay(&self) -> Duration {
        let factor = 2u32.saturating_pow(self.count.saturating_sub(1));
        RETRY_DELAY.saturating_mul(factor).min(MAX_RETRY_DELAY)
    }

    /// Counts a failed scan and decides when to try again. Gives whether it is the first since one worked.
    fn record_failure(&mut self) -> bool {
        self.count += 1;
        self.next_try = Some(Instant::now() + self.retry_delay());
        self.count == 1
    }

    /// Tries again sooner, because something changed in the folders and the user may be waiting for new sounds. The
    /// wait is then at most `RETRY_DELAY`, as after a first failure.
    fn bring_retry_forward(&mut self) {
        if let Some(next_try) = &mut self.next_try {
            *next_try = (*next_try).min(Instant::now() + RETRY_DELAY);
        }
    }

    fn time_to_next_try(&self) -> Option<Duration> {
        self.next_try.map(|next_try| next_try.saturating_duration_since(Instant::now()))
    }
}

/// How often to check whether a library folder that is missing or empty has come back.
const FOLDER_CHECK_INTERVAL: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// How often to check whether today's backup is still to be made.
const BACKUP_CHECK_INTERVAL: Duration = Duration::from_secs(3600);

/// Whether the path has a file or folder in it that begins with a dot.
fn has_hidden_part(path: &std::path::Path) -> bool {
    path.components().any(
        |component| matches!(component, Component::Normal(name) if name.to_string_lossy().starts_with('.')),
    )
}

impl Scanner {
    /// Starts the scanner on a thread of its own, with its own connection to the library file. Gives what to send
    /// commands with, and where its events come.
    pub fn start(library_path: PathBuf) -> (Scanner, async_channel::Receiver<ScannerEvent>) {
        let (command_sender, commands) = mpsc::channel::<ScannerCommand>();
        let (event_sender, events) = async_channel::unbounded();
        let watcher_sender = command_sender.clone();
        std::thread::Builder::new()
            .name("digistiph-scanner".into())
            .spawn(move || {
                let conn = match library::open(&library_path) {
                    Ok(conn) => conn,
                    Err(e) => {
                        let is_damaged = library::backup::is_damage(&e);
                        let event = if is_damaged { ScannerEvent::Damaged } else { ScannerEvent::Error };
                        let _ = event_sender.send_blocking(event(e.to_string()));
                        return;
                    }
                };
                let mut is_damaged = false;
                let tell_damage = |error: String| {
                    let _ = event_sender.send_blocking(ScannerEvent::Damaged(error));
                };
                if let Err(e) = library::backup::check(&conn) {
                    is_damaged = e.is_damage();
                    if is_damaged {
                        tell_damage(e.to_string());
                    }
                }
                let mut next_backup = Instant::now();
                let mut has_told_backup_failure = false;
                // A change in a library folder asks for a scan of them all.
                let scan_sender = watcher_sender.clone();
                let watched_roots = Arc::new(Mutex::new(HashSet::<PathBuf>::new()));
                let roots_to_check = watched_roots.clone();
                let mut watcher =
                    notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                        let Ok(change) = result else { return };
                        // (Changes in hidden folders don't count. But if the user has chosen a library folder that is
                        // hidden itself, those in it do.)
                        let is_in_library = |path: &PathBuf| {
                            let roots = crate::fsx::lock(&roots_to_check);
                            roots.iter().any(|root| {
                                path.strip_prefix(root)
                                    .is_ok_and(|path_in_root| !has_hidden_part(path_in_root))
                            })
                        };
                        if !change.kind.is_access() && change.paths.iter().any(is_in_library) {
                            let _ = scan_sender.send(ScannerCommand::Scan);
                        }
                    })
                    .ok();
                let mut watched_folders = HashSet::<PathBuf>::new();
                // Watches the library's folders for changes, and gives those that are missing or empty.
                // `unavailable_before`: what it gave the last time.
                let mut update_watches =
                    |conn: &rusqlite::Connection, unavailable_before: &HashSet<PathBuf>| {
                        let roots: HashSet<PathBuf> =
                            library::roots(conn).unwrap_or_default().into_iter().collect();
                        *crate::fsx::lock(&watched_roots) = roots.clone();
                        let unavailable_now: HashSet<PathBuf> =
                            roots.iter().filter(|root| library::is_unavailable(root)).cloned().collect();
                        if let Some(watcher) = watcher.as_mut() {
                            // When a disk is plugged in again, its folder is a new one to the system, and has to be
                            // watched anew.
                            watched_folders.retain(|folder| {
                                let should_stay_watched =
                                    roots.contains(folder) && !unavailable_before.contains(folder);
                                if !should_stay_watched {
                                    let _ = watcher.unwatch(folder);
                                }
                                should_stay_watched
                            });
                            for root in roots {
                                if !watched_folders.contains(&root)
                                    && watcher.watch(&root, RecursiveMode::Recursive).is_ok()
                                {
                                    watched_folders.insert(root);
                                }
                            }
                        }
                        unavailable_now
                    };
                let mut unavailable_roots = update_watches(&conn, &HashSet::new());
                // The folders that were missing or empty at the last scan.
                let mut unavailable_at_last_scan = unavailable_roots.clone();
                // Whether a scan is to be made.
                let mut has_scan_pending = true;
                let mut failures = ScanFailures::default();
                // Since when a scan has been waiting to be made.
                let mut waiting_since: Option<Instant> = None;
                let mut last_command: Option<Instant> = None;
                loop {
                    // (The first backup waits for the first scan, so that what that finds is in it.)
                    if !has_scan_pending && !is_damaged && Instant::now() >= next_backup {
                        next_backup = Instant::now() + BACKUP_CHECK_INTERVAL;
                        // (A library without folders has nothing to go back to.)
                        let is_empty = library::roots(&conn).is_ok_and(|roots| roots.is_empty());
                        match if is_empty {
                            Ok(None)
                        } else {
                            library::backup::make_daily(&conn, &library_path)
                        } {
                            Ok(new_backup) => {
                                if let Some(backup) = new_backup {
                                    glib::g_debug!("digistiph", "backup {}", backup.path.display());
                                }
                                has_told_backup_failure = false;
                            }
                            Err(e) if e.is_damage() => {
                                is_damaged = true;
                                tell_damage(e.to_string());
                            }
                            Err(e) => {
                                if !has_told_backup_failure {
                                    let _ =
                                        event_sender.send_blocking(ScannerEvent::BackupFailed(e.to_string()));
                                }
                                has_told_backup_failure = true;
                            }
                        }
                    }
                    let command = if is_damaged {
                        match commands.recv() {
                            Ok(command) => Some(command),
                            Err(_) => return,
                        }
                    } else if has_scan_pending {
                        let waited = waiting_since.get_or_insert_with(Instant::now).elapsed();
                        let remaining_delay = SCAN_DELAY.min(MAX_SCAN_DELAY.saturating_sub(waited));
                        match commands.recv_timeout(failures.time_to_next_try().unwrap_or(remaining_delay)) {
                            Ok(command) => Some(command),
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    } else if !unavailable_roots.is_empty() {
                        // A library folder is missing. The system doesn't say when its disk is plugged in, so look
                        // now and then.
                        match commands.recv_timeout(FOLDER_CHECK_INTERVAL) {
                            Ok(command) => Some(command),
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                if unavailable_roots.iter().any(|root| !library::is_unavailable(root)) {
                                    unavailable_roots = update_watches(&conn, &unavailable_roots);
                                    has_scan_pending = true;
                                }
                                continue;
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    } else {
                        match commands.recv_timeout(next_backup.saturating_duration_since(Instant::now())) {
                            Ok(command) => Some(command),
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    };
                    if command.is_some() {
                        last_command = Some(Instant::now());
                    }
                    match command {
                        Some(ScannerCommand::Scan) if is_damaged => {}
                        Some(ScannerCommand::Scan) => {
                            has_scan_pending = true;
                            failures.bring_retry_forward();
                        }
                        Some(
                            folder_command @ (ScannerCommand::AddRoot(_)
                            | ScannerCommand::RemoveRoot(_)
                            | ScannerCommand::LeaveOut(_)
                            | ScannerCommand::TakeBackIn(_)),
                        ) => {
                            let result = match &folder_command {
                                ScannerCommand::AddRoot(folder) => {
                                    // (Make a backup as soon as the new folder has been scanned.)
                                    next_backup = Instant::now();
                                    library::add_root(&conn, folder)
                                }
                                ScannerCommand::RemoveRoot(folder) => library::remove_root(&conn, folder),
                                ScannerCommand::LeaveOut(folder) => library::leave_out_folder(&conn, folder),
                                ScannerCommand::TakeBackIn(folder) => {
                                    library::take_folder_back_in(&conn, folder)
                                }
                                _ => Ok(()),
                            };
                            if let Err(e) = result {
                                let _ = event_sender.send_blocking(ScannerEvent::Error(e.to_string()));
                            }
                            unavailable_roots = update_watches(&conn, &unavailable_roots);
                            let _ = event_sender.send_blocking(ScannerEvent::FoldersChanged);
                            has_scan_pending = true;
                            failures = ScanFailures::default();
                        }
                        None => {
                            waiting_since = None;
                            let is_settled = last_command.is_none_or(|time| time.elapsed() >= SCAN_DELAY);
                            // (If files are still coming, another scan has to follow, even if these were the last.)
                            has_scan_pending = !is_settled;
                            unavailable_roots = update_watches(&conn, &unavailable_roots);
                            let _ = event_sender.send_blocking(ScannerEvent::ScanRunning(true));
                            let scan_start = std::time::Instant::now();
                            let mut report = library::ScanReport::default();
                            let send_progress = |read_count, total| {
                                let _ = event_sender.send_blocking(ScannerEvent::Progress(read_count, total));
                            };
                            let result = library::scan(&conn, &send_progress, &mut report);
                            glib::g_debug!(
                                "digistiph",
                                "scan in {} ms: {report:?}",
                                scan_start.elapsed().as_millis()
                            );
                            // (Even a scan that failed may have changed the library. And when a disk is plugged in or
                            // out, the library is the same, but its sounds can be played now, or no longer.)
                            let has_changes =
                                report.has_changes() || unavailable_roots != unavailable_at_last_scan;
                            unavailable_at_last_scan = unavailable_roots.clone();
                            let _ =
                                event_sender.send_blocking(ScannerEvent::Scanned { is_settled, has_changes });
                            match result {
                                Ok(()) => failures = ScanFailures::default(),
                                Err(e) if library::backup::is_damage(&e) => {
                                    is_damaged = true;
                                    tell_damage(e.to_string());
                                }
                                // The scan is still to be made. The user is told of the first failure only.
                                Err(e) => {
                                    has_scan_pending = true;
                                    if failures.record_failure() {
                                        let _ =
                                            event_sender.send_blocking(ScannerEvent::Error(e.to_string()));
                                    }
                                }
                            }
                            let _ = event_sender.send_blocking(ScannerEvent::ScanRunning(false));
                        }
                    }
                }
            })
            .expect("a thread for the scanner");
        (Scanner { command_sender }, events)
    }

    pub fn send(&self, command: ScannerCommand) {
        let _ = self.command_sender.send(command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// The window asks about new zip files only after a quiet scan, so that one has to come, also after scans that
    /// failed for longer than `MAX_SCAN_DELAY`.
    #[test]
    fn a_scan_that_works_after_failures_is_quiet() {
        let temp_dir = TempDir::new("scanner-failures");
        let root = temp_dir.path().join("Packs");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a.txt"), "a").unwrap();
        let library_path = temp_dir.path().join("library.db");
        let conn = library::open(&library_path).unwrap();
        library::add_root(&conn, &root).unwrap();
        conn.execute_batch("ALTER TABLE sounds RENAME TO hidden_sounds").unwrap();
        let (_scanner, events) = Scanner::start(library_path);
        let next_scan = || loop {
            if let ScannerEvent::Scanned { is_settled: is_quiet, .. } = events.recv_blocking().unwrap() {
                return is_quiet;
            }
        };
        // (Failures are counted: the waits after them are 0.3, 0.6 and 1.2 seconds.)
        (0..3).for_each(|_| _ = next_scan());
        conn.execute_batch("ALTER TABLE hidden_sounds RENAME TO sounds").unwrap();
        assert!(next_scan());
    }
}
