//! What the window does with kits and packs.

use std::path::Path;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::{This, Window};
use crate::library::{self, Collection, Item, Kind, SLOTS};
use crate::panel::Act;
use crate::{browse, dialogs, fsx, ui};

/// A folder's name as a kit's: "01. Clean Kit" is "Clean Kit".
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
        self.reload();
    }

    pub(super) fn close_collection(self: &This) {
        self.open.set(None);
        self.panel.open.replace(None);
        self.panel.items.borrow_mut().clear();
        self.panel_split.set_show_sidebar(false);
        self.show();
        self.items().focus();
    }

    /// Shows the open one as it has been read.
    pub(super) fn show_collection(self: &This, read: Option<(Collection, Vec<Item>)>) {
        match read {
            Some((c, items)) => {
                let is_new = self.panel.open_id() != Some(c.id);
                let is_same =
                    *self.panel.items.borrow() == items && self.panel.open.borrow().as_ref() == Some(&c);
                if !is_same {
                    self.panel.show(c, items);
                }
                if is_new {
                    self.panel_split.set_show_sidebar(true);
                }
            }
            // Deleted, or its making was taken back.
            None if self.open.get().is_some() => self.close_collection(),
            None => {}
        }
    }

    /// Asks for the name of a new one, with these sounds in it.
    pub(super) fn new_collection(self: &This, kind: Kind, sounds: Vec<i64>) {
        let (heading, name) = match kind {
            Kind::Kit => (t!("kit.new_kit"), t!("kit.kit")),
            Kind::Pack => (t!("kit.new_pack"), t!("kit.pack")),
        };
        let name = library::free_collection_name(&self.conn, &name).unwrap_or(name);
        let (weak, window) = (Rc::downgrade(self), self.window.clone());
        glib::spawn_future_local(async move {
            let name = dialogs::ask_name(&window, &heading, &name, &t!("kit.create")).await;
            let (Some(name), Some(w)) = (name, weak.upgrade()) else { return };
            w.make_collection(name, kind, sounds);
        });
    }

    /// Makes one with these sounds, and opens it.
    fn make_collection(self: &This, name: String, kind: Kind, sounds: Vec<i64>) {
        let write = move |c: &rusqlite::Connection| {
            let id = library::create_collection(c, &name, kind)?;
            if let Some(id) = id {
                library::add_items(c, id, &sounds, 1)?;
            }
            Ok(id)
        };
        self.change(t!("done.collection"), write, |w, id| match id {
            // (What a change makes is read right after this.)
            Some(id) => w.open.set(Some(id)),
            None => w.tell(&t!("kit.taken")),
        });
    }

    pub(super) fn kit_from_folder(self: &This) {
        let Some(folder) = self.meant_folder() else { return };
        let mut sounds: Vec<_> =
            self.data.borrow().sounds.iter().filter(|s| s.path.parent() == Some(&folder)).cloned().collect();
        browse::sort(&mut sounds, browse::SortBy::Name, false);
        let ids: Vec<i64> = sounds.iter().map(|s| s.id).take(SLOTS as usize).collect();
        let name = kit_name(&folder);
        let name = library::free_collection_name(&self.conn, &name).unwrap_or(name);
        if sounds.len() > ids.len() {
            self.tell(&t!("kit.folder_most", count = sounds.len()));
        }
        self.make_collection(name, Kind::Kit, ids);
    }

    pub(super) fn rename_open(self: &This) {
        let Some(open) = self.meant_collection() else { return };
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

    pub(super) fn delete_open(self: &This) {
        let Some(open) = self.meant_collection() else { return };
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
        let ids = self.chosen_ids();
        if self.panel.open_id().is_none() {
            return self.tell(&t!("kit.open_first"));
        }
        if !ids.is_empty() {
            self.add_sounds(ids, self.panel.place().unwrap_or(1));
        }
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

    /// Adds what is heard to the open kit or pack, or asks for one.
    pub(super) fn add_heard(self: &This) {
        if self.panel.open_id().is_some() {
            let heard = self.heard();
            if !heard.is_empty() {
                self.add_sounds(heard, self.panel.place().unwrap_or(1));
            }
            return;
        }
        let menu = gio::Menu::new();
        let there = gio::Menu::new();
        for c in &self.data.borrow().collections {
            let item = gio::MenuItem::new(Some(&c.name), None);
            item.set_action_and_target_value(Some("win.heard-to"), Some(&c.id.to_variant()));
            there.append_item(&item);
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
        self.pop_up(&menu, button.upcast_ref(), 0.0, 0.0, None);
    }

    /// Adds sounds to a kit or pack that isn't open, and opens it.
    pub(super) fn add_to(self: &This, id: i64, sounds: Vec<i64>) {
        self.open.set(Some(id));
        let write = move |c: &rusqlite::Connection| library::add_items(c, id, &sounds, 1);
        self.change(t!("done.added"), write, move |w, (count, _)| {
            let is_kit = w.data.borrow().collections.iter().any(|c| c.id == id && c.kind == Kind::Kit);
            if count == 0 {
                w.tell(&if is_kit { t!("kit.full") } else { t!("kit.there_already") });
            }
        });
    }

    /// Adds sounds to what is open, in a kit from slot `from` on, where there is room.
    fn add_sounds(self: &This, ids: Vec<i64>, from: i64) {
        let Some(id) = self.panel.open_id() else { return };
        let (is_kit, asked) = (self.panel.is_kit(), ids.len());
        let write = move |c: &rusqlite::Connection| library::add_items(c, id, &ids, from);
        self.change(t!("done.added"), write, move |w, (count, first)| {
            match count {
                0 if is_kit => w.tell(&t!("kit.full")),
                0 => w.tell(&t!("kit.there_already")),
                n if n < asked && is_kit => w.tell(&tn!("kit.not_all", n)),
                _ => {}
            }
            // The next one goes into the slot after.
            if let Some(first) = first.filter(|_| is_kit) {
                w.panel.choose((first + count as i64).min(SLOTS));
            }
        });
    }

    /// Puts the chosen sound in the kit's chosen slot, in place of what is in it.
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
            // One sound dropped on a slot goes there, whatever is in it; several where there is room.
            Act::Drop(sounds, place) => match (&sounds[..], place) {
                ([sound], Some(place)) if self.panel.is_kit() => self.set_slot(place, *sound),
                _ => self.add_sounds(sounds, place.unwrap_or(1)),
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
