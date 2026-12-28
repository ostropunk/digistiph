//! The window: the sidebar, the list, the open kit or pack, and the bar that plays. It holds all sounds in
//! memory; what the user changes is written on a thread, and then everything is read anew, on another.

mod kits;
mod work;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use rusqlite::Connection;

use crate::browse::{self, Filter, SortBy};
use crate::library::{self, Collection, Item, Named, Sound, Undo, Writer, backup};
use crate::list::SoundList;
use crate::panel::Panel;
use crate::playbar::PlayBar;
use crate::scanner::{Command, Event, Scanner};
use crate::sidebar::{Contents, Pick, Sidebar};
use crate::{dialogs, fsx, keys, settings, ui};

/// The most changes that can be taken back.
const MOST_UNDO: usize = 100;

/// Everything the window shows of the library, read at one time.
struct Data {
    sounds: Vec<Arc<Sound>>,
    machines: Vec<Named>,
    tags: Vec<Named>,
    collections: Vec<Collection>,
    roots: Vec<PathBuf>,
    /// The kit or pack that is open, if it is there.
    open: Option<(Collection, Vec<Item>)>,
}

/// `before`: the sounds as they were. What hasn't changed stays the same object, so that the list needn't be
/// made anew.
fn read(db: &Path, sort: (SortBy, bool), open: Option<i64>, before: &[Arc<Sound>]) -> rusqlite::Result<Data> {
    let conn = library::open_to_read(db)?;
    let mut sounds = library::sounds(&conn)?;
    keep_same(before, &mut sounds);
    browse::sort(&mut sounds, sort.0, sort.1);
    let collections = library::collections(&conn)?;
    let open = collections.iter().find(|c| Some(c.id) == open).cloned();
    Ok(Data {
        open: open.map(|c| library::items(&conn, c.id).map(|items| (c, items))).transpose()?,
        sounds,
        machines: library::machines(&conn)?,
        tags: library::tags(&conn)?,
        collections,
        roots: library::roots(&conn)?,
    })
}

pub struct Window {
    pub window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    title: adw::WindowTitle,
    search: gtk::SearchEntry,
    folder_button: gtk::Button,
    show_all: gtk::Button,
    /// How many there are, and what they are narrowed down to.
    count_line: gtk::Box,
    sidebar: Rc<Sidebar>,
    list: Rc<SoundList>,
    /// The list, or why it is empty.
    pages: gtk::Stack,
    panel: Rc<Panel>,
    panel_split: adw::OverlaySplitView,
    bar: Rc<PlayBar>,
    work_bar: gtk::Revealer,
    work_text: gtk::Label,
    work_progress: gtk::ProgressBar,
    work_stop: gtk::Button,
    /// Stops what is being unpacked or exported.
    stop: RefCell<Arc<AtomicBool>>,
    /// Something is being unpacked or exported: the bar is about that, not about a scan.
    is_working: Cell<bool>,
    db: PathBuf,
    /// Only for reading.
    conn: Connection,
    writer: Writer,
    scanner: Scanner,
    data: RefCell<Data>,
    filter: RefCell<Filter>,
    /// The kit or pack that is to be open. (The panel has what has been read of it.)
    open: Cell<Option<i64>>,
    undo: RefCell<Vec<(String, Undo)>>,
    /// The number of the latest reading: one that is overtaken isn't shown.
    reading: Cell<u64>,
    is_damage_told: Cell<bool>,
}

type This = Rc<Window>;

