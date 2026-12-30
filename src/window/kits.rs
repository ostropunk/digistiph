//! What the window does with kits and packs.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::{This, Window};
use crate::panel::PanelAction;
use crate::{dialogs, ui};
use digistiph_core::groups::SoundRow;
use digistiph_core::library::{self, Collection, CollectionItem, CollectionKind, SLOT_COUNT};
use digistiph_core::ready_kits::{self, FoundKit};
use digistiph_core::{browse, fsx, settings};

/// The name for a kit made from this folder: the folder's name without a number before it. "01. Clean Kit" gives
/// "Clean Kit", but "909 Kit" stays.
fn kit_name_from_folder(folder: &Path) -> String {
    let name = fsx::name_of(folder);
    let unnumbered_name = name
        .trim_start_matches(|character: char| character.is_ascii_digit())
        .trim_start_matches(['.', '-', '_', ' ']);
    let is_numbered = unnumbered_name.len() < name.len()
        && name[..name.len() - unnumbered_name.len()].contains(['.', '-', '_']);
    if is_numbered && !unnumbered_name.is_empty() { unnumbered_name.to_owned() } else { name }
}

impl Window {
    /// Opens a kit or pack: it shows once it has been read.
    pub(super) fn open_collection(self: &This, id: i64) {
        self.wanted_collection_id.set(Some(id));
        self.load_open_collection();
    }

    /// Reads the kit or pack that is to be open, and shows it.
    pub(super) fn load_open_collection(self: &This) {
        let Some(id) = self.wanted_collection_id.get() else { return };
        let (db_path, weak) = (self.db_path.clone(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let read_collection = move || {
                let conn = library::TABLES.open_to_read(&db_path)?;
                let collection =
                    library::collections(&conn)?.into_iter().find(|collection| collection.id == id);
                collection
                    .map(|collection| library::collection_items(&conn, id).map(|items| (collection, items)))
                    .transpose()
            };
            let result = gio::spawn_blocking(read_collection).await;
            // The user has opened another kit or pack in the meantime, or closed this one.
            let Some(w) = weak.upgrade().filter(|w| w.wanted_collection_id.get() == Some(id)) else { return };
            match result {
                Ok(Ok(collection)) => {
                    w.show_collection(collection);
                    w.show_which_collection_is_open(&w.data.borrow().collections);
                }
                Ok(Err(e)) => w.show_message(&t!("error.library", error = e)),
                Err(_) => {}
            }
        });
    }

    /// Shows which kit or pack is open, everywhere but in the panel: on the Add button and in the sidebar. Also turns
    /// the actions for export and sending on or off. `collections`: all kits and packs in the library.
    pub(super) fn show_which_collection_is_open(&self, collections: &[Collection]) {
        self.play_bar.show_add_target(
            self.panel.open_collection.borrow().as_ref().map(|collection| collection.name.as_str()),
        );
        let has_sounds = !self.panel.collection_items.borrow().is_empty();
        self.set_action_enabled("export", has_sounds);
        self.set_action_enabled("send", has_sounds && self.panel.can_send());
        self.sidebar.show_collections(collections, self.panel.open_collection_id());
    }

    pub(super) fn close_collection(self: &This) {
        self.wanted_collection_id.set(None);
        self.panel.open_collection.replace(None);
        self.panel.collection_items.borrow_mut().clear();
        self.load_key_sounds();
        self.panel_split.set_show_sidebar(false);
        self.show_which_collection_is_open(&self.data.borrow().collections);
        self.visible_item_view().focus_chosen_or_first();
    }

    /// Shows this kit or pack in the panel, as it was read from the library. None: it is gone, and is closed.
    pub(super) fn show_collection(self: &This, collection: Option<(Collection, Vec<CollectionItem>)>) {
        match collection {
            Some((collection, items)) => {
                let is_new = self.panel.open_collection_id() != Some(collection.id);
                let is_same = *self.panel.collection_items.borrow() == items
                    && self.panel.open_collection.borrow().as_ref() == Some(&collection);
                if !is_same {
                    self.panel.show_collection(collection, items);
                }
                self.load_key_sounds();
                if is_new {
                    self.panel_split.set_show_sidebar(true);
                }
            }
            // It was deleted, or the user undid the making of it.
            None if self.wanted_collection_id.get().is_some() => self.close_collection(),
            None => {}
        }
    }

