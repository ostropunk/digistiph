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
use crate::dialogs::{self, FolderAction};
use crate::ui;
use digistiph_core::library::{CollectionKind, ZipState};
use digistiph_core::samplers::{AnyError, Sampler, SendResult, SoundsToSend};
use digistiph_core::scanner::ScannerCommand;
use digistiph_core::{export, fsx, library, settings, zips};

/// How far the work has come: the text to show, and how much is done, from 0 to 1.
type Progress = (String, f64);

/// The disks that packs would be unpacked on, and how much room they have.
#[derive(Default)]
struct Disks {
    /// The number of the disk that each zip file's pack goes to.
    disk_by_zip: HashMap<PathBuf, u64>,
    free_bytes_by_disk: HashMap<u64, u64>,
}

impl Disks {
    fn for_zips(zips: &[library::WaitingZip]) -> Disks {
        use std::os::unix::fs::MetadataExt;
        let mut disks = Disks::default();
        for zip in zips {
            let Ok(disk) = zip.parent_folder().metadata().map(|metadata| metadata.dev()) else { continue };
            disks.disk_by_zip.insert(zip.path.clone(), disk);
            if let std::collections::hash_map::Entry::Vacant(entry) = disks.free_bytes_by_disk.entry(disk)
                && let Some(free_bytes) = zips::free_disk_bytes(zip.parent_folder())
            {
                entry.insert(free_bytes);
            }
        }
        disks
    }

    fn tightest_room(&self, zips: &[&library::WaitingZip]) -> Option<zips::Room> {
        zips::tightest_room(
            zips.iter().filter_map(|zip| Some((*self.disk_by_zip.get(&zip.path)?, zip.unpacked_bytes))),
            &self.free_bytes_by_disk,
        )
    }
}

/// The folder to suggest for an export for this sampler: the one that was chosen last, or else the sampler's memory
/// card if it is in the computer, or else the user's music folder.
async fn suggested_export_folder(sampler: Sampler) -> PathBuf {
    let find_folder = move || {
        let last_folder = settings::export_folder(sampler).filter(|folder| folder.is_dir());
        last_folder.or_else(|| sampler.find_card())
    };
    // (A disk on the network can take its time.)
    let found = gio::spawn_blocking(find_folder).await.ok().flatten();
    found.or_else(|| glib::user_special_dir(glib::UserDirectory::Music)).unwrap_or_else(glib::home_dir)
}