impl Window {
    pub fn new(app: &adw::Application) -> This {
        let db = library::default_path();
        let (conn, failed) = match library::open_to_read(&db) {
            Ok(c) => (c, None),
            Err(e) => (library::open_in_memory().expect("a library in memory"), Some(e)),
        };
        let (scanner, events) = Scanner::start(db.clone());
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Digistiph")
            .default_width(1320)
            .default_height(820)
            .build();
        window.set_size_request(360, 360);
        let title = adw::WindowTitle::new("Digistiph", "");
        let search = gtk::SearchEntry::builder()
            .placeholder_text(t!("window.search"))
            .hexpand(true)
            .search_delay(80)
            .build();
        search.update_property(&[gtk::accessible::Property::Label(&t!("window.search"))]);
        let folder_button = gtk::Button::builder().visible(false).css_classes(["flat"]).build();
        folder_button.set_action_name(Some("win.any-folder"));
        let work_text =
            gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).build();
        let work_progress = gtk::ProgressBar::builder().hexpand(true).valign(gtk::Align::Center).build();
        let work_stop = gtk::Button::builder().label(t!("common.stop")).action_name("win.stop").build();
        let w = Rc::new(Window {
            window,
            toasts: adw::ToastOverlay::new(),
            title,
            search,
            folder_button,
            show_all: gtk::Button::builder()
                .label(t!("window.show_all"))
                .action_name("win.show-all")
                .css_classes(["flat"])
                .build(),
            count_line: gtk::Box::builder()
                .spacing(8)
                .margin_start(12)
                .margin_end(12)
                .margin_top(4)
                .margin_bottom(4)
                .height_request(34)
                .visible(false)
                .build(),
            sidebar: Sidebar::new(),
            list: SoundList::new(),
            pages: gtk::Stack::new(),
            panel: Panel::new(),
            panel_split: adw::OverlaySplitView::builder()
                .sidebar_position(gtk::PackType::End)
                .show_sidebar(false)
                .min_sidebar_width(270.0)
                .max_sidebar_width(360.0)
                .build(),
            bar: PlayBar::new(),
            work_bar: gtk::Revealer::builder().transition_type(gtk::RevealerTransitionType::SlideUp).build(),
            work_text,
            work_progress,
            work_stop,
            stop: RefCell::default(),
            is_working: Cell::new(false),
            writer: Writer::start(db.clone()),
            db,
            conn,
            scanner,
            data: RefCell::new(Data {
                sounds: vec![],
                machines: vec![],
                tags: vec![],
                collections: vec![],
                roots: vec![],
                open: None,
            }),
            filter: RefCell::default(),
            open: Cell::new(None),
            undo: RefCell::default(),
            reading: Cell::new(0),
            is_damage_told: Cell::new(false),
        });
        w.build();
        w.add_actions();
        w.connect();
        let weak = Rc::downgrade(&w);
        glib::spawn_future_local(async move {
            while let Ok(event) = events.recv().await {
                let Some(w) = weak.upgrade() else { return };
                w.hear(event);
            }
        });
        // (Of a damaged one the scanner tells.)
        if let Some(e) = failed.filter(|e| !backup::is_damage(e)) {
            w.tell(&t!("library.couldnt_open", error = e));
        }
        w.reload();
        // The program ends with the window, which nothing else holds.
        let held = RefCell::new(Some(w.clone()));
        w.window.connect_destroy(move |_| drop(held.take()));
        w
    }

    fn build(self: &This) {
        let add = gio::Menu::new();
        add.append_section(
            None,
            &ui::menu(&[(t!("menu.add_folder"), "win.add-folder"), (t!("menu.add_zips"), "win.add-zips")]),
        );
        add.append_section(
            None,
            &ui::menu(&[
                (t!("menu.new_kit"), "win.new-kit"),
                (t!("menu.new_pack"), "win.new-pack"),
                (t!("menu.new_machine"), "win.new-machine"),
            ]),
        );
        let add_button = ui::menu_button("list-add-symbolic", &t!("window.add"), &add);
        let all = gio::Menu::new();
        all.append_section(None, &ui::menu(&[(t!("player.at_once"), "win.play-at-once")]));
        all.append_section(
            None,
            &ui::menu(&[
                (t!("menu.folders"), "win.folders"),
                (t!("menu.shortcuts"), "win.shortcuts"),
                (t!("menu.about"), "win.about"),
            ]),
        );
        let menu_button = ui::menu_button("open-menu-symbolic", &t!("common.menu"), &all);
        // (F10.)
        menu_button.set_primary(true);

        let side_header =
            adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new("Digistiph", "")).build();
        let side = adw::ToolbarView::builder().content(&self.sidebar.widget).build();
        side.add_top_bar(&side_header);
        side_header.pack_start(&add_button);

        let header = adw::HeaderBar::builder().title_widget(&self.search).build();
        header.pack_start(&ui::icon_button("sidebar-show-symbolic", &t!("window.sidebar"), "win.sidebar"));
        header.pack_end(&menu_button);
        header.pack_end(&ui::icon_button("edit-undo-symbolic", &t!("window.undo"), "win.undo"));

        let line = &self.count_line;
        let count = &self.title;
        count.set_halign(gtk::Align::Start);
        count.set_hexpand(true);
        line.append(count);
        line.append(&self.folder_button);
        line.append(&self.show_all);

        let scroll = gtk::ScrolledWindow::builder().child(&self.list.view).vexpand(true).build();
        self.pages.add_named(&scroll, Some("list"));
        let nothing = adw::StatusPage::builder()
            .icon_name("edit-find-symbolic")
            .title(t!("window.nothing_title"))
            .description(t!("window.nothing_body"))
            .build();
        self.pages.add_named(&nothing, Some("nothing"));
        let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
        for (label, action, class) in [
            (t!("menu.add_folder"), "win.add-folder", "suggested-action"),
            (t!("menu.add_zips"), "win.add-zips", "pill"),
        ] {
            buttons.append(
                &gtk::Button::builder().label(label).action_name(action).css_classes(["pill", class]).build(),
            );
        }
        let empty = adw::StatusPage::builder()
            .icon_name("audio-x-generic-symbolic")
            .title(t!("window.empty_title"))
            .description(t!("window.empty_body"))
            .child(&buttons)
            .build();
        self.pages.add_named(&empty, Some("empty"));
        self.pages.set_visible_child_name("list");

        let middle = gtk::Box::new(gtk::Orientation::Vertical, 0);
        middle.append(line);
        middle.append(&self.pages);
        self.toasts.set_child(Some(&middle));
        self.panel_split.set_content(Some(&self.toasts));
        self.panel_split.set_sidebar(Some(&self.panel.widget));

        let work = gtk::Box::builder()
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        work.append(&self.work_text);
        work.append(&self.work_progress);
        work.append(&self.work_stop);
        self.work_bar.set_child(Some(&work));

        let main = adw::ToolbarView::builder()
            .content(&self.panel_split)
            .bottom_bar_style(adw::ToolbarStyle::Raised)
            .build();
        main.add_top_bar(&header);
        main.add_bottom_bar(&self.work_bar);
        main.add_bottom_bar(&self.bar.widget);
        let split = adw::OverlaySplitView::builder()
            .sidebar(&side)
            .content(&main)
            .min_sidebar_width(210.0)
            .max_sidebar_width(270.0)
            .build();
        self.window.set_content(Some(&split));

        let middling =
            adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 1000sp").expect("a condition"));
        middling.add_setter(&self.panel_split, "collapsed", Some(&true.to_value()));
        self.window.add_breakpoint(middling);
        let narrow =
            adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 760sp").expect("a condition"));
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        narrow.add_setter(&self.panel_split, "collapsed", Some(&true.to_value()));
        self.window.add_breakpoint(narrow);

        let provider = gtk::CssProvider::new();
        provider.load_from_string(
            ".digistiph-on { font-weight: bold; background: alpha(currentColor, 0.1); }
             .digistiph-on image { color: @accent_color; }",
        );
        gtk::style_context_add_provider_for_display(
            &gtk::prelude::WidgetExt::display(&self.window),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let s = split.clone();
        let toggle = gio::SimpleAction::new("sidebar", None);
        toggle.connect_activate(move |_, _| s.set_show_sidebar(!s.shows_sidebar()));
        self.window.add_action(&toggle);
    }

    fn add_actions(self: &This) {
        let add = |name: &str, f: fn(&This)| self.window.add_action(&ui::action(name, self, f));
        add("search", |w| {
            w.search.grab_focus();
        });
        add("show-all", |w| {
            w.search.set_text("");
            w.set_filter(Filter::default());
        });
        add("any-folder", |w| {
            let filter = Filter { folder: None, ..w.filter.borrow().clone() };
            w.set_filter(filter);
        });
        add("correct", |w| w.correct());
        add("favourite", |w| w.favourite());
        add("undo", |w| w.take_back());
        add("new-machine", |w| w.edit_machine(None));
        add("add-folder", |w| w.add_folder());
        add("add-zips", |w| w.add_zips());
        add("folders", |w| w.show_folders());
        add("only-folder", |w| w.only_folder());
        add("leave-out", |w| w.leave_out());
        add("open-folder", |w| w.open_folder());
        add("new-kit", |w| w.new_collection(library::Kind::Kit));
        add("new-pack", |w| w.new_collection(library::Kind::Pack));
        add("add-to-open", |w| w.add_to_open());
        add("kit-from-folder", |w| w.kit_from_folder());
        add("rename-kit", |w| w.rename_open());
        add("delete-kit", |w| w.delete_open());
        add("close-kit", |w| w.close_collection());
        add("export", |w| w.export());
        add("stop", |w| w.stop.borrow().store(true, std::sync::atomic::Ordering::Relaxed));
        add("shortcuts", |w| keys::shortcuts_dialog().present(Some(&w.window)));
        add("about", |w| w.about());
        add("close", |w| w.window.close());
        let bar = Rc::downgrade(&self.bar);
        self.window.add_action(&ui::switch_action("repeat", settings::repeats(), move |on| {
            settings::set_repeats(on);
            if let Some(b) = bar.upgrade() {
                b.set_repeats(on);
            }
        }));
        self.window.add_action(&ui::switch_action(
            "play-at-once",
            settings::plays_at_once(),
            settings::set_plays_at_once,
        ));
    }

    fn connect(self: &This) {
        let weak = Rc::downgrade(self);
        self.sidebar.connect_pick(move |pick| {
            if let Some(w) = weak.upgrade() {
                w.pick(pick);
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |s| {
            let Some(w) = weak.upgrade() else { return };
            let filter = Filter { text: s.text().trim().to_owned(), ..w.filter.borrow().clone() };
            w.set_filter(filter);
        });
        // From the search on to what it found.
        let down = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        down.connect_key_pressed(move |_, key, _, _| {
            let Some(w) = weak.upgrade() else { return glib::Propagation::Proceed };
            if key == gdk::Key::Down || key == gdk::Key::Return {
                w.list.focus();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.search.add_controller(down);

        let weak = Rc::downgrade(self);
        self.list.connect_chosen(move || {
            let Some(w) = weak.upgrade() else { return };
            // (Choosing many plays none.)
            if let (1, Some(sound)) = w.list.first_chosen() {
                w.hear_sound(&sound.path, w.is_on("play-at-once"));
            }
        });
        let weak = Rc::downgrade(self);
        self.list.connect_sort(move || {
            let Some(w) = weak.upgrade() else { return };
            let (by, reverse) = w.list.sort();
            browse::sort(&mut w.data.borrow_mut().sounds, by, reverse);
            w.show();
        });
        let weak = Rc::downgrade(self);
        self.list.connect_menu(move |x, y| {
            if let Some(w) = weak.upgrade() {
                w.show_menu(x, y);
            }
        });
        let weak = Rc::downgrade(self);
        self.list.view.connect_activate(move |_, _| {
            let Some(w) = weak.upgrade() else { return };
            if w.panel.open_id().is_some() {
                w.add_to_open();
            } else {
                w.bar.play_again();
            }
        });
        let hears = gtk::EventControllerKey::new();
        hears.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        hears.connect_key_pressed(move |_, key, _, state| {
            use glib::Propagation::{Proceed, Stop};
            let Some(w) = weak.upgrade() else { return Proceed };
            let mods = state & gtk::accelerator_get_default_mod_mask();
            let (none, ctrl) = (gdk::ModifierType::empty(), gdk::ModifierType::CONTROL_MASK);
            match key {
                gdk::Key::space if mods == none => w.play_or_stop(),
                gdk::Key::Return | gdk::Key::KP_Enter if mods == ctrl => w.put_in_slot(),
                gdk::Key::Menu => w.show_menu_at_focus(),
                gdk::Key::F10 if mods == gdk::ModifierType::SHIFT_MASK => w.show_menu_at_focus(),
                _ => return Proceed,
            }
            Stop
        });
        self.list.view.add_controller(hears);

        let weak = Rc::downgrade(self);
        self.panel.connect_act(move |act| {
            if let Some(w) = weak.upgrade() {
                w.act(act);
            }
        });
        let weak = Rc::downgrade(self);
        self.bar.on_error.replace(Some(Box::new(move |text| {
            if let Some(w) = weak.upgrade() {
                w.tell(&text);
            }
        })));
    }

    /// An action that has nothing to do can't be chosen.
    fn enable(&self, action: &str, on: bool) {
        if let Some(a) = self.window.lookup_action(action).and_downcast::<gio::SimpleAction>() {
            a.set_enabled(on);
        }
    }

    fn is_on(&self, action: &str) -> bool {
        self.window.action_state(action).and_then(|s| s.get::<bool>()).unwrap_or(false)
    }

    /// Plays a sound, or only shows it.
    fn hear_sound(&self, path: &Path, plays: bool) {
        if plays { self.bar.play(path) } else { self.bar.show(path) }
    }

    fn play_or_stop(&self) {
        self.bar.play_or_stop();
    }

    pub fn tell(&self, text: &str) {
        self.toast(text, None);
    }

    /// Says something for a while, with a button that runs `action`.
    fn toast(&self, text: &str, button: Option<(&str, &str)>) {
        let toast = adw::Toast::builder().title(glib::markup_escape_text(text)).timeout(6).build();
        if let Some((label, action)) = button {
            toast.set_button_label(Some(label));
            toast.set_action_name(Some(action));
        }
        self.show_toast(toast);
        ui::announce(&self.window, text);
    }

    /// One at a time: the newest takes the place of the one before.
    fn show_toast(&self, toast: adw::Toast) {
        self.toasts.dismiss_all();
        self.toasts.add_toast(toast);
    }

    /// Reads the library anew, off this thread, and shows it.
    fn reload(self: &This) {
        let nr = self.reading.get() + 1;
        self.reading.set(nr);
        let (db, sort, weak) = (self.db.clone(), self.list.sort(), Rc::downgrade(self));
        let (open, before) = (self.open.get(), self.data.borrow().sounds.clone());
        glib::spawn_future_local(async move {
            let read = gio::spawn_blocking(move || read(&db, sort, open, &before)).await;
            let Some(w) = weak.upgrade().filter(|w| w.reading.get() == nr) else { return };
            match read {
                Ok(Ok(mut data)) => {
                    // Another order was chosen meanwhile.
                    let now = w.list.sort();
                    if now != sort {
                        browse::sort(&mut data.sounds, now.0, now.1);
                    }
                    let names = data.machines.iter().map(|m| (m.id, m.name.clone())).collect();
                    w.list.machine_names.replace(names);
                    let open = data.open.take();
                    w.data.replace(data);
                    w.show_collection(open);
                    w.show();
                }
                Ok(Err(e)) if backup::is_damage(&e) => {}
                Ok(Err(e)) => w.tell(&t!("error.library", error = e)),
                Err(_) => {}
            }
        });
    }

    /// Shows what the filter lets through.
    fn show(self: &This) {
        let data = self.data.borrow();
        let filter = self.filter.borrow().clone();
        let shown = browse::show(&data.sounds, &filter);
        let (all, count) = (data.sounds.len(), shown.sounds.len());
        self.title.set_title(&if count == all {
            tn!("count.sounds", all)
        } else {
            tn!("count.shown", count, all = all)
        });
        let page = match (all, count) {
            (0, _) if data.roots.is_empty() => "empty",
            (_, 0) if !filter.is_empty() => "nothing",
            _ => "list",
        };
        self.pages.set_visible_child_name(page);
        self.count_line.set_visible(page != "empty");
        self.show_all.set_visible(!filter.is_empty());
        self.enable("undo", !self.undo.borrow().is_empty());
        self.enable("export", !self.panel.items.borrow().is_empty());
        self.folder_button.set_visible(filter.folder.is_some());
        if let Some(f) = &filter.folder {
            self.folder_button.set_label(&format!("{} ✕", t!("window.only_folder", name = fsx::name_of(f))));
        }
        self.sidebar.show(&Contents {
            filter: &filter,
            counts: &shown.counts,
            all,
            favourites: data.sounds.iter().filter(|s| s.is_favourite).count(),
            collections: &data.collections,
            open: self.panel.open_id(),
            machines: &data.machines,
            tags: &data.tags,
        });
        drop(data);
        self.list.set(shown.sounds);
    }

    fn set_filter(self: &This, filter: Filter) {
        if *self.filter.borrow() != filter {
            self.filter.replace(filter);
            self.show();
        }
    }

    fn pick(self: &This, pick: Pick) {
        let mut filter = self.filter.borrow().clone();
        match pick {
            Pick::All => return WidgetExt::activate_action(&self.window, "win.show-all", None).unwrap_or(()),
            Pick::Favourites => filter.favourites = !filter.favourites,
            Pick::Toggle(facet, value) => {
                if filter.chosen.get(&facet) == Some(&value) {
                    filter.chosen.remove(&facet);
                } else {
                    filter.chosen.insert(facet, value);
                }
            }
            Pick::Open(id) if self.panel.open_id() == Some(id) => return self.close_collection(),
            Pick::Open(id) => return self.open_collection(id),
            Pick::NewMachine => return self.edit_machine(None),
            Pick::EditMachine(id) => return self.edit_machine(Some(id)),
        }
        self.set_filter(filter);
    }

    /// Changes something in the library, so that it can be taken back. `then` gets what came of it.
    fn change<T: Send + 'static>(
        self: &This,
        what: String,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
        then: impl FnOnce(&This, T) + 'static,
    ) {
        let (weak, writer) = (Rc::downgrade(self), self.writer.clone());
        glib::spawn_future_local(async move {
            let done = writer.run(move |c| library::change(c, f)).await;
            let Some(w) = weak.upgrade() else { return };
            match done {
                Ok((out, undo)) => {
                    if !undo.is_empty() {
                        let mut all = w.undo.borrow_mut();
                        all.push((what, undo));
                        if all.len() > MOST_UNDO {
                            all.remove(0);
                        }
                    }
                    then(&w, out);
                    w.reload();
                }
                Err(e) => w.tell(&t!("error.library", error = e)),
            }
        });
    }

    fn take_back(self: &This) {
        let Some((what, undo)) = self.undo.borrow_mut().pop() else { return };
        let (weak, writer) = (Rc::downgrade(self), self.writer.clone());
        glib::spawn_future_local(async move {
            let done = writer.run(move |c| library::undo(c, &undo)).await;
            let Some(w) = weak.upgrade() else { return };
            match done {
                Ok(()) => w.tell(&t!("window.undone", what = what)),
                Err(e) => w.tell(&t!("error.library", error = e)),
            }
            w.reload();
        });
    }

    fn chosen_ids(&self) -> Vec<i64> {
        self.list.chosen().iter().map(|s| s.id).collect()
    }

    fn favourite(self: &This) {
        let chosen = self.list.chosen();
        if chosen.is_empty() {
            return;
        }
        let on = !chosen.iter().all(|s| s.is_favourite);
        let ids: Vec<i64> = chosen.iter().map(|s| s.id).collect();
        self.change(t!("done.favourite"), move |c| library::set_favourite(c, &ids, on), |_, ()| ());
    }

    fn correct(self: &This) {
        let sounds = self.list.chosen();
        if sounds.is_empty() {
            return;
        }
        let ids: Vec<i64> = sounds.iter().map(|s| s.id).collect();
        let (machines, tags, genres) = {
            let data = self.data.borrow();
            let genres: HashSet<String> =
                data.sounds.iter().filter(|s| !s.genre.is_empty()).map(|s| s.genre.to_string()).collect();
            let mut genres: Vec<String> = genres.into_iter().collect();
            genres.sort_by(|a, b| browse::by_name(a, b));
            (data.machines.clone(), data.tags.clone(), genres)
        };
        let weak = Rc::downgrade(self);
        dialogs::correct(&self.window, &sounds, &genres, &machines, &tags, move |c| {
            let Some(w) = weak.upgrade() else { return };
            let has_genre = c.groups.iter().any(|(g, _)| *g == library::Group::Genre);
            let write = move |conn: &Connection| {
                for (group, value) in &c.groups {
                    library::correct(conn, &ids, *group, value.as_deref())?;
                }
                for (machine, on) in &c.machines {
                    library::set_machine(conn, &ids, *machine, *on)?;
                }
                for (tag, on) in &c.tags {
                    library::set_tag(conn, &ids, tag, *on)?;
                }
                Ok(())
            };
            w.change(t!("done.correct"), write, move |w, ()| {
                // A new genre may be in other names too.
                if has_genre {
                    w.scanner.send(Command::Scan);
                }
            });
        });
    }

    fn edit_machine(self: &This, id: Option<i64>) {
        let data = self.data.borrow();
        let now = id.and_then(|id| {
            let name = data.machines.iter().find(|m| m.id == id)?.name.clone();
            let words = library::machine_words(&self.conn, id).ok()?;
            let not = library::not_from_machine(&self.conn, id).ok()?;
            Some(dialogs::MachineNow { id, name, words, not })
        });
        let id = now.as_ref().map(|n| n.id);
        let others: Vec<String> =
            data.machines.iter().filter(|m| Some(m.id) != id).map(|m| m.name.to_lowercase()).collect();
        let is_taken = move |name: &str| others.contains(&name.to_lowercase());
        let (weak, deleting) = (Rc::downgrade(self), Rc::downgrade(self));
        let save = move |a: dialogs::MachineAnswer| {
            let Some(w) = weak.upgrade() else { return };
            let write = move |c: &Connection| library::save_machine(c, id, &a.name, &a.words, &a.yes, &a.no);
            w.change(t!("done.machine"), write, |w, saved| {
                if saved.is_none() {
                    w.tell(&t!("machine.taken"));
                }
                w.scanner.send(Command::Scan);
            });
        };
        let delete = move || {
            let (Some(w), Some(id)) = (deleting.upgrade(), id) else { return };
            w.delete_machine(id);
        };
        dialogs::machine(&self.window, now, data.sounds.clone(), data.roots.clone(), is_taken, save, delete);
    }

    fn delete_machine(self: &This, id: i64) {
        let name = self.data.borrow().machines.iter().find(|m| m.id == id).map(|m| m.name.clone());
        let (Some(name), weak) = (name, Rc::downgrade(self)) else { return };
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            let title = t!("machine.delete_title", name = name);
            let (body, button) = (t!("machine.delete_body"), t!("common.delete"));
            let is_sure = ui::confirm(&window, &title, &body, &button).await;
            let (true, Some(w)) = (is_sure, weak.upgrade()) else { return };
            let mut filter = w.filter.borrow().clone();
            filter.chosen.remove(&browse::Facet::Machine);
            w.set_filter(filter);
            w.change(
                t!("done.machine_deleted"),
                move |c| library::delete_machine(c, id),
                |w, ()| {
                    let undo = t!("common.undo");
                    w.toast(&t!("done.machine_deleted"), Some((&undo, "win.undo")));
                },
            );
        });
    }

    fn show_menu_at_focus(self: &This) {
        let (x, y) = self.list.focus_place();
        self.show_menu(x, y);
    }

    /// The menu of the chosen sounds.
    fn show_menu(self: &This, x: f64, y: f64) {
        if self.list.first_chosen().0 == 0 {
            return;
        }
        let menu = gio::Menu::new();
        let section = |items: &[(String, &str)]| menu.append_section(None, &ui::menu(items));
        section(&[(t!("menu.correct"), "win.correct"), (t!("menu.favourite"), "win.favourite")]);
        if self.panel.open_id().is_some() {
            section(&[(t!("menu.add_to_open"), "win.add-to-open")]);
        }
        section(&[
            (t!("menu.kit_from_folder"), "win.kit-from-folder"),
            (t!("menu.only_folder"), "win.only-folder"),
            (t!("menu.open_folder"), "win.open-folder"),
            (t!("menu.leave_out"), "win.leave-out"),
        ]);
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        popover.set_parent(&self.pages);
        let point = self
            .list
            .view
            .compute_point(&self.pages, &gtk::graphene::Point::new(x as f32, y as f32))
            .unwrap_or_else(|| gtk::graphene::Point::new(40.0, 40.0));
        popover.set_pointing_to(Some(&gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1)));
        // Gone once its action has run; the focus goes back to the list, unless the action asks something.
        let weak = Rc::downgrade(self);
        popover.connect_closed(move |p| {
            let (p, weak) = (p.clone(), weak.clone());
            glib::idle_add_local_once(move || {
                p.unparent();
                if let Some(w) = weak.upgrade().filter(|w| w.window.visible_dialog().is_none()) {
                    w.list.focus();
                }
            });
        });
        popover.popup();
        // (Its first size is a little too small for all of its rows.)
        let p = popover.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(p) = p.upgrade() {
                p.queue_resize();
                p.present();
            }
        });
    }

    /// The folder of the first chosen sound.
    fn chosen_folder(&self) -> Option<PathBuf> {
        self.list.first_chosen().1.and_then(|s| s.path.parent().map(Path::to_path_buf))
    }

    fn only_folder(self: &This) {
        let Some(folder) = self.chosen_folder() else { return };
        self.search.set_text("");
        self.set_filter(Filter { folder: Some(folder), ..Default::default() });
    }

    fn leave_out(self: &This) {
        let Some(folder) = self.chosen_folder() else { return };
        // (The library's own folder is removed, not left out.)
        if self.data.borrow().roots.contains(&folder) {
            return self.show_folders();
        }
        self.tell(&t!("folders.was_left_out", name = fsx::name_of(&folder)));
        self.scanner.send(Command::LeaveOut(folder));
    }

    fn open_folder(&self) {
        let Some(sound) = self.list.first_chosen().1 else { return };
        self.show_in_files(&sound.path);
    }

    fn show_in_files(&self, path: &Path) {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        let weak = self.toasts.downgrade();
        launcher.open_containing_folder(Some(&self.window), gio::Cancellable::NONE, move |done| {
            if let (Err(e), Some(t)) = (done, weak.upgrade()) {
                t.add_toast(adw::Toast::new(&glib::markup_escape_text(&e.to_string())));
            }
        });
    }

    fn hear(self: &This, event: Event) {
        match event {
            Event::Busy(on) => {
                if !self.is_working.get() {
                    self.work_stop.set_visible(false);
                    self.work_progress.set_visible(false);
                    self.work_text.set_text(&t!("window.scanning"));
                    // (Most scans are over before one could read it.)
                    self.work_bar.set_reveal_child(on && self.data.borrow().sounds.is_empty());
                }
            }
            Event::Progress(done, total) => {
                if !self.is_working.get() {
                    self.work_text.set_text(&t!("window.reading", done = done, total = total));
                    self.work_progress.set_visible(true);
                    self.work_progress.set_fraction(done as f64 / total.max(1) as f64);
                    self.work_bar.set_reveal_child(total > 500);
                }
            }
            Event::Changed => self.reload(),
            Event::Error(e) => self.tell(&t!("error.library", error = e)),
            Event::NoBackup(e) => self.tell(&t!("backup.failed", error = e)),
            Event::Damaged(e) => self.library_is_damaged(&e),
        }
    }

    /// Asks what to do about a library that can't be read. Nothing is written before the user has said.
    fn library_is_damaged(self: &This, error: &str) {
        glib::g_warning!("digistiph", "library: {error}");
        if self.is_damage_told.replace(true) {
            return;
        }
        let best = backup::latest_good(&self.db);
        let body = match &best {
            Some(b) => t!("backup.damaged_body", time = b.time()),
            None => t!("backup.damaged_body_none"),
        };
        let dialog = adw::AlertDialog::new(Some(&t!("backup.damaged_heading")), Some(&body));
        dialog.add_response("cancel", &t!("backup.not_now"));
        dialog.add_response("empty", &t!("backup.start_empty"));
        dialog.set_response_appearance("empty", adw::ResponseAppearance::Destructive);
        if best.is_some() {
            dialog.add_response("back", &t!("backup.go_back"));
            dialog.set_response_appearance("back", adw::ResponseAppearance::Suggested);
        }
        dialog.set_close_response("cancel");
        ui::whole_buttons(&dialog);
        let weak = Rc::downgrade(self);
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            let answer = dialog.choose_future(Some(&window)).await;
            let Some(w) = weak.upgrade() else { return };
            let done = match answer.as_str() {
                "back" => backup::restore(&w.db, backup::LATEST_GOOD),
                "empty" => backup::start_empty(&w.db),
                _ => return,
            };
            match done {
                // What has the old file open doesn't see the new one: a new window opens everything anew.
                Ok(r) => {
                    let Some(app) = w.window.application().and_downcast::<adw::Application>() else { return };
                    let new = Window::new(&app);
                    new.window.present();
                    w.window.destroy();
                    // (Said before the window is on the screen, nobody would see it.)
                    let text = r.text();
                    glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || {
                        new.tell(&text)
                    });
                }
                Err(e) => w.tell(&t!("error.library", error = e)),
            }
        });
    }

    fn about(&self) {
        let about = adw::AboutDialog::builder()
            .application_name("Digistiph")
            .application_icon("audio-x-generic")
            .version(env!("CARGO_PKG_VERSION"))
            .comments(t!("about.comments"))
            .license_type(gtk::License::MitX11)
            .build();
        about.present(Some(&self.window));
    }
}

/// Puts the sounds that are as they were in place of their new copies. (They are often in the same order.)
fn keep_same(before: &[Arc<Sound>], now: &mut [Arc<Sound>]) {
    let by_id: std::collections::HashMap<i64, &Arc<Sound>> = before.iter().map(|s| (s.id, s)).collect();
    for s in now {
        if let Some(old) = by_id.get(&s.id).filter(|old| ***old == *s) {
            *s = (*old).clone();
        }
    }
}