    /// Asks for a name, and then makes a kit or pack with these sounds in it.
    pub(super) fn ask_for_new_collection(self: &This, kind: CollectionKind, sound_ids: Vec<i64>) {
        let (heading, name) = match kind {
            CollectionKind::Kit => (t!("kit.new_kit"), t!("kit.kit")),
            CollectionKind::Pack => (t!("kit.new_pack"), t!("kit.pack")),
        };
        let name = library::free_collection_name(&self.conn, &name).unwrap_or(name);
        let (weak, window) = (Rc::downgrade(self), self.window.clone());
        glib::spawn_future_local(async move {
            let name = dialogs::ask_name(&window, &heading, &name, &t!("kit.create")).await;
            let (Some(name), Some(w)) = (name, weak.upgrade()) else { return };
            w.create_collection(name, kind, sound_ids);
        });
    }

    /// Makes a kit or pack with these sounds in it, and opens it.
    fn create_collection(self: &This, name: String, kind: CollectionKind, sound_ids: Vec<i64>) {
        let (requested_count, sampler) = (sound_ids.len(), settings::last_sampler());
        let write = move |conn: &rusqlite::Connection| {
            let Some(id) = library::create_collection(conn, &name, kind, sampler)? else { return Ok(None) };
            Ok(Some((id, library::add_items(conn, id, &sound_ids, 1)?.0)))
        };
        self.change_library(t!("done.collection"), write, move |w, created| match created {
            // (The library is read again right after this, and then the new kit or pack shows.)
            Some((id, added_count)) => {
                w.wanted_collection_id.set(Some(id));
                w.report_sounds_not_added(kind == CollectionKind::Kit, requested_count, added_count);
            }
            None => w.show_message(&t!("kit.taken")),
        });
    }

    /// Tells the user if some of the sounds weren't added: a kit was full, or a pack had all of them already.
    fn report_sounds_not_added(self: &This, is_kit: bool, requested_count: usize, added_count: usize) {
        match added_count {
            added_count if added_count == requested_count => {}
            0 if is_kit => self.show_message(&t!("kit.full")),
            0 => self.show_message(&t!("kit.there_already")),
            added_count if is_kit => self.show_message(&tn!("kit.not_all", added_count)),
            _ => {}
        }
    }

    pub(super) fn create_kit_from_folder(self: &This, folder: &Path) {
        let mut sounds: Vec<_> = self
            .data
            .borrow()
            .sounds
            .iter()
            .filter(|sound| sound.path.parent() == Some(folder))
            .cloned()
            .collect();
        browse::sort_sounds(&mut sounds, browse::SortBy::Name, false);
        // (From a group only one sound is added: the one that plays for the group.)
        let rows = if self.is_action_on("groups") {
            browse::place_multisamples(self.data.borrow().groups.rows(sounds), false)
        } else {
            sounds.into_iter().map(SoundRow::Sound).collect()
        };
        let ids: Vec<i64> = rows.iter().map(|row| row.main_sound().id).take(SLOT_COUNT as usize).collect();
        let name = kit_name_from_folder(folder);
        let name = library::free_collection_name(&self.conn, &name).unwrap_or(name);
        if rows.len() > ids.len() {
            self.show_message(&t!("kit.folder_most", count = rows.len()));
        }
        self.create_collection(name, CollectionKind::Kit, ids);
    }

    /// Adds "Kits in This Pack…" to a menu if `path` is the folder of a pack with ready-made kits, or is in one.
    pub(super) fn add_ready_kits_item(&self, menu: &gio::Menu, path: &Path) {
        let data = self.data.borrow();
        let pack_folder = path.ancestors().find(|folder| data.packs_with_ready_kits.contains_key(*folder));
        if let Some(folder) = pack_folder.and_then(Path::to_str) {
            let item = (t!("menu.ready_kits"), ui::action_name_with("win.ready-kits", &folder));
            menu.append_section(None, &ui::make_menu(&[item]));
        }
    }

