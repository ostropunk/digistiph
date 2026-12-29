//! What takes a while: folders and zip files into the library, and exports. All of it off the window's thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use adw::prelude::*;
use gtk::{gio, glib};

use super::{This, Window};
use crate::dialogs::{self, FolderAct};
use crate::library::ZipState;
use crate::scanner::Command;
use crate::{export, fsx, library, settings, ui, zips};

/// How far something has come: what it is about, and how much is done, 0 to 1.
type Progress = (String, f64);

/// The disks that packs are to be unpacked on.
#[derive(Default)]
struct Disks {
    /// By the zip file.
    of: HashMap<PathBuf, u64>,
    free: HashMap<u64, u64>,
}

impl Disks {
    fn of(zips: &[library::Zip]) -> Disks {
        use std::os::unix::fs::MetadataExt;
        let mut disks = Disks::default();
        for z in zips {
            let Ok(disk) = z.place().metadata().map(|m| m.dev()) else { continue };
            disks.of.insert(z.path.clone(), disk);
            if let std::collections::hash_map::Entry::Vacant(e) = disks.free.entry(disk)
                && let Some(free) = zips::free_room(z.place())
            {
                e.insert(free);
            }
        }
        disks
    }

    fn room(&self, zips: &[&library::Zip]) -> Option<zips::Room> {
        zips::tightest(zips.iter().filter_map(|z| Some((*self.of.get(&z.path)?, z.bytes))), &self.free)
    }
}

impl Window {
    /// Runs `work` on another thread, with the bar showing how far it has come. One at a time.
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
        // (Only the latest matters: what there is no room for is left out.)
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

    /// Whether something is being unpacked or exported; says so, for another has to wait.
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
                w.scanner.send(Command::AddRoot(path));
            }
        });
    }

    pub(super) fn show_folders(self: &This) {
        let left_out = library::left_out(&self.conn).unwrap_or_default();
        let roots = library::roots(&self.conn).unwrap_or_default();
        let weak = Rc::downgrade(self);
        dialogs::folders(&self.window, &roots, &left_out, settings::packs_folder().as_deref(), move |act| {
            let Some(w) = weak.upgrade() else { return };
            match act {
                FolderAct::Add => w.add_folder(),
                FolderAct::Remove(path) => w.remove_folder(path),
                FolderAct::TakeBack(path) => w.scanner.send(Command::TakeBackIn(path)),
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
                w.scanner.send(Command::RemoveRoot(path));
            }
        });
    }

    /// The folder for packs; asked for the first time.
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

    /// Lets the user choose zip files, and unpacks them. None: nothing was chosen.
    async fn choose_zips(self: &This) -> Option<()> {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&t!("zip.files")));
        filter.add_suffix("zip");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder().title(t!("zip.choose")).modal(true).filters(&filters).build();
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
            self.scanner.send(Command::AddRoot(packs));
        }
        Some(())
    }

    /// Tells of packs in zip files in the library's folders, and asks about those that are new.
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
            let state = |z: &library::Zip| match &wanted {
                None => ZipState::Later,
                // (Until it is unpacked.)
                Some(wanted) if wanted.contains(&z.path) => ZipState::Later,
                Some(_) => ZipState::Unwanted,
            };
            w.settle_zips(zips.iter().map(|z| (z.path.clone(), state(z))).collect()).await;
            let all: Vec<(PathBuf, PathBuf)> = zips
                .iter()
                .filter(|z| wanted.as_ref().is_some_and(|w| w.contains(&z.path)))
                .map(|z| (z.path.clone(), z.place().to_path_buf()))
                .collect();
            if !all.is_empty() {
                w.unpack(all).await;
            }
            w.is_asking.set(false);
            w.reload();
        });
    }

    async fn settle_zips(self: &This, all: Vec<(PathBuf, ZipState)>) {
        if let Err(e) = self.writer.run(move |c| library::settle_zips(c, &all)).await {
            self.tell(&t!("error.library", error = e));
        }
    }

    /// Unpacks zip files, each into a folder in the one beside it here. Gives how many could be.
    async fn unpack(self: &This, all: Vec<(PathBuf, PathBuf)>) -> usize {
        self.zip_banner.set_revealed(false);
        let work = move |stop: &AtomicBool, tell: &(dyn Fn(Progress) + Sync)| {
            let progress =
                |zip: &Path, part: f64| tell((t!("zip.unpacking", name = fsx::name_of(zip)), part));
            zips::unpack_many(&all, stop, &progress)
        };
        let Some(out) = self.work(work).await else { return 0 };
        let count = out.done.len();
        if count > 0 {
            self.settle_zips(out.done.into_iter().map(|zip| (zip, ZipState::Done)).collect()).await;
            self.scanner.send(Command::Scan);
            self.tell(&tn!("zip.done", count));
        }
        if !out.failed.is_empty() {
            let line =
                |(zip, e): &(PathBuf, zips::Error)| t!("error.file", name = fsx::name_of(zip), error = e);
            let lines: Vec<String> = out.failed.iter().map(line).collect();
            dialogs::tell_all(&self.window, &t!("zip.done_heading"), &lines);
        }
        count
    }

    pub(super) fn export(self: &This) {
        let Some(open) = self.panel.open.borrow().clone() else { return };
        if self.tells_busy() {
            return;
        }
        let sounds: Vec<(i64, PathBuf)> =
            self.panel.items.borrow().iter().map(|i| (i.position, i.path.clone())).collect();
        if sounds.is_empty() {
            return self.tell(&t!("export.nothing"));
        }
        let w = self.clone();
        glib::spawn_future_local(async move {
            let (folder, channels) = (settings::export_folder(), settings::export_channels());
            let asked = dialogs::export(&w.window, &open.name, sounds.len(), folder, channels).await;
            let Some((into, channels)) = asked else { return };
            settings::set_export_folder(&into);
            settings::set_export_channels(channels);
            let name = open.name.clone();
            let work = move |stop: &AtomicBool, tell: &(dyn Fn(Progress) + Sync)| {
                let text = t!("export.working", name = name);
                let mut progress =
                    |now: usize, of: usize| tell((text.clone(), now as f64 / of.max(1) as f64));
                export::export(&sounds, &into, &name, channels, stop, &mut progress)
            };
            match w.work(work).await {
                Some(Ok(done)) => w.tell_exported(&done),
                Some(Err(e)) => w.tell(&t!("error.file", name = open.name, error = e)),
                None => {}
            }
        });
    }

    fn tell_exported(self: &This, done: &export::Exported) {
        if done.sounds > 0 {
            let text = if done.was_stopped {
                tn!("export.stopped", done.sounds)
            } else {
                tn!("export.done", done.sounds)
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
        if !done.failed.is_empty() {
            let lines: Vec<String> =
                done.failed.iter().map(|(n, e)| t!("error.file", name = n, error = e)).collect();
            dialogs::tell_all(&self.window, &t!("export.failed_heading"), &lines);
        }
    }

    pub(super) fn launch_folder(&self, folder: &Path) {
        gtk::FileLauncher::new(Some(&gio::File::for_path(folder))).launch(
            Some(&self.window),
            gio::Cancellable::NONE,
            |_| {},
        );
    }
}