impl Window {
    /// Runs `work` on another thread, and shows in the work bar how far it has come. Gives None if other work is
    /// going on, or if the user closes the window before it is done.
    async fn run_in_background<T: Send + 'static>(
        self: &This,
        work: impl FnOnce(&AtomicBool, &(dyn Fn(Progress) + Sync)) -> T + Send + 'static,
    ) -> Option<T> {
        if self.report_if_busy() {
            return None;
        }
        self.is_working.set(true);
        let stop_flag = Arc::new(AtomicBool::new(false));
        self.stop_flag.replace(stop_flag.clone());
        self.work_label.set_text("");
        self.work_progress_bar.set_fraction(0.0);
        self.work_progress_bar.set_visible(true);
        self.work_stop_button.set_visible(true);
        self.work_bar.set_reveal_child(true);
        // (If progress comes faster than it can be shown, some of it is skipped.)
        let (progress_sender, progress_receiver) = async_channel::bounded::<Progress>(4);
        let task = gio::spawn_blocking(move || {
            work(&stop_flag, &|progress| drop(progress_sender.try_send(progress)))
        });
        while let Ok((text, fraction)) = progress_receiver.recv().await {
            self.work_label.set_text(&text);
            self.work_progress_bar.set_fraction(fraction);
        }
        let result = task.await;
        self.is_working.set(false);
        self.work_bar.set_reveal_child(false);
        if self.is_closing.get() {
            self.window.close();
            return None;
        }
        self.announce_zips();
        result.ok()
    }

    /// Whether other work is going on. If it is, tells the user, for only one can run at a time.
    fn report_if_busy(&self) -> bool {
        let is_busy = self.is_working.get();
        if is_busy {
            self.show_message(&t!("window.busy"));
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
        dialogs::show_folders(
            &self.window,
            &roots,
            &left_out,
            settings::packs_folder().as_deref(),
            move |action| {
                let Some(w) = weak.upgrade() else { return };
                match action {
                    FolderAction::Add => w.add_folder(),
                    FolderAction::Remove(path) => w.remove_folder(path),
                    FolderAction::TakeBack(path) => w.scanner.send(ScannerCommand::TakeBackIn(path)),
                    FolderAction::ChangePackFolder => {
                        glib::spawn_future_local(async move {
                            let current_folder = settings::packs_folder();
                            let title = t!("folders.packs_change");
                            if let Some(path) =
                                dialogs::choose_folder(&w.window, &title, current_folder.as_deref()).await
                            {
                                settings::set_packs_folder(&path);
                            }
                        });
                    }
                }
            },
        );
    }

    fn remove_folder(self: &This, path: PathBuf) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            let title = t!("folders.remove_title", name = fsx::name_of(&path));
            let (body, button) = (t!("folders.remove_body"), t!("folders.remove_button"));
            if ui::confirm_removal(&w.window, &title, &body, &button).await {
                w.scanner.send(ScannerCommand::RemoveRoot(path));
            }
        });
    }

    /// The folder where packs are unpacked. Asks the user if it isn't chosen yet or is gone. None: the user
    /// cancelled.
    async fn packs_folder_or_ask(self: &This) -> Option<PathBuf> {
        if let Some(folder) = settings::packs_folder().filter(|folder| folder.is_dir()) {
            return Some(folder);
        }
        let dialog = adw::AlertDialog::new(Some(&t!("zip.folder_title")), Some(&t!("zip.folder_body")));
        if !ui::ask_yes_no(&dialog, &self.window, &t!("zip.folder_choose"), false).await {
            return None;
        }
        let path = dialogs::choose_folder(&self.window, &t!("zip.folder_title"), None).await?;
        settings::set_packs_folder(&path);
        Some(path)
    }

    pub(super) fn add_zips(self: &This) {
        if self.report_if_busy() || self.is_handling_zips.replace(true) {
            return;
        }
        let w = self.clone();
        glib::spawn_future_local(async move {
            w.choose_and_unpack_zips().await;
            w.is_handling_zips.set(false);
            w.announce_zips();
        });
    }

    /// Lets the user choose zip files, and unpacks them. None: the user cancelled.
    async fn choose_and_unpack_zips(self: &This) -> Option<()> {
        let dialog = dialogs::file_chooser(&t!("zip.choose"), &t!("zip.files"), "zip");
        if let Some(downloads) = glib::user_special_dir(glib::UserDirectory::Downloads) {
            dialog.set_initial_folder(Some(&gio::File::for_path(downloads)));
        }
        let files = dialog.open_multiple_future(Some(&self.window)).await.ok()?;
        let zips: Vec<PathBuf> = files.iter::<gio::File>().flatten().filter_map(|file| file.path()).collect();
        if zips.is_empty() {
            return None;
        }
        let packs_folder = self.packs_folder_or_ask().await?;
        let is_in_library = library::roots(&self.conn)
            .is_ok_and(|roots| roots.iter().any(|root| packs_folder.starts_with(root)));
        let unpack_jobs = zips.into_iter().map(|zip| (zip, packs_folder.clone())).collect();
        if self.unpack_zips(unpack_jobs).await && !is_in_library {
            self.scanner.send(ScannerCommand::AddRoot(packs_folder));
        }
        Some(())
    }

    /// Shows a line above the sounds if there are packs in zip files to unpack, and asks about those that are new.
    pub(super) fn announce_zips(self: &This) {
        let (count, has_new) = {
            let zips = &self.data.borrow().zips;
            (zips.len(), zips.iter().any(|zip| zip.is_new))
        };
        let is_busy = self.is_working.get() || self.is_handling_zips.get();
        self.zip_banner.set_title(&tn!("zip.waiting", count));
        self.zip_banner.set_revealed(count > 0 && !is_busy);
        // (While files keep coming, or the user is in the middle of something, it can wait.)
        if has_new && !is_busy && self.are_folders_settled.get() && self.window.visible_dialog().is_none() {
            self.ask_about_zips();
        } else if !is_busy && self.are_folders_settled.get() {
            self.ask_about_updates();
        }
    }

    /// Asks which of the packs in zip files are to be unpacked, and does it.
    pub(super) fn ask_about_zips(self: &This) {
        let zips = self.data.borrow().zips.clone();
        if zips.is_empty() || self.is_working.get() || self.is_handling_zips.replace(true) {
            return;
        }
        self.zip_banner.set_revealed(false);
        let w = self.clone();
        glib::spawn_future_local(async move {
            // (A disk may be asleep, or on the network.)
            let zips_to_check = zips.clone();
            let disks =
                gio::spawn_blocking(move || Disks::for_zips(&zips_to_check)).await.unwrap_or_default();
            let wanted_zips =
                dialogs::ask_unpack(&w.window, &zips, move |chosen_zips| disks.tightest_room(chosen_zips))
                    .await;
            let state_of = |zip: &library::WaitingZip| match &wanted_zips {
                None => ZipState::Later,
                // (It counts as put off until it has been unpacked.)
                Some(wanted_zips) if wanted_zips.contains(&zip.path) => ZipState::Later,
                Some(_) => ZipState::Unwanted,
            };
            w.save_zip_states(zips.iter().map(|zip| (zip.path.clone(), state_of(zip))).collect()).await;
            let unpack_jobs: Vec<(PathBuf, PathBuf)> = zips
                .iter()
                .filter(|zip| wanted_zips.as_ref().is_some_and(|paths| paths.contains(&zip.path)))
                .map(|zip| (zip.path.clone(), zip.parent_folder().to_path_buf()))
                .collect();
            if !unpack_jobs.is_empty() {
                w.unpack_zips(unpack_jobs).await;
            }
            w.is_handling_zips.set(false);
            w.reload_library();
        });
    }

    async fn save_zip_states(self: &This, states: Vec<(PathBuf, ZipState)>) {
        if let Err(e) = self.writer.run(move |conn| library::save_zip_states(conn, &states)).await {
            self.show_message(&t!("error.library", error = e));
        }
    }

    /// Unpacks packs. Each job is a zip file, and the folder where the pack's own folder is made. Gives whether
    /// there are packs in those folders now, also if they were unpacked earlier.
    async fn unpack_zips(self: &This, unpack_jobs: Vec<(PathBuf, PathBuf)>) -> bool {
        self.zip_banner.set_revealed(false);
        let work = move |should_stop: &AtomicBool, report_progress: &(dyn Fn(Progress) + Sync)| {
            let progress = |zip: &Path, fraction: f64| {
                report_progress((t!("zip.unpacking", name = fsx::name_of(zip)), fraction))
            };
            zips::unpack_all(&unpack_jobs, should_stop, &progress)
        };
        let Some(unpack_result) = self.run_in_background(work).await else {
            // (If the user closed the window, some packs may have been unpacked.)
            return self.is_closing.get();
        };
        let count = unpack_result.unpacked.len();
        if count > 0 {
            self.save_zip_states(
                unpack_result.unpacked.into_iter().map(|zip| (zip, ZipState::Unpacked)).collect(),
            )
            .await;
            self.scanner.send(ScannerCommand::Scan);
            self.show_message(&tn!("zip.done", count));
        }
        let failed: Vec<(String, String)> =
            unpack_result.failed.iter().map(|(zip, e)| (fsx::name_of(zip), e.to_string())).collect();
        self.report_failures(&t!("zip.done_heading"), &failed);
        count > 0 || unpack_result.failed.iter().any(|(_, e)| matches!(e, zips::Error::AlreadyUnpacked(..)))
    }

    pub(super) fn export_open_collection(self: &This) {
        let Some(collection) = self.panel.open_collection.borrow().clone() else { return };
        if self.report_if_busy() {
            return;
        }
        let sounds = self.sounds_in_open_collection();
        if sounds.is_empty() {
            return self.show_message(&t!("export.nothing"));
        }
        let w = self.clone();
        glib::spawn_future_local(async move {
            let sampler = collection.sampler;
            let suggested_folder = suggested_export_folder(sampler).await;
            // (The user may have asked for the export twice while the folder was being looked for.)
            if w.window.visible_dialog().is_some() {
                return;
            }
            let question = dialogs::ExportQuestion {
                name: &collection.name,
                sound_count: sounds.len(),
                sampler,
                kit_file: sampler.kit_file().filter(|_| collection.kind == CollectionKind::Kit),
                start_folder: suggested_folder.clone(),
                channels: settings::export_channel_mode(),
                template: sampler.project_template(collection.kind),
                library_path: &w.db_path,
            };
            let Some((target_folder, channels)) = dialogs::ask_export(&w.window, question).await else {
                return;
            };
            // (The suggested folder isn't saved as the user's choice: next time the sampler's card may be in the
            // computer, and is then suggested.)
            if target_folder != suggested_folder {
                settings::set_export_folder(sampler, &target_folder);
            }
            settings::set_export_channel_mode(channels);
            let (name, db_path) = (collection.name.clone(), w.db_path.clone());
            let create_destination = move || {
                export::Destination::create(&target_folder, &name, collection.kind, sampler, &db_path)
            };
            let destination = match gio::spawn_blocking(create_destination).await {
                Ok(Ok(destination)) => destination,
                Ok(Err(e)) => return w.show_message(&t!("error.file", name = collection.name, error = e)),
                Err(_) => return,
            };
            let folder = destination.folder.clone();
            // An export inside a library folder is left out of the library, for its sounds are there already. That is
            // done before any file is written, so that the scanner doesn't find them.
            let roots = library::roots(&w.conn).unwrap_or_default();
            let left_out_folder = export::path_in_library(&folder, &roots);
            if let Some(folder) = &left_out_folder {
                w.scanner.send(ScannerCommand::LeaveOut(folder.clone()));
            }
            let work = move |should_stop: &AtomicBool, report_progress: &(dyn Fn(Progress) + Sync)| {
                let text = t!("export.working", name = collection.name);
                let mut progress = |done_count: usize, total_count: usize| {
                    report_progress((text.clone(), done_count as f64 / total_count.max(1) as f64))
                };
                export::export_sounds(&sounds, destination, channels, should_stop, &mut progress)
            };
            let exported = w.run_in_background(work).await;
            if exported.as_ref().is_none_or(|exported| exported.sound_count == 0) {
                // (Only if it is empty: it can have sounds, if the window was closed meanwhile.)
                let _ = std::fs::remove_dir(&folder);
                if let Some(folder) = left_out_folder.filter(|_| !folder.exists()) {
                    w.scanner.send(ScannerCommand::TakeBackIn(folder));
                }
            }
            let Some(exported) = exported else { return };
            w.report_exported(&exported);
        });
    }

    /// The sounds of the open kit or pack, each with its number.
    fn sounds_in_open_collection(&self) -> Vec<(i64, PathBuf)> {
        self.panel.collection_items.borrow().iter().map(|item| (item.position, item.path.clone())).collect()
    }

    /// Sends the sounds of the open kit or pack to its sampler, if that can receive them and the user says yes.
    pub(super) fn send_open_collection(self: &This) {
        let Some(collection) = self.panel.open_collection.borrow().clone() else { return };
        let Some(link) = collection.sampler.connection() else { return };
        let sounds = self.sounds_in_open_collection();
        if self.report_if_busy() || sounds.is_empty() {
            return;
        }
        let w = self.clone();
        glib::spawn_future_local(async move {
            let sampler = collection.sampler;
            // (The program that sends may need the sampler's MIDI port for itself, so Digistiph lets go of it.)
            let _pause = w.midi.get().map(|midi| midi.pause_listening());
            let check = move || sampler.connection().map_or(Ok(()), |link| link.check_connected());
            if let Ok(Err(e)) = gio::spawn_blocking(check).await {
                return w.show_message(&e.to_string());
            }
            // (The user may have asked to send twice while the sampler was being looked for.)
            if w.window.visible_dialog().is_some() {
                return;
            }
            let question = dialogs::SendQuestion {
                name: &collection.name,
                sound_count: sounds.len(),
                sampler,
                description: link.confirmation_text(sounds.len()),
                channels: settings::export_channel_mode(),
                template: sampler.project_template(collection.kind),
                library_path: &w.db_path,
            };
            let Some(channels) = dialogs::ask_send(&w.window, question).await else { return };
            settings::set_export_channel_mode(channels);
            let to_send = SoundsToSend {
                name: collection.name.clone(),
                kind: collection.kind,
                sounds,
                channel_mode: channels,
                library_path: w.db_path.clone(),
            };
            let work = move |should_stop: &AtomicBool,
                             report_progress: &(dyn Fn(Progress) + Sync)|
                  -> Option<Result<SendResult, AnyError>> {
                let text = t!("send.working", name = to_send.name, sampler = sampler.name());
                let mut progress = |done_count: usize, total_count: usize| {
                    report_progress((text.clone(), done_count as f64 / total_count.max(1) as f64))
                };
                let cache_folder = glib::user_cache_dir().join("digistiph");
                let link = sampler.connection()?;
                Some(link.send_sounds(&to_send, &cache_folder, should_stop, &mut progress))
            };
            match w.run_in_background(work).await.flatten() {
                Some(Ok(sent)) => w.report_sent(&sent, sampler),
                Some(Err(e)) => w.show_message(&t!("error.file", name = collection.name, error = e)),
                None => {}
            }
        });
    }

    fn report_sent(self: &This, sent: &SendResult, sampler: Sampler) {
        if sent.was_stopped && sent.sound_count == 0 {
            self.show_message(&t!("send.stopped_at_once"));
        } else if sent.was_stopped {
            self.show_message(&tn!(
                "send.stopped",
                sent.sound_count,
                place = sent.place,
                sampler = sampler.name()
            ));
        } else if sent.sound_count > 0 {
            self.show_message(&tn!(
                "send.done",
                sent.sound_count,
                place = sent.place,
                sampler = sampler.name()
            ));
        }
        self.report_failures(&t!("send.failed_heading"), &sent.failed);
    }

    fn report_failures(&self, heading: &str, failed: &[(String, String)]) {
        if !failed.is_empty() {
            let lines: Vec<String> =
                failed.iter().map(|(name, e)| t!("error.file", name = name, error = e)).collect();
            dialogs::show_errors(&self.window, heading, &lines);
        }
    }

    fn report_exported(self: &This, exported: &export::ExportResult) {
        if exported.sound_count > 0 {
            let text = if exported.was_stopped {
                tn!("export.stopped", exported.sound_count)
            } else {
                tn!("export.done", exported.sound_count)
            };
            let toast = adw::Toast::builder().title(text).button_label(t!("export.open")).timeout(12).build();
            let (weak, folder) = (Rc::downgrade(self), exported.folder.clone());
            toast.connect_button_clicked(move |_| {
                if let Some(w) = weak.upgrade() {
                    w.open_in_file_manager(&folder);
                }
            });
            self.show_toast(toast);
        }
        self.report_failures(&t!("export.failed_heading"), &exported.failed);
    }

    pub(super) fn open_in_file_manager(&self, folder: &Path) {
        gtk::FileLauncher::new(Some(&gio::File::for_path(folder))).launch(
            Some(&self.window),
            gio::Cancellable::NONE,
            self.open_failure_handler(),
        );
    }
}
