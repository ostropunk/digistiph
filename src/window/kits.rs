//! What the window does with kits and packs.

use std::path::Path;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::{This, Window};
use crate::panel::Act;
use crate::{dialogs, items, ui};
use digistiph_core::library::{self, Collection, CollectionItem, CollectionKind, SLOT_COUNT};
use digistiph_core::{browse, fsx, settings};

/// The name for a kit made from this folder: the folder's name without a number before it. "01. Clean Kit" gives
/// "Clean Kit", but "909 Kit" stays.
fn kit_name(folder: &Path) -> String {
    let name = fsx::name_of(folder);
    let short =
        name.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start_matches(['.', '-', '_', ' ']);
    let is_numbered = short.len() < name.len() && name[..name.len() - short.len()].contains(['.', '-', '_']);
    if is_numbered && !short.is_empty() { short.to_owned() } else { name }
}

impl Window {
    /// Opens a kit or pack: it shows once it has been read.
    pub(super) fn open_collection(self: &This, id: i64) {
        self.open.set(Some(id));
        self.read_open();
    }

    /// Reads the kit or pack that is to be open, and shows it.
    pub(super) fn read_open(self: &This) {
        let Some(id) = self.open.get() else { return };
        let (db, weak) = (self.db.clone(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let read = move || {
                let conn = library::open_to_read(&db)?;
                let open = library::collections(&conn)?.into_iter().find(|c| c.id == id);
                open.map(|c| library::collection_items(&conn, id).map(|items| (c, items))).transpose()
            };
            let read = gio::spawn_blocking(read).await;
            // The user has opened another kit or pack in the meantime, or closed this one.
            let Some(w) = weak.upgrade().filter(|w| w.open.get() == Some(id)) else { return };
            match read {
                Ok(Ok(read)) => {
                    w.show_collection(read);
                    w.show_open(&w.data.borrow().collections);
                }
                Ok(Err(e)) => w.tell(&t!("error.library", error = e)),
                Err(_) => {}
            }
        });
    }

    /// Shows which kit or pack is open in the player, the sidebar and the actions, but not in the panel.
    /// `collections`: all kits and packs in the library.
    pub(super) fn show_open(&self, all: &[Collection]) {
        self.bar.show_add(self.panel.open.borrow().as_ref().map(|c| c.name.as_str()));
        let has_sounds = !self.panel.items.borrow().is_empty();
        self.enable("export", has_sounds);
        self.enable("send", has_sounds && self.panel.can_send());
        self.sidebar.show_collections(all, self.panel.open_id());
    }

    pub(super) fn close_collection(self: &This) {
        self.open.set(None);
        self.panel.open.replace(None);
        self.panel.items.borrow_mut().clear();
        self.prepare_keys();
        self.panel_split.set_show_sidebar(false);
        self.show_open(&self.data.borrow().collections);
        self.items().focus();
    }

    /// Shows this kit or pack in the panel, as it was read from the library. None: it is gone, and is closed.
    pub(super) fn show_collection(self: &This, read: Option<(Collection, Vec<CollectionItem>)>) {
        match read {
            Some((c, items)) => {
                let is_new = self.panel.open_id() != Some(c.id);
                let is_same =
                    *self.panel.items.borrow() == items && self.panel.open.borrow().as_ref() == Some(&c);
                if !is_same {
                    self.panel.show(c, items);
                }
                self.prepare_keys();
                if is_new {
                    self.panel_split.set_show_sidebar(true);
                }
            }
            // It was deleted, or the user undid the making of it.
            None if self.open.get().is_some() => self.close_collection(),
            None => {}
        }
    }

    /// Asks for a name, and then makes a kit or pack with these sounds in it.
    pub(super) fn new_collection(self: &This, kind: CollectionKind, sounds: Vec<i64>) {
        let (heading, name) = match kind {
            CollectionKind::Kit => (t!("kit.new_kit"), t!("kit.kit")),
            CollectionKind::Pack => (t!("kit.new_pack"), t!("kit.pack")),
        };
        let name = library::free_collection_name(&self.conn, &name).unwrap_or(name);
        let (weak, window) = (Rc::downgrade(self), self.window.clone());
        glib::spawn_future_local(async move {
            let name = dialogs::ask_name(&window, &heading, &name, &t!("kit.create")).await;
            let (Some(name), Some(w)) = (name, weak.upgrade()) else { return };
            w.make_collection(name, kind, sounds);
        });
    }

