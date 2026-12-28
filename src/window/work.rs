//! What takes a while: folders and zip files into the library, and exports. All of it off the window's thread.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use adw::prelude::*;
use gtk::{gio, glib};

use super::{This, Window};
use crate::dialogs::{self, FolderAct};
use crate::scanner::Command;
use crate::{export, fsx, library, settings, ui, zips};

/// How far something has come: what it is about, and how much is done, 0 to 1.
type Progress = (String, f64);

impl Window {
    /// Runs `work` on another thread, with the bar showing how far it has come. One at a time.
    async fn work<T: Send + 'static>(
        self: &This,
        work: impl FnOnce(&AtomicBool, &dyn Fn(Progress)) -> T + Send + 'static,
    ) -> Option<T> {
        if self.is_working.replace(true) {
            return None;
        }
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
        out.ok()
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
        let w = self.clone();
        glib::spawn_future_local(async move {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some(&t!("zip.files")));
            filter.add_suffix("zip");
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let dialog =
                gtk::FileDialog::builder().title(t!("zip.choose")).modal(true).filters(&filters).build();
            if let Some(downloads) = glib::user_special_dir(glib::UserDirectory::Downloads) {
                dialog.set_initial_folder(Some(&gio::File::for_path(downloads)));
            }
            let Ok(files) = dialog.open_multiple_future(Some(&w.window)).await else { return };
            let zips: Vec<PathBuf> = files.iter::<gio::File>().flatten().filter_map(|f| f.path()).collect();
            if zips.is_empty() {
                return;
            }
            let Some(packs) = w.packs_folder().await else { return };
            w.unpack(zips, packs).await;
        });
    }

    async fn unpack(self: &This, all: Vec<PathBuf>, packs: PathBuf) {
        let into = packs.clone();
        let work = move |stop: &AtomicBool, tell: &dyn Fn((String, f64))| {
            let (count, mut done, mut failed) = (all.len() as f64, 0usize, Vec::<String>::new());
            for (i, zip) in all.iter().enumerate() {
                let name = fsx::name_of(zip);
                let text = t!("zip.unpacking", name = name);
                let mut progress = |now: u64, of: u64| {
                    tell((text.clone(), (i as f64 + now as f64 / of.max(1) as f64) / count));
                };
                progress(0, 1);
                match zips::unpack(zip, &into, stop, &mut progress) {
                    Ok(pack) => {
                        gtk::glib::g_debug!("digistiph", "{pack:?}");
                        done += 1;
                    }
                    Err(zips::Error::Stopped) => break,
                    Err(e) => failed.push(t!("error.file", name = name, error = e)),
                }
            }
            (done, failed)
        };
        let Some((done, failed)) = self.work(work).await else { return };
        if done > 0 {
            let is_in = |roots: Vec<PathBuf>| roots.iter().any(|r| packs.starts_with(r));
            let is_known = library::roots(&self.conn).is_ok_and(is_in);
            self.scanner.send(if is_known { Command::Scan } else { Command::AddRoot(packs) });
            self.tell(&tn!("zip.done", done));
        }
        if !failed.is_empty() {
            dialogs::tell_all(&self.window, &t!("zip.done_heading"), &failed);
        }
    }

    pub(super) fn export(self: &This) {
        let Some(open) = self.panel.open.borrow().clone() else { return };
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
            let work = move |stop: &AtomicBool, tell: &dyn Fn((String, f64))| {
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
                    w.open_exported(&folder);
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

    fn open_exported(&self, folder: &Path) {
        gtk::FileLauncher::new(Some(&gio::File::for_path(folder))).launch(
            Some(&self.window),
            gio::Cancellable::NONE,
            |_| {},
        );
    }
}