    /// Lists the ready-made kits of the pack in `folder`, and makes those that the user chooses.
    pub(super) fn choose_ready_kits(self: &This, folder: PathBuf) {
        let (zip, mut pack_sounds) = {
            let data = self.data.borrow();
            let Some(zip) = data.packs_with_ready_kits.get(&folder).cloned() else { return };
            (zip, data.sounds.clone())
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (zip_name, pack_name) = (fsx::name_of(&zip), fsx::name_of(&folder));
            let find_kits = move || {
                pack_sounds.retain(|sound| sound.path.starts_with(&folder));
                ready_kits::find_kits(&zip, &pack_sounds)
            };
            let kits = gio::spawn_blocking(find_kits).await;
            let Some(w) = weak.upgrade() else { return };
            let mut kits = match kits {
                Ok(Ok(kits)) => kits,
                Ok(Err(e)) => return w.show_message(&t!("error.file", name = zip_name, error = e)),
                Err(_) => return,
            };
            kits.retain(|kit| kit.found_count() > 0);
            if kits.is_empty() {
                return w.show_message(&t!("ready_kits.no_sounds"));
            }
            let kit_counts: Vec<(String, usize, usize)> = kits
                .iter()
                .map(|kit| (kit.kit.name.clone(), kit.sound_ids.len(), kit.found_count()))
                .collect();
            let chosen_indexes = dialogs::ask_ready_kits(&w.window, &pack_name, &kit_counts).await;
            let chosen_kits: Vec<_> = chosen_indexes.into_iter().map(|index| kits[index].clone()).collect();
            if !chosen_kits.is_empty() {
                w.make_ready_kits(chosen_kits);
            }
        });
    }

    /// Makes these kits, and opens the first.
    fn make_ready_kits(self: &This, kits: Vec<FoundKit>) {
        let (kit_count, sampler) = (kits.len(), settings::last_sampler());
        let write = move |conn: &rusqlite::Connection| {
            kits.iter().map(|kit| kit.make(conn, sampler).map(|(id, _)| id)).collect::<Result<Vec<_>, _>>()
        };
        let message = tn!("ready_kits.made", kit_count);
        // (The library is read again right after this, and then the first kit shows.)
        self.change_library(message.clone(), write, move |w, kit_ids| {
            w.wanted_collection_id.set(kit_ids.first().copied());
            w.show_message_with_button(&message, Some((&t!("common.undo"), "win.undo")));
        });
    }

    fn collection(&self, id: i64) -> Option<Collection> {
        self.data.borrow().collections.iter().find(|collection| collection.id == id).cloned()
    }

    pub(super) fn rename_collection(self: &This, id: i64) {
        let Some(collection) = self.collection(id) else { return };
        let (weak, window) = (Rc::downgrade(self), self.window.clone());
        glib::spawn_future_local(async move {
            let heading = t!("kit.rename_title", name = collection.name);
            let name = dialogs::ask_name(&window, &heading, &collection.name, &t!("common.rename")).await;
            let (Some(name), Some(w)) = (name, weak.upgrade()) else { return };
            let write =
                move |conn: &rusqlite::Connection| library::rename_collection(conn, collection.id, &name);
            w.change_library(t!("done.collection_renamed"), write, |w, is_renamed| {
                if !is_renamed {
                    w.show_message(&t!("kit.taken"));
                }
            });
        });
    }

    pub(super) fn delete_collection(self: &This, id: i64) {
        let Some(collection) = self.collection(id) else { return };
        let (weak, window) = (Rc::downgrade(self), self.window.clone());
        glib::spawn_future_local(async move {
            let heading = t!("kit.delete_title", name = collection.name);
            let (body, button) = (t!("kit.delete_body"), t!("common.delete"));
            let is_sure = ui::confirm_removal(&window, &heading, &body, &button).await;
            let (true, Some(w)) = (is_sure, weak.upgrade()) else { return };
            let description = t!("done.collection_deleted", name = collection.name);
            let message = description.clone();
            w.change_library(
                description,
                move |conn| library::delete_collection(conn, collection.id),
                move |w, ()| {
                    w.show_message_with_button(&message, Some((&t!("common.undo"), "win.undo")));
                },
            );
        });
    }

    pub(super) fn add_chosen_to_open_collection(self: &This) {
        let Some(id) = self.panel.open_collection_id() else {
            return self.show_message(&t!("kit.open_first"));
        };
        self.add_sounds(id, self.chosen_sound_ids(), self.panel.chosen_position().unwrap_or(1));
    }

    /// The sounds that the button by the player adds: those that are chosen if they are several, else the one in
    /// the player.
    pub(super) fn sound_ids_to_add(&self) -> Vec<i64> {
        let chosen = self.chosen_sound_ids();
        if chosen.len() > 1 {
            return chosen;
        }
        let Some(path) = self.play_bar.current_path() else { return vec![] };
        self.data.borrow().sounds.iter().filter(|sound| sound.path == path).map(|sound| sound.id).collect()
    }

    /// Adds the chosen sounds, or the one in the player, to the open kit or pack. If none is open, a menu asks
    /// which one, or whether to make a new one.
    pub(super) fn add_to_open_collection_or_ask(self: &This) {
        if let Some(id) = self.panel.open_collection_id() {
            return self.add_sounds(id, self.sound_ids_to_add(), self.panel.chosen_position().unwrap_or(1));
        }
        let menu = gio::Menu::new();
        let collections_menu = gio::Menu::new();
        for collection in &self.data.borrow().collections {
            collections_menu
                .append(Some(&collection.name), Some(&ui::action_name_with("win.heard-to", &collection.id)));
        }
        menu.append_section(None, &collections_menu);
        menu.append_section(
            None,
            &ui::make_menu(&[
                (t!("menu.new_kit"), "win.heard-to-new-kit"),
                (t!("menu.new_pack"), "win.heard-to-new-pack"),
            ]),
        );
        let button = &self.play_bar.add_button;
        self.pop_up_menu(&menu, button.upcast_ref(), 0.0, 0.0);
    }

    /// Adds sounds to a kit or pack, and opens it if it isn't open. In a kit they go into the empty slots, first
    /// those from `first_slot` on and then those before it. In a pack they go last.
    pub(super) fn add_sounds(self: &This, id: i64, sound_ids: Vec<i64>, first_slot: i64) {
        let Some(is_kit) = self.collection(id).map(|collection| collection.kind == CollectionKind::Kit)
        else {
            return;
        };
        if sound_ids.is_empty() {
            return;
        }
        let (was_open, requested_count) = (self.panel.open_collection_id() == Some(id), sound_ids.len());
        self.wanted_collection_id.set(Some(id));
        let write = move |conn: &rusqlite::Connection| library::add_items(conn, id, &sound_ids, first_slot);
        self.change_library(t!("done.added"), write, move |w, (added_count, next_slot)| {
            w.report_sounds_not_added(is_kit, requested_count, added_count);
            if let Some(next_slot) = next_slot.filter(|_| was_open) {
                w.panel.choose_position(next_slot);
            }
        });
    }

    /// Puts the chosen sound in the kit's chosen slot, in place of what is there. If a pack is open, adds the
    /// chosen sounds to it instead.
    pub(super) fn put_chosen_in_slot(self: &This) {
        let Some(sound_id) = self.chosen_sound_ids().first().copied() else { return };
        if self.panel.open_collection_id().is_none() {
            return self.show_message(&t!("kit.open_first"));
        }
        match self.panel.chosen_position() {
            _ if !self.panel.is_kit_open() => self.add_chosen_to_open_collection(),
            Some(slot) => self.set_slot(slot, sound_id),
            None => self.show_message(&t!("kit.no_slot")),
        }
    }

    fn set_slot(self: &This, slot: i64, sound_id: i64) {
        let Some(id) = self.panel.open_collection_id() else { return };
        self.change_library(
            t!("done.added"),
            move |conn| library::set_slot(conn, id, slot, sound_id),
            |_, ()| (),
        );
    }

    pub(super) fn handle_panel_action(self: &This, action: PanelAction) {
        let Some(id) = self.panel.open_collection_id() else { return };
        match action {
            PanelAction::Play(path) => self.play_or_show_sound(&path, true),
            PanelAction::PlayOrShow(path) => {
                self.play_or_show_sound(&path, self.is_action_on("play-at-once"))
            }
            PanelAction::PlayOrStop => self.play_or_stop(),
            PanelAction::Remove(position) => {
                self.change_library(
                    t!("done.removed"),
                    move |conn| library::remove_item(conn, id, position),
                    |_, ()| (),
                );
            }
            PanelAction::Swap(from, to) if from != to => {
                let write = move |conn: &rusqlite::Connection| library::swap_items(conn, id, from, to);
                self.change_library(t!("done.moved"), write, move |w, ()| w.panel.choose_position(to));
            }
            PanelAction::Swap(..) => {}
            PanelAction::SetSampler(sampler) => {
                // (Shown at once, for the user may export right after this. If it can't be saved, the panel goes
                // back to the old sampler when the library is read again.)
                self.panel.show_sampler(sampler);
                self.show_which_collection_is_open(&self.data.borrow().collections);
                let write =
                    move |conn: &rusqlite::Connection| library::set_collection_sampler(conn, id, sampler);
                // The next new kit or pack is for this sampler too.
                self.change_library(t!("done.sampler"), write, move |_, ()| {
                    settings::set_last_sampler(sampler)
                });
            }
            // One sound dropped on a slot goes there, whatever is in it; several where there is room.
            PanelAction::DropSounds(sound_ids, position) => match (&sound_ids[..], position) {
                ([sound_id], Some(slot)) if self.panel.is_kit_open() => self.set_slot(slot, *sound_id),
                _ => self.add_sounds(id, sound_ids, position.unwrap_or(1)),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn kit_name_drops_leading_number() {
        let name_of = |folder: &str| super::kit_name_from_folder(std::path::Path::new(folder));
        assert_eq!(name_of("/x/01. Clean Kit"), "Clean Kit");
        assert_eq!(name_of("/x/03_Dirt"), "Dirt");
        assert_eq!(name_of("/x/909 Kit"), "909 Kit");
        assert_eq!(name_of("/x/808"), "808");
        assert_eq!(name_of("/x/Lo Kit"), "Lo Kit");
    }
}