    /// Makes a kit or pack with these sounds in it, and opens it.
    fn make_collection(self: &This, name: String, kind: CollectionKind, sounds: Vec<i64>) {
        let (asked, sampler) = (sounds.len(), settings::last_sampler());
        let write = move |c: &rusqlite::Connection| {
            let Some(id) = library::create_collection(c, &name, kind, sampler)? else { return Ok(None) };
            Ok(Some((id, library::add_items(c, id, &sounds, 1)?.0)))
        };
        self.change(t!("done.collection"), write, move |w, made| match made {
            // (The library is read again right after this, and then the new kit or pack shows.)
            Some((id, count)) => {
                w.open.set(Some(id));
                w.tell_added(kind == CollectionKind::Kit, asked, count);
            }
            None => w.tell(&t!("kit.taken")),
        });
    }

    /// Tells the user if some of the sounds weren't added: a kit was full, or a pack had all of them already.
    fn tell_added(self: &This, is_kit: bool, asked: usize, count: usize) {
        match count {
            n if n == asked => {}
            0 if is_kit => self.tell(&t!("kit.full")),
            0 => self.tell(&t!("kit.there_already")),
            n if is_kit => self.tell(&tn!("kit.not_all", n)),
            _ => {}
        }
    }

    pub(super) fn kit_from_folder(self: &This, folder: &Path) {
        let mut sounds: Vec<_> =
            self.data.borrow().sounds.iter().filter(|s| s.path.parent() == Some(folder)).cloned().collect();
        browse::sort_sounds(&mut sounds, browse::SortBy::Name, false);
        // (From a group only one sound is added: the one that plays for the group.)
        let mut rows = self.rows(&self.data.borrow(), &browse::Filter::default(), sounds);
        rows.retain(|row| !matches!(row, items::Item::Part(_)));
        let ids: Vec<i64> =
            rows.iter().filter_map(|r| r.sound()).map(|s| s.id).take(SLOT_COUNT as usize).collect();
        let name = kit_name(folder);
        let name = library::free_collection_name(&self.conn, &name).unwrap_or(name);
        if rows.len() > ids.len() {
            self.tell(&t!("kit.folder_most", count = rows.len()));
        }
        self.make_collection(name, CollectionKind::Kit, ids);
    }

    fn collection(&self, id: i64) -> Option<Collection> {
        self.data.borrow().collections.iter().find(|c| c.id == id).cloned()
    }

    pub(super) fn rename_collection(self: &This, id: i64) {
        let Some(open) = self.collection(id) else { return };
        let (weak, window) = (Rc::downgrade(self), self.window.clone());
        glib::spawn_future_local(async move {
            let heading = t!("kit.rename_title", name = open.name);
            let name = dialogs::ask_name(&window, &heading, &open.name, &t!("common.rename")).await;
            let (Some(name), Some(w)) = (name, weak.upgrade()) else { return };
            let write = move |c: &rusqlite::Connection| library::rename_collection(c, open.id, &name);
            w.change(t!("done.collection_renamed"), write, |w, done| {
                if !done {
                    w.tell(&t!("kit.taken"));
                }
            });
        });
    }

    pub(super) fn delete_collection(self: &This, id: i64) {
        let Some(open) = self.collection(id) else { return };
        let (weak, window) = (Rc::downgrade(self), self.window.clone());
        glib::spawn_future_local(async move {
            let heading = t!("kit.delete_title", name = open.name);
            let (body, button) = (t!("kit.delete_body"), t!("common.delete"));
            let is_sure = ui::confirm(&window, &heading, &body, &button).await;
            let (true, Some(w)) = (is_sure, weak.upgrade()) else { return };
            let what = t!("done.collection_deleted", name = open.name);
            let said = what.clone();
            w.change(
                what,
                move |c| library::delete_collection(c, open.id),
                move |w, ()| {
                    w.toast(&said, Some((&t!("common.undo"), "win.undo")));
                },
            );
        });
    }

    pub(super) fn add_to_open(self: &This) {
        let Some(id) = self.panel.open_id() else { return self.tell(&t!("kit.open_first")) };
        self.add_sounds(id, self.chosen_ids(), self.panel.place().unwrap_or(1));
    }

    /// The sounds that the button by the player adds: those that are chosen if they are several, else the one in
    /// the player.
    pub(super) fn heard(&self) -> Vec<i64> {
        let chosen = self.chosen_ids();
        if chosen.len() > 1 {
            return chosen;
        }
        let Some(path) = self.bar.current() else { return vec![] };
        self.data.borrow().sounds.iter().filter(|s| s.path == path).map(|s| s.id).collect()
    }

