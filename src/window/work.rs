//! Work that takes a while: adding folders, unpacking zip files, exporting, and sending to a sampler. The slow parts
//! run on other threads, so that the window doesn't freeze.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use adw::prelude::*;
use gtk::{gio, glib};

use super::{This, Window};
use crate::dialogs::{self, FolderAct};
use crate::ui;
use digistiph_core::library::ZipState;
use digistiph_core::samplers::{Fault, Sampler, SendResult};
use digistiph_core::scanner::ScannerCommand;
use digistiph_core::{export, fsx, library, settings, zips};

/// How far the work has come: the text to show, and how much is done, from 0 to 1.
type Progress = (String, f64);

/// The disks that packs would be unpacked on, and how much room they have.
#[derive(Default)]
struct Disks {
    /// The number of the disk that each zip file's pack goes to.
    of: HashMap<PathBuf, u64>,
    free: HashMap<u64, u64>,
}

impl Disks {
    fn of(zips: &[library::WaitingZip]) -> Disks {
        use std::os::unix::fs::MetadataExt;
        let mut disks = Disks::default();
        for z in zips {
            let Ok(disk) = z.parent_folder().metadata().map(|m| m.dev()) else { continue };
            disks.of.insert(z.path.clone(), disk);
            if let std::collections::hash_map::Entry::Vacant(e) = disks.free.entry(disk)
                && let Some(free) = zips::free_room(z.parent_folder())
            {
                e.insert(free);
            }
        }
        disks
    }

    fn room(&self, zips: &[&library::WaitingZip]) -> Option<zips::Room> {
        zips::tightest_room(
            zips.iter().filter_map(|z| Some((*self.of.get(&z.path)?, z.unpacked_bytes))),
            &self.free,
        )
    }
}

/// The folder to suggest for an export for this sampler: the one that was chosen last, or else the sampler's memory
/// card if it is in the computer, or else the user's music folder.
async fn export_folder(sampler: Sampler) -> PathBuf {
    let mounts = gio::VolumeMonitor::get().mounts();
    let mounts: Vec<PathBuf> = mounts.iter().filter_map(|m| m.root().path()).collect();
    let find = move || {
        let last = settings::export_folder(sampler).filter(|f| f.is_dir());
        last.or_else(|| mounts.into_iter().find(|m| sampler.is_card(m)))
    };
    // (A disk on the network can take its time.)
    let found = gio::spawn_blocking(find).await.ok().flatten();
    found.or_else(|| glib::user_special_dir(glib::UserDirectory::Music)).unwrap_or_else(glib::home_dir)
}