    /// Adds the chosen sounds, or the one in the player, to the open kit or pack. If none is open, a menu asks
    /// which one, or whether to make a new one.
    pub(super) fn add_heard(self: &This) {
        if let Some(id) = self.panel.open_id() {
            return self.add_sounds(id, self.heard(), self.panel.place().unwrap_or(1));
        }
        let menu = gio::Menu::new();
        let there = gio::Menu::new();
        for c in &self.data.borrow().collections {
            there.append(Some(&c.name), Some(&ui::action_on("win.heard-to", &c.id)));
        }
        menu.append_section(None, &there);
        menu.append_section(
            None,
            &ui::menu(&[
                (t!("menu.new_kit"), "win.heard-to-new-kit"),
                (t!("menu.new_pack"), "win.heard-to-new-pack"),
            ]),
        );
        let button = &self.bar.add;
        self.pop_up(&menu, button.upcast_ref(), 0.0, 0.0);
    }

    /// Adds sounds to a kit or pack, and opens it if it isn't open. In a kit they go into the empty slots, first
    /// those from slot `from` on and then those before it. In a pack they go last.
    pub(super) fn add_sounds(self: &This, id: i64, sounds: Vec<i64>, from: i64) {
        let Some(is_kit) = self.collection(id).map(|c| c.kind == CollectionKind::Kit) else { return };
        if sounds.is_empty() {
            return;
        }
        let (was_open, asked) = (self.panel.open_id() == Some(id), sounds.len());
        self.open.set(Some(id));
        let write = move |c: &rusqlite::Connection| library::add_items(c, id, &sounds, from);
        self.change(t!("done.added"), write, move |w, (count, next)| {
            w.tell_added(is_kit, asked, count);
            if let Some(next) = next.filter(|_| was_open) {
                w.panel.choose(next);
            }
        });
    }

    /// Puts the chosen sound in the kit's chosen slot, in place of what is there. If a pack is open, adds the
    /// chosen sounds to it instead.
    pub(super) fn put_in_slot(self: &This) {
        let Some(sound) = self.chosen_ids().first().copied() else { return };
        if self.panel.open_id().is_none() {
            return self.tell(&t!("kit.open_first"));
        }
        match self.panel.place() {
            _ if !self.panel.is_kit() => self.add_to_open(),
            Some(place) => self.set_slot(place, sound),
            None => self.tell(&t!("kit.no_slot")),
        }
    }

    fn set_slot(self: &This, place: i64, sound: i64) {
        let Some(id) = self.panel.open_id() else { return };
        self.change(t!("done.added"), move |c| library::set_slot(c, id, place, sound), |_, ()| ());
    }

    pub(super) fn act(self: &This, act: Act) {
        let Some(id) = self.panel.open_id() else { return };
        match act {
            Act::Play(path) => self.hear_sound(&path, true),
            Act::Choose(path) => self.hear_sound(&path, self.is_on("play-at-once")),
            Act::PlayOrStop => self.play_or_stop(),
            Act::Remove(place) => {
                self.change(t!("done.removed"), move |c| library::remove_item(c, id, place), |_, ()| ());
            }
            Act::Swap(from, to) if from != to => {
                let write = move |c: &rusqlite::Connection| library::swap_items(c, id, from, to);
                self.change(t!("done.moved"), write, move |w, ()| w.panel.choose(to));
            }
            Act::Swap(..) => {}
            Act::For(sampler) => {
                // (Shown at once, for the user may export right after this. If it can't be saved, the panel goes
                // back to the old sampler when the library is read again.)
                self.panel.show_sampler(sampler);
                self.show_open(&self.data.borrow().collections);
                let write = move |c: &rusqlite::Connection| library::set_collection_sampler(c, id, sampler);
                // The next new kit or pack is for this sampler too.
                self.change(t!("done.sampler"), write, move |_, ()| settings::set_last_sampler(sampler));
            }
            // One sound dropped on a slot goes there, whatever is in it; several where there is room.
            Act::Drop(sounds, place) => match (&sounds[..], place) {
                ([sound], Some(place)) if self.panel.is_kit() => self.set_slot(place, *sound),
                _ => self.add_sounds(id, sounds, place.unwrap_or(1)),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn kit_names() {
        let of = |s: &str| super::kit_name(std::path::Path::new(s));
        assert_eq!(of("/x/01. Clean Kit"), "Clean Kit");
        assert_eq!(of("/x/03_Dirt"), "Dirt");
        assert_eq!(of("/x/909 Kit"), "909 Kit");
        assert_eq!(of("/x/808"), "808");
        assert_eq!(of("/x/Lo Kit"), "Lo Kit");
    }
}