impl Window {
    /// Runs `work` on another thread, and shows in the work bar how far it has come. Gives None if other work is
    /// going on, or if the user closes the window before it is done.
    async fn work<T: Send + 'static>(
        self: &This,
        work: impl FnOnce(&AtomicBool, &(dyn Fn(Progress) + Sync)) -> T + Send + 'static,
    ) -> Option<T> {
        if self.tells_busy() {
            return None;
        }
        self.is_working.set(true);
        let stop = Arc::new(AtomicBool::new(false));
        self.stop.replace(stop.clone());
        self.work_text.set_text("");
        self.work_progress.set_fraction(0.0);
        self.work_progress.set_visible(true);
        self.work_stop.set_visible(true);
        self.work_bar.set_reveal_child(true);
        // (If progress comes faster than it can be shown, some of it is skipped.)
        let (tell, told) = async_channel::bounded::<Progress>(4);
        let done = gio::spawn_blocking(move || work(&stop, &|p| drop(tell.try_send(p))));
        while let Ok((text, fraction)) = told.recv().await {
            self.work_text.set_text(&text);
            self.work_progress.set_fraction(fraction);
        }
        let out = done.await;
        self.is_working.set(false);
        self.work_bar.set_reveal_child(false);
        if self.is_closing.get() {
            self.window.close();
            return None;
        }
        self.tell_of_zips();
        out.ok()
    }

    /// Whether other work is going on. If it is, tells the user, for only one can run at a time.
    fn tells_busy(&self) -> bool {
        let is_busy = self.is_working.get();
        if is_busy {
            self.tell(&t!("window.busy"));
        }
        is_busy
    }

    pub(super) fn add_folder(self: &This) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            if let Some(path) = dialogs::choose_folder(&w.window, &t!("folders.add_title"), None).await {
                w.scanner.send(ScannerCommand::AddRoot(path));
            }
        });
    }

    pub(super) fn show_folders(self: &This) {
        let left_out = library::left_out_folders(&self.conn).unwrap_or_default();
        let roots = library::roots(&self.conn).unwrap_or_default();
        let weak = Rc::downgrade(self);
        dialogs::folders(&self.window, &roots, &left_out, settings::packs_folder().as_deref(), move |act| {
            let Some(w) = weak.upgrade() else { return };
            match act {
                FolderAct::Add => w.add_folder(),
                FolderAct::Remove(path) => w.remove_folder(path),
                FolderAct::TakeBack(path) => w.scanner.send(ScannerCommand::TakeBackIn(path)),
                FolderAct::ChangePacks => {
                    glib::spawn_future_local(async move {
                        let now = settings::packs_folder();
                        let title = t!("folders.packs_change");
                        if let Some(path) = dialogs::choose_folder(&w.window, &title, now.as_deref()).await {
                            settings::set_packs_folder(&path);
                        }
                    });
                }
            }
        });
    }

    fn remove_folder(self: &This, path: PathBuf) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            let title = t!("folders.remove_title", name = fsx::name_of(&path));
            let (body, button) = (t!("folders.remove_body"), t!("folders.remove_button"));
            if ui::confirm(&w.window, &title, &body, &button).await {
                w.scanner.send(ScannerCommand::RemoveRoot(path));
            }
        });
    }

    /// The folder where packs are unpacked. Asks the user if it isn't chosen yet or is gone. None: the user
    /// cancelled.
    async fn packs_folder(self: &This) -> Option<PathBuf> {
        if let Some(there) = settings::packs_folder().filter(|p| p.is_dir()) {
            return Some(there);
        }
        let dialog = adw::AlertDialog::new(Some(&t!("zip.folder_title")), Some(&t!("zip.folder_body")));
        if !ui::ask(&dialog, &self.window, &t!("zip.folder_choose"), false).await {
            return None;
        }
        let path = dialogs::choose_folder(&self.window, &t!("zip.folder_title"), None).await?;
        settings::set_packs_folder(&path);
        Some(path)
    }

    pub(super) fn add_zips(self: &This) {
        if self.tells_busy() || self.is_asking.replace(true) {
            return;
        }
        let w = self.clone();
        glib::spawn_future_local(async move {
            w.choose_zips().await;
            w.is_asking.set(false);
            w.tell_of_zips();
        });
    }

    /// Lets the user choose zip files, and unpacks them. None: the user cancelled.
    async fn choose_zips(self: &This) -> Option<()> {
        let dialog = dialogs::file_chooser(&t!("zip.choose"), &t!("zip.files"), "zip");
        if let Some(downloads) = glib::user_special_dir(glib::UserDirectory::Downloads) {
            dialog.set_initial_folder(Some(&gio::File::for_path(downloads)));
        }
        let files = dialog.open_multiple_future(Some(&self.window)).await.ok()?;
        let zips: Vec<PathBuf> = files.iter::<gio::File>().flatten().filter_map(|f| f.path()).collect();
        if zips.is_empty() {
            return None;
        }
        let packs = self.packs_folder().await?;
        let known = library::roots(&self.conn).is_ok_and(|all| all.iter().any(|r| packs.starts_with(r)));
        let all = zips.into_iter().map(|zip| (zip, packs.clone())).collect();
        if self.unpack(all).await > 0 && !known {
            self.scanner.send(ScannerCommand::AddRoot(packs));
        }
        Some(())
    }

    /// Shows a line above the sounds if there are packs in zip files to unpack, and asks about those that are new.
    pub(super) fn tell_of_zips(self: &This) {
        let (count, has_new) = {
            let zips = &self.data.borrow().zips;
            (zips.len(), zips.iter().any(|z| z.is_new))
        };
        let is_busy = self.is_working.get() || self.is_asking.get();
        self.zip_banner.set_title(&tn!("zip.waiting", count));
        self.zip_banner.set_revealed(count > 0 && !is_busy);
        // (While files keep coming, or the user is in the middle of something, it can wait.)
        if has_new && !is_busy && self.is_quiet.get() && self.window.visible_dialog().is_none() {
            self.ask_about_zips();
        }
    }

    /// Asks which of the packs in zip files are to be unpacked, and does it.
    pub(super) fn ask_about_zips(self: &This) {
        let zips = self.data.borrow().zips.clone();
        if zips.is_empty() || self.is_working.get() || self.is_asking.replace(true) {
            return;
        }
        self.zip_banner.set_revealed(false);
        let w = self.clone();
        glib::spawn_future_local(async move {
            // (A disk may be asleep, or on the network.)
            let places = zips.clone();
            let disks = gio::spawn_blocking(move || Disks::of(&places)).await.unwrap_or_default();
            let wanted = dialogs::unpack(&w.window, &zips, move |on| disks.room(on)).await;
            let state = |z: &library::WaitingZip| match &wanted {
                None => ZipState::Later,
                // (It counts as put off until it has been unpacked.)
                Some(wanted) if wanted.contains(&z.path) => ZipState::Later,
                Some(_) => ZipState::Unwanted,
            };
            w.settle_zips(zips.iter().map(|z| (z.path.clone(), state(z))).collect()).await;
            let all: Vec<(PathBuf, PathBuf)> = zips
                .iter()
                .filter(|z| wanted.as_ref().is_some_and(|w| w.contains(&z.path)))
                .map(|z| (z.path.clone(), z.parent_folder().to_path_buf()))
                .collect();
            if !all.is_empty() {
                w.unpack(all).await;
            }
            w.is_asking.set(false);
            w.reload();
        });
    }

    async fn settle_zips(self: &This, all: Vec<(PathBuf, ZipState)>) {
        if let Err(e) = self.writer.run(move |c| library::save_zip_states(c, &all)).await {
            self.tell(&t!("error.library", error = e));
        }
    }

    /// Unpacks packs. Each job is a zip file, and the folder where the pack's own folder is made. Gives how many
    /// packs were unpacked.
    async fn unpack(self: &This, all: Vec<(PathBuf, PathBuf)>) -> usize {
        self.zip_banner.set_revealed(false);
        let work = move |stop: &AtomicBool, tell: &(dyn Fn(Progress) + Sync)| {
            let progress =
                |zip: &Path, part: f64| tell((t!("zip.unpacking", name = fsx::name_of(zip)), part));
            zips::unpack_all(&all, stop, &progress)
        };
        let Some(out) = self.work(work).await else { return 0 };
        let count = out.unpacked.len();
        if count > 0 {
            self.settle_zips(out.unpacked.into_iter().map(|zip| (zip, ZipState::Done)).collect()).await;
            self.scanner.send(ScannerCommand::Scan);
            self.tell(&tn!("zip.done", count));
        }
        let failed: Vec<(String, String)> =
            out.failed.iter().map(|(zip, e)| (fsx::name_of(zip), e.to_string())).collect();
        self.tell_failed(&t!("zip.done_heading"), &failed);
        count
    }

    pub(super) fn export(self: &This) {
        let Some(open) = self.panel.open.borrow().clone() else { return };
        if self.tells_busy() {
            return;
        }
        let sounds = self.open_sounds();
        if sounds.is_empty() {
            return self.tell(&t!("export.nothing"));
        }
        let w = self.clone();
        glib::spawn_future_local(async move {
            let sampler = open.sampler;
            let folder = export_folder(sampler).await;
            // (Asked twice while it looked.)
            if w.window.visible_dialog().is_some() {
                return;
            }
            let ask = dialogs::Export {
                name: &open.name,
                count: sounds.len(),
                sampler,
                folder: folder.clone(),
                channels: settings::export_channels(),
                pattern: sampler.project_template(open.kind),
                library: &w.db,
            };
            let Some((into, channels)) = dialogs::export(&w.window, ask).await else { return };
            // (The suggested folder isn't saved as the user's choice: next time the sampler's card may be in the
            // computer, and is then suggested.)
            if into != folder {
                settings::set_export_folder(sampler, &into);
            }
            settings::set_export_channels(channels);
            let (name, library) = (open.name.clone(), w.db.clone());
            let make = move || export::Destination::create(&into, &name, open.kind, sampler, &library);
            let place = match gio::spawn_blocking(make).await {
                Ok(Ok(place)) => place,
                Ok(Err(e)) => return w.tell(&t!("error.file", name = open.name, error = e)),
                Err(_) => return,
            };
            let folder = place.folder.clone();
            // An export inside a library folder is left out of the library, for its sounds are there already. That is
            // done before any file is written, so that the scanner doesn't find them.
            let roots = library::roots(&w.conn).unwrap_or_default();
            let left_out = export::path_in_library(&folder, &roots);
            if let Some(folder) = &left_out {
                w.scanner.send(ScannerCommand::LeaveOut(folder.clone()));
            }
            let work = move |stop: &AtomicBool, tell: &(dyn Fn(Progress) + Sync)| {
                let text = t!("export.working", name = open.name);
                let mut progress =
                    |now: usize, of: usize| tell((text.clone(), now as f64 / of.max(1) as f64));
                export::export_sounds(&sounds, place, channels, stop, &mut progress)
            };
            let done = w.work(work).await;
            if done.as_ref().is_none_or(|d| d.sound_count == 0) {
                // (Only if it is empty: it can have sounds, if the window was closed meanwhile.)
                let _ = std::fs::remove_dir(&folder);
                if let Some(folder) = left_out.filter(|_| !folder.exists()) {
                    w.scanner.send(ScannerCommand::TakeBackIn(folder));
                }
            }
            let Some(done) = done else { return };
            w.tell_exported(&done);
        });
    }

    /// The sounds of the open kit or pack, each with its number.
    fn open_sounds(&self) -> Vec<(i64, PathBuf)> {
        self.panel.items.borrow().iter().map(|i| (i.position, i.path.clone())).collect()
    }

    /// Sends the sounds of the open kit or pack to its sampler, if that can receive them and the user says yes.
    pub(super) fn send(self: &This) {
        let Some(open) = self.panel.open.borrow().clone() else { return };
        let Some(link) = open.sampler.connection() else { return };
        let sounds = self.open_sounds();
        if self.tells_busy() || sounds.is_empty() {
            return;
        }
        let w = self.clone();
        glib::spawn_future_local(async move {
            let sampler = open.sampler;
            // (The program that sends may need the sampler's MIDI port for itself, so Digistiph lets go of it.)
            let _pause = w.midi.get().map(|m| m.pause());
            let check = move || sampler.connection().map_or(Ok(()), |link| link.check_connected());
            if let Ok(Err(e)) = gio::spawn_blocking(check).await {
                return w.tell(&e.to_string());
            }
            // (Asked twice while it looked.)
            if w.window.visible_dialog().is_some() {
                return;
            }
            let channels = settings::export_channels();
            let Some(channels) = dialogs::send(
                &w.window,
                &open.name,
                sampler,
                link.confirmation_text(sounds.len()),
                sounds.len(),
                channels,
            )
            .await
            else {
                return;
            };
            settings::set_export_channels(channels);
            let name = open.name.clone();
            let work = move |stop: &AtomicBool,
                             tell: &(dyn Fn(Progress) + Sync)|
                  -> Option<Result<SendResult, Fault>> {
                let text = t!("send.working", name = name, sampler = sampler.name());
                let mut progress =
                    |now: usize, of: usize| tell((text.clone(), now as f64 / of.max(1) as f64));
                let place = glib::user_cache_dir().join("digistiph");
                let link = sampler.connection()?;
                Some(link.send_sounds(&sounds, &name, channels, &place, stop, &mut progress))
            };
            match w.work(work).await.flatten() {
                Some(Ok(sent)) => w.tell_sent(&sent, sampler),
                Some(Err(e)) => w.tell(&t!("error.file", name = open.name, error = e)),
                None => {}
            }
        });
    }

    fn tell_sent(self: &This, sent: &SendResult, sampler: Sampler) {
        if sent.was_stopped {
            self.tell(&tn!("send.stopped", sent.sound_count, folder = sent.folder, sampler = sampler.name()));
        } else if sent.sound_count > 0 {
            self.tell(&tn!("send.done", sent.sound_count, folder = sent.folder, sampler = sampler.name()));
        }
        self.tell_failed(&t!("send.failed_heading"), &sent.failed);
    }

    fn tell_failed(&self, heading: &str, failed: &[(String, String)]) {
        if !failed.is_empty() {
            let lines: Vec<String> =
                failed.iter().map(|(n, e)| t!("error.file", name = n, error = e)).collect();
            dialogs::tell_all(&self.window, heading, &lines);
        }
    }

    fn tell_exported(self: &This, done: &export::ExportResult) {
        if done.sound_count > 0 {
            let text = if done.was_stopped {
                tn!("export.stopped", done.sound_count)
            } else {
                tn!("export.done", done.sound_count)
            };
            let toast = adw::Toast::builder().title(text).button_label(t!("export.open")).timeout(12).build();
            let (weak, folder) = (Rc::downgrade(self), done.folder.clone());
            toast.connect_button_clicked(move |_| {
                if let Some(w) = weak.upgrade() {
                    w.launch_folder(&folder);
                }
            });
            self.show_toast(toast);
        }
        self.tell_failed(&t!("export.failed_heading"), &done.failed);
    }

    pub(super) fn launch_folder(&self, folder: &Path) {
        gtk::FileLauncher::new(Some(&gio::File::for_path(folder))).launch(
            Some(&self.window),
            gio::Cancellable::NONE,
            self.tell_if_not_opened(),
        );
    }
}
