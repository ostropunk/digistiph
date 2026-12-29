//! The main window: the sidebar, the list or grid of sounds, the open kit or pack, and the player. It holds all
//! sounds in memory. When the user changes something, one thread writes it to the library, and then another
//! thread reads the whole library again.

mod keyboard;
mod kits;
mod places;
mod work;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use rusqlite::Connection;

use crate::filterbar::FilterBar;
use crate::grid::Grid;
use crate::items;
use crate::list::SoundList;
use crate::midi::Midi;
use crate::panel::Panel;
use crate::playbar::PlayBar;
use crate::rows::{Contents, OnPick, Pick};
use crate::sidebar::Sidebar;
use crate::{dialogs, keys, ui};
use digistiph_core::browse::{self, Filter, SortBy};
use digistiph_core::groups::{Group, GroupId, Groups};
use digistiph_core::library::{self, Collection, CollectionItem, NamedId, Sound, UndoSteps, Writer, backup};
use digistiph_core::scanner::{Scanner, ScannerCommand, ScannerEvent};
use digistiph_core::{fsx, settings};

/// The most changes that can be taken back.
const MOST_UNDO: usize = 100;

/// Everything that the window shows from the library, all read at the same time.
struct Data {
    sounds: Vec<Arc<Sound>>,
    groups: Arc<Groups>,
    machines: Vec<NamedId>,
    tags: Vec<NamedId>,
    collections: Vec<Collection>,
    roots: Vec<PathBuf>,
    /// The files of the first sounds in each kit and pack, by its id. Their shapes are drawn on its tile.
    previews: HashMap<i64, Vec<PathBuf>>,
    /// Packs in zip files that could be unpacked.
    zips: Vec<library::WaitingZip>,
    /// The open kit or pack with its contents. None: nothing is open, or it has been deleted.
    open: Option<(Collection, Vec<CollectionItem>)>,
    /// Folders inside the library's folders that the user has left out of the library.
    left_out: Vec<PathBuf>,
}

/// Reads the library file. `old_sounds`: the sounds from the last reading. A sound that hasn't changed keeps its
/// old object, so that its row in the list needn't be made again.
fn read(
    db: &Path,
    sort: (SortBy, bool),
    open: Option<i64>,
    before: &[Arc<Sound>],
    groups: &Arc<Groups>,
) -> rusqlite::Result<Data> {
    let conn = library::open_to_read(db)?;
    let mut sounds = library::sounds(&conn)?;
    keep_same(before, &mut sounds);
    browse::sort_sounds(&mut sounds, sort.0, sort.1);
    let collections = library::collections(&conn)?;
    let open = collections.iter().find(|c| Some(c.id) == open).cloned();
    Ok(Data {
        open: open.map(|c| library::collection_items(&conn, c.id).map(|items| (c, items))).transpose()?,
        groups: Groups::find_if_changed(groups, &sounds),
        sounds,
        machines: library::machines(&conn)?,
        tags: library::tags(&conn)?,
        collections,
        roots: library::roots(&conn)?,
        left_out: library::left_out_folders(&conn)?,
        previews: library::collection_previews(&conn)?,
        zips: library::waiting_zips(&conn)?,
    })
}

pub struct Window {
    pub window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    title: gtk::Label,
    search: gtk::SearchEntry,
    filters: FilterBar,
    show_all: gtk::Button,
    /// The filters, the path of folders to the one that shows, and the number of sounds.
    count_line: gtk::Box,
    /// What the path above the sounds shows: the folders from the library's own folder down to the one that is
    /// open, and the name of the open group. None until it is first shown.
    way: RefCell<Option<(Vec<PathBuf>, Option<String>)>>,
    way_box: adw::WrapBox,
    /// Says that there are packs in zip files to unpack.
    zip_banner: adw::Banner,
    sidebar: Sidebar,
    list: Rc<SoundList>,
    grid: Rc<Grid>,
    /// The list, or why it is empty.
    pages: gtk::Stack,
    panel: Rc<Panel>,
    panel_split: adw::OverlaySplitView,
    bar: Rc<PlayBar>,
    /// None: the computer has no MIDI.
    midi: std::cell::OnceCell<Rc<Midi>>,
    /// Whether the MIDI keyboard's keys play the slots of the open kit instead of the sound in the player.
    midi_plays_kit: Cell<bool>,
    /// The groups that are open in the list.
    open_groups: RefCell<HashSet<GroupId>>,
    /// The chosen group, if it has a file for each of several notes: each MIDI key then plays the nearest note.
    instrument: RefCell<Option<Rc<Group>>>,
    /// Waits to read the group's notes until the user has stopped going from one group to another.
    resting: ui::Rest,
    /// The keys on the computer's keyboard that are held down and play slots, by their hardware key codes.
    slot_keys: RefCell<HashSet<u32>>,
    work_bar: gtk::Revealer,
    work_text: gtk::Label,
    work_progress: gtk::ProgressBar,
    work_stop: gtk::Button,
    /// Set to true to stop the unpacking, export or sending that is going on.
    stop: RefCell<Arc<AtomicBool>>,
    /// Something is being unpacked, exported or sent: the work bar shows that, and not a scan.
    is_working: Cell<bool>,
    /// The user has closed the window while such work was going on: the window closes once the work has stopped.
    is_closing: Cell<bool>,
    db: PathBuf,
    /// The window's own connection to the library. It only reads.
    conn: Connection,
    writer: Writer,
    scanner: Scanner,
    data: RefCell<Data>,
    filter: RefCell<Filter>,
    /// What the list or grid was last filled by.
    shown_filter: RefCell<Filter>,
    /// The id of the kit or pack that the user has opened. The panel shows it once it has been read.
    open: Cell<Option<i64>>,
    undo: RefCell<Vec<(String, UndoSteps)>>,
    /// The number of the latest reading of the library. The result of an earlier one that ends later isn't shown.
    reading: Cell<u64>,
    is_damage_told: Cell<bool>,
    /// The scanner has seen no changes in the folders for a moment, so no large copying seems to be going on.
    is_quiet: Cell<bool>,
    /// The user is choosing zip files or being asked about them, or those are being unpacked.
    is_asking: Cell<bool>,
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
        let search = gtk::SearchEntry::builder()
            .placeholder_text(t!("window.search"))
            .hexpand(true)
            .search_delay(80)
            .build();
        search.update_property(&[gtk::accessible::Property::Label(&t!("window.search"))]);
        let show_all = gtk::Button::builder()
            .label(t!("window.show_all"))
            .action_name("win.show-all")
            .css_classes(["flat"])
            .build();
        let work_text =
            gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).build();
        let work_progress = gtk::ProgressBar::builder().hexpand(true).valign(gtk::Align::Center).build();
        let work_stop = gtk::Button::builder().label(t!("common.stop")).action_name("win.stop").build();
        let w = Rc::new_cyclic(|weak: &std::rc::Weak<Window>| {
            let weak = weak.clone();
            let on_pick: OnPick = Rc::new(move |pick| {
                if let Some(w) = weak.upgrade() {
                    w.pick(pick);
                }
            });
            Window {
                window,
                toasts: adw::ToastOverlay::new(),
                title: gtk::Label::builder().css_classes(["dim-label", "numeric"]).build(),
                search,
                filters: FilterBar::new(on_pick.clone(), &show_all),
                show_all,
                way: RefCell::default(),
                way_box: adw::WrapBox::builder().child_spacing(2).hexpand(true).build(),
                zip_banner: adw::Banner::builder()
                    .button_label(t!("zip.look"))
                    .action_name("win.unpack-zips")
                    .build(),
                count_line: gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .visible(false)
                    .build(),
                sidebar: Sidebar::new(on_pick),
                list: SoundList::new(),
                grid: Grid::new(),
                pages: gtk::Stack::new(),
                panel: Panel::new(),
                panel_split: adw::OverlaySplitView::builder()
                    .sidebar_position(gtk::PackType::End)
                    .show_sidebar(false)
                    // (Without this, the panel opens by itself when the window gets wider.)
                    .pin_sidebar(true)
                    .min_sidebar_width(270.0)
                    .max_sidebar_width(360.0)
                    .build(),
                bar: PlayBar::new(),
                midi: Default::default(),
                midi_plays_kit: Cell::new(settings::midi_plays_kit()),
                open_groups: RefCell::default(),
                instrument: RefCell::default(),
                resting: ui::Rest::default(),
                slot_keys: RefCell::default(),
                work_bar: gtk::Revealer::builder()
                    .transition_type(gtk::RevealerTransitionType::SlideUp)
                    .build(),
                work_text,
                work_progress,
                work_stop,
                stop: RefCell::default(),
                is_working: Cell::new(false),
                is_closing: Cell::new(false),
                writer: Writer::start(db.clone()),
                db,
                conn,
                scanner,
                data: RefCell::new(Data {
                    groups: Arc::default(),
                    sounds: vec![],
                    machines: vec![],
                    tags: vec![],
                    collections: vec![],
                    left_out: vec![],
                    roots: vec![],
                    previews: HashMap::new(),
                    zips: vec![],
                    open: None,
                }),
                filter: RefCell::default(),
                shown_filter: RefCell::default(),
                open: Cell::new(None),
                undo: RefCell::default(),
                reading: Cell::new(0),
                is_damage_told: Cell::new(false),
                is_quiet: Cell::new(false),
                is_asking: Cell::new(false),
            }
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
        // (If the library is damaged, the scanner says so.)
        if let Some(e) = failed.filter(|e| !backup::is_damage(e)) {
            w.tell(&t!("library.couldnt_open", error = e));
        }
        w.reload();
        // Nothing else keeps the window's object alive, so it is kept here until the window is destroyed.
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
        // F10 opens this menu.
        menu_button.set_primary(true);

        let side_header =
            adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new("Digistiph", "")).build();
        let side = adw::ToolbarView::builder().content(&self.sidebar.widget).build();
        side.add_top_bar(&side_header);
        side_header.pack_start(&add_button);

        let header = adw::HeaderBar::builder().title_widget(&self.search).build();
        header.pack_start(&ui::icon_button("sidebar-show-symbolic", &t!("window.sidebar"), "win.sidebar"));
        header.pack_end(&menu_button);
        for (icon, action, label) in [
            ("view-grid-symbolic", "win.grid", t!("window.grid")),
            ("view-paged-symbolic", "win.groups", t!("window.groups")),
        ] {
            let button = gtk::ToggleButton::builder()
                .icon_name(icon)
                .action_name(action)
                .focus_on_click(false)
                .build();
            ui::set_label(&button, &label);
            header.pack_end(&button);
        }
        header.pack_end(&ui::icon_button("edit-undo-symbolic", &t!("window.undo"), "win.undo"));

        let line = gtk::Box::builder()
            .spacing(8)
            .margin_start(8)
            .margin_end(16)
            .margin_top(2)
            .margin_bottom(4)
            .height_request(34)
            .build();
        self.way_box.set_valign(gtk::Align::Center);
        self.way_box.set_align(0.0);
        line.append(&self.way_box);
        line.append(&self.title);
        self.count_line.append(&self.filters.widget);
        self.count_line.append(&line);

        let scroll = gtk::ScrolledWindow::builder().child(&self.list.view).vexpand(true).build();
        self.pages.add_named(&scroll, Some("list"));
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&self.grid.view)
            .vexpand(true)
            .build();
        self.pages.add_named(&scroll, Some("grid"));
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
        middle.append(&self.zip_banner);
        middle.append(&self.count_line);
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
        self.bar.set_up_narrow(&narrow);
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
            w.set_filter(Filter::default());
            w.search.set_text("");
        });
        add("unpack-zips", |w| w.ask_about_zips());
        add("correct", |w| w.correct());
        add("favourite", |w| w.favourite());
        add("undo", |w| w.take_back());
        add("new-machine", |w| w.edit_machine(None));
        add("add-folder", |w| w.add_folder());
        add("add-zips", |w| w.add_zips());
        add("folders", |w| w.show_folders());
        add("new-kit", |w| w.new_collection(library::CollectionKind::Kit, vec![]));
        add("new-pack", |w| w.new_collection(library::CollectionKind::Pack, vec![]));
        add("add-to-open", |w| w.add_to_open());
        add("add-heard", |w| w.add_heard());
        add("mute", |w| w.bar.mute_or_not());
        add("rename-open", |w| {
            if let Some(id) = w.panel.open_id() {
                w.rename_collection(id);
            }
        });
        add("delete-open", |w| {
            if let Some(id) = w.panel.open_id() {
                w.delete_collection(id);
            }
        });
        add("close-kit", |w| w.close_collection());
        add("export", |w| w.export());
        add("send", |w| w.send());
        add("stop", |w| w.stop.borrow().store(true, std::sync::atomic::Ordering::Relaxed));
        add("heard-to-new-kit", |w| w.new_collection(library::CollectionKind::Kit, w.heard()));
        add("heard-to-new-pack", |w| w.new_collection(library::CollectionKind::Pack, w.heard()));
        // These actions take a value from the menu they are in: a path, or the id of a kit or pack.
        let on_folder = |name: &str, f: fn(&This, PathBuf)| {
            self.window.add_action(&ui::action_with(name, self, move |w, path: String| f(w, path.into())))
        };
        on_folder("go-to", |w, folder| w.go_to(Some(folder)));
        on_folder("only-folder", |w, folder| w.only_folder(folder));
        on_folder("leave-out", |w, folder| w.leave_out(folder));
        on_folder("open-folder", |w, folder| w.launch_folder(&folder));
        on_folder("show-in-files", |w, path| w.show_in_files(&path));
        on_folder("kit-from-folder", |w, folder| w.kit_from_folder(&folder));
        self.window.add_action(&ui::action_with("open-group", self, |w, id: String| w.open_group(id.into())));
        let on_collection = |name: &str, f: fn(&This, i64)| {
            self.window.add_action(&ui::action_with(name, self, move |w, id: i64| f(w, id)))
        };
        on_collection("open-kit", |w, id| w.open_collection(id));
        on_collection("rename-kit", |w, id| w.rename_collection(id));
        on_collection("delete-kit", |w, id| w.delete_collection(id));
        on_collection("heard-to", |w, id| w.add_sounds(id, w.heard(), 1));
        add("shortcuts", |w| keys::shortcuts_dialog().present(Some(&w.window)));
        add("about", |w| w.about());
        add("close", |w| w.window.close());
        let weak = Rc::downgrade(self);
        self.window.add_action(&ui::switch_action("grid", settings::shows_grid(), move |on| {
            if let Some(w) = weak.upgrade() {
                w.set_grid(on);
            }
        }));
        let weak = Rc::downgrade(self);
        self.window.add_action(&ui::switch_action("groups", settings::shows_groups(), move |on| {
            if let Some(w) = weak.upgrade() {
                w.set_groups(on);
            }
        }));
        let bar = Rc::downgrade(&self.bar);
        self.window.add_action(&ui::switch_action("repeat", settings::repeats(), move |on| {
            settings::set_repeats(on);
            if let Some(b) = bar.upgrade() {
                b.set_repeats(on);
            }
        }));
        self.window.add_action(&ui::switch_action(
            "play-at-once",
            settings::plays_when_chosen(),
            settings::set_plays_when_chosen,
        ));
    }

    fn connect(self: &This) {
        // Unpacking, exporting and sending are stopped first, so that nothing half done stays on the disk. If the
        // user closes the window a second time, it closes at once.
        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |_| match weak.upgrade() {
            Some(w) if w.is_working.get() && !w.is_closing.replace(true) => {
                w.stop.borrow().store(true, std::sync::atomic::Ordering::Relaxed);
                w.work_text.set_text(&t!("window.stopping"));
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |s| {
            let Some(w) = weak.upgrade() else { return };
            let filter = Filter { search_text: s.text().trim().to_owned(), ..w.filter.borrow().clone() };
            if filter.search_text != w.filter.borrow().search_text {
                w.set_filter(Filter { group: None, ..filter });
            }
        });
        // Down or Return in the search field moves the focus to the sounds that were found.
        let down = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        down.connect_key_pressed(move |_, key, _, _| {
            let Some(w) = weak.upgrade() else { return glib::Propagation::Proceed };
            if key == gdk::Key::Down || key == gdk::Key::Return {
                w.items().focus();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.search.add_controller(down);

        self.connect_items(&self.list.items);
        self.connect_items(&self.grid.items);
        let weak = Rc::downgrade(self);
        self.grid.connect_tile_menu(move |tile, at, x, y| {
            if let Some(w) = weak.upgrade() {
                w.show_tile_menu(tile, at, x, y);
            }
        });
        let weak = Rc::downgrade(self);
        self.list.connect_sort(move || {
            let Some(w) = weak.upgrade() else { return };
            let (by, reverse) = w.list.sort();
            browse::sort_sounds(&mut w.data.borrow_mut().sounds, by, reverse);
            w.show();
        });
        let weak = Rc::downgrade(self);
        self.list.view.connect_activate(move |_, at| {
            if let Some(w) = weak.upgrade() {
                w.activate(at);
            }
        });
        let weak = Rc::downgrade(self);
        self.grid.view.connect_activate(move |_, at| {
            if let Some(w) = weak.upgrade() {
                w.activate(at);
            }
        });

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
        self.connect_keyboards();
    }

    /// Connects the signals that the list and the grid both have.
    fn connect_items(self: &This, items: &Rc<items::Items>) {
        let weak = Rc::downgrade(self);
        items.connect_chosen(move || {
            let Some(w) = weak.upgrade() else { return };
            // (Nothing plays when several sounds are chosen.)
            if let (1, Some(sound)) = w.items().first_chosen() {
                w.hear_sound(&sound.path, w.is_on("play-at-once"));
            }
            w.set_instrument(w.items().chosen_group());
        });
        let weak = Rc::downgrade(self);
        items.connect_menu(move |x, y| {
            if let Some(w) = weak.upgrade() {
                w.show_menu(x, y);
            }
        });
        let hears = gtk::EventControllerKey::new();
        hears.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        hears.connect_key_pressed(move |_, key, _, state| {
            use glib::Propagation::{Proceed, Stop};
            let Some(w) = weak.upgrade() else { return Proceed };
            let mods = state & gtk::accelerator_get_default_mod_mask();
            let none = gdk::ModifierType::empty();
            match key {
                gdk::Key::space if mods == none => w.play_or_stop(),
                gdk::Key::Return | gdk::Key::KP_Enter if mods == keys::MAIN => w.put_in_slot(),
                gdk::Key::Menu => w.show_menu_at_focus(),
                gdk::Key::F10 if mods == gdk::ModifierType::SHIFT_MASK => w.show_menu_at_focus(),
                gdk::Key::BackSpace if mods == none => w.go_up(),
                gdk::Key::Right if mods == none && w.fold_by_key(true) => {}
                gdk::Key::Left if mods == none && w.fold_by_key(false) => {}
                _ => return Proceed,
            }
            Stop
        });
        items.view.add_controller(hears);
    }

    /// Does what Return or a double click does on the item at this position in the list or grid.
    fn activate(self: &This, at: u32) {
        match self.items().at(at) {
            Some(items::Item::Tile(tile)) => self.open_place(&tile.target),
            Some(items::Item::Group(group, _)) => self.open_group(group.id.clone()),
            _ if self.panel.open_id().is_some() => self.add_to_open(),
            _ => self.bar.play_again(),
        }
    }

    /// Turns an action on or off. Buttons and menu rows for an action that is off are grey.
    fn enable(&self, action: &str, on: bool) {
        if let Some(a) = self.window.lookup_action(action).and_downcast::<gio::SimpleAction>() {
            a.set_enabled(on);
        }
    }

    fn is_on(&self, action: &str) -> bool {
        self.window.action_state(action).and_then(|s| s.get::<bool>()).unwrap_or(false)
    }

    /// Puts a sound in the player, and plays it if `plays` is true.
    fn hear_sound(&self, path: &Path, plays: bool) {
        if plays {
            self.bar.play(path)
        } else {
            self.bar.show(path)
        }
        self.enable("add-heard", true);
    }

    fn play_or_stop(&self) {
        self.bar.play_or_stop();
    }

    pub fn tell(&self, text: &str) {
        self.toast(text, None);
    }

    /// Shows a message for six seconds. `button`: the text of a button in it, and the action that the button runs.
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
        let open = self.open.get();
        let (before, groups) = {
            let data = self.data.borrow();
            (data.sounds.clone(), data.groups.clone())
        };
        glib::spawn_future_local(async move {
            let read = gio::spawn_blocking(move || read(&db, sort, open, &before, &groups)).await;
            let Some(w) = weak.upgrade().filter(|w| w.reading.get() == nr) else { return };
            match read {
                Ok(Ok(mut data)) => {
                    // The user has chosen another order in the meantime.
                    let now = w.list.sort();
                    if now != sort {
                        browse::sort_sounds(&mut data.sounds, now.0, now.1);
                    }
                    let names = data.machines.iter().map(|m| (m.id, m.name.clone())).collect();
                    w.list.machine_names.replace(names);
                    let read = data.open.take();
                    for (facet, there) in
                        [(browse::Facet::Machine, &data.machines), (browse::Facet::Tag, &data.tags)]
                    {
                        w.filter.borrow_mut().drop_missing_choices(facet, there);
                    }
                    // (The open group is closed if its files are gone.)
                    w.filter.borrow_mut().group.take_if(|id| data.groups.group_name(id).is_none());
                    w.grid.shapes.leave_out(std::mem::take(&mut data.left_out));
                    w.data.replace(data);
                    if w.open.get() == open {
                        w.show_collection(read);
                    } else {
                        // The user has opened another kit or pack in the meantime.
                        w.read_open();
                    }
                    w.show();
                    w.tell_of_zips();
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
        let of_group = filter.group.as_ref().map(|id| {
            let mut sounds = data.groups.sounds_of_group(id, &data.sounds);
            self.sort_parts(&mut sounds);
            sounds
        });
        let shown = browse::filter_sounds(of_group.as_ref().unwrap_or(&data.sounds), &filter);
        let (all, count) = (data.sounds.len(), shown.sounds.len());
        self.title.set_text(&if count == all {
            tn!("count.sounds", all)
        } else {
            tn!("count.shown", count, all = all)
        });
        let is_grid = self.is_on("grid");
        let page = match (all, count) {
            (0, _) if data.roots.is_empty() => "empty",
            (_, 0) if !filter.is_empty() => "nothing",
            _ if is_grid => "grid",
            _ => "list",
        };
        self.pages.set_visible_child_name(page);
        self.count_line.set_visible(page != "empty");
        self.show_all.set_visible(!filter.is_empty());
        self.enable("undo", !self.undo.borrow().is_empty());
        self.enable("add-heard", self.bar.current().is_some());
        self.show_open(&data.collections);
        let group = filter.group.as_ref().and_then(|id| data.groups.group_name(id));
        self.show_way(filter.folder.as_deref(), &data.roots, group);
        let contents = Contents {
            filter: &filter,
            counts: &shown.counts,
            all,
            favourites: data.sounds.iter().filter(|s| s.is_favourite).count(),
            machines: &data.machines,
            tags: &data.tags,
        };
        self.sidebar.show(&contents);
        self.filters.show(&contents);
        let items = if is_grid {
            self.grid_items(&data, &filter, shown.sounds)
        } else {
            self.rows(&data, &filter, shown.sounds)
        };
        drop(data);
        let begins = self.shown_filter.replace(filter.clone()) != filter;
        self.items().set(items, begins);
        self.set_instrument(self.items().chosen_group());
    }

    fn set_filter(self: &This, filter: Filter) {
        if *self.filter.borrow() != filter {
            self.filter.replace(filter);
            self.show();
        }
    }

    fn pick(self: &This, pick: Pick) {
        let mut filter = Filter { group: None, ..self.filter.borrow().clone() };
        match pick {
            Pick::All => return WidgetExt::activate_action(&self.window, "win.show-all", None).unwrap_or(()),
            Pick::Favourites => filter.is_favourites_only = !filter.is_favourites_only,
            Pick::Only(facet, value) => filter.choose_only(facet, value),
            Pick::Toggle(facet, value) => filter.toggle(facet, value),
            Pick::Any(facet) => drop(filter.chosen_values.remove(&facet)),
            Pick::Open(id) if self.panel.open_id() == Some(id) => return self.close_collection(),
            Pick::Open(id) => return self.open_collection(id),
            Pick::NewMachine => return self.edit_machine(None),
            Pick::EditMachine(id) => return self.edit_machine(Some(id)),
        }
        self.set_filter(filter);
    }

    /// Changes something in the library with `write`, in a way that can be undone. `description` is what the user
    /// is told was undone. `on_success` gets what `write` returned.
    fn change<T: Send + 'static>(
        self: &This,
        what: String,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
        then: impl FnOnce(&This, T) + 'static,
    ) {
        let (weak, writer) = (Rc::downgrade(self), self.writer.clone());
        glib::spawn_future_local(async move {
            let done = writer.run(move |c| library::make_undoable_change(c, f)).await;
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
                Err(e) => {
                    w.tell(&t!("error.library", error = e));
                    w.read_open();
                }
            }
        });
    }

    fn take_back(self: &This) {
        let Some((what, undo)) = self.undo.borrow_mut().pop() else { return };
        let (weak, writer) = (Rc::downgrade(self), self.writer.clone());
        glib::spawn_future_local(async move {
            let to_run = undo.clone();
            let done = writer.run(move |c| library::undo(c, &to_run)).await;
            let Some(w) = weak.upgrade() else { return };
            match done {
                Ok(()) => w.tell(&t!("window.undone", what = what)),
                Err(e) => {
                    w.tell(&t!("error.library", error = e));
                    // (So that it can be tried again.)
                    w.undo.borrow_mut().push((what, undo));
                }
            }
            w.reload();
        });
    }

    fn chosen_ids(&self) -> Vec<i64> {
        self.items().chosen().iter().map(|s| s.id).collect()
    }

    fn favourite(self: &This) {
        let chosen = self.items().chosen_all();
        if chosen.is_empty() {
            return;
        }
        let on = !chosen.iter().all(|s| s.is_favourite);
        let ids: Vec<i64> = chosen.iter().map(|s| s.id).collect();
        self.change(t!("done.favourite"), move |c| library::set_favourite(c, &ids, on), |_, ()| ());
    }

    fn correct(self: &This) {
        let sounds = self.items().chosen_all();
        if sounds.is_empty() {
            return;
        }
        let ids: Vec<i64> = sounds.iter().map(|s| s.id).collect();
        let (machines, tags, genres) = {
            let data = self.data.borrow();
            let genres: HashSet<String> =
                data.sounds.iter().filter(|s| !s.genre.is_empty()).map(|s| s.genre.to_string()).collect();
            let mut genres: Vec<String> = genres.into_iter().collect();
            genres.sort_by(|a, b| browse::compare_names(a, b));
            (data.machines.clone(), data.tags.clone(), genres)
        };
        let weak = Rc::downgrade(self);
        dialogs::correct(&self.window, &sounds, &genres, &machines, &tags, move |c| {
            let Some(w) = weak.upgrade() else { return };
            let has_genre = c.groups.iter().any(|(g, _)| *g == library::Category::Genre);
            let write = move |conn: &Connection| {
                for (group, value) in &c.groups {
                    library::correct_category(conn, &ids, *group, value.as_deref())?;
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
                // A genre that the user has just made up may also be in the names of other files.
                if has_genre {
                    w.scanner.send(ScannerCommand::Scan);
                }
            });
        });
    }

    fn edit_machine(self: &This, id: Option<i64>) {
        let data = self.data.borrow();
        let now = id.and_then(|id| {
            let name = data.machines.iter().find(|m| m.id == id)?.name.clone();
            let words = library::machine_words(&self.conn, id).ok()?;
            let not = library::sounds_not_from_machine(&self.conn, id).ok()?;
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
                w.scanner.send(ScannerCommand::Scan);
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
            if filter.is_chosen(browse::Facet::Machine, &browse::FacetValue::Id(id)) {
                filter.toggle(browse::Facet::Machine, browse::FacetValue::Id(id));
            }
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
        if self.is_on("grid") && self.grid.menu_at_focus() {
            return;
        }
        let (x, y) = self.items().focus_place();
        self.show_menu(x, y);
    }

    /// The menu of the chosen sounds.
    fn show_menu(self: &This, x: f64, y: f64) {
        let Some(sound) = self.items().first_chosen().1 else { return };
        let (Some(path), Some(folder)) = (sound.path.to_str(), sound.path.parent().and_then(Path::to_str))
        else {
            return;
        };
        let menu = gio::Menu::new();
        let section = |items: &[(String, String)]| menu.append_section(None, &ui::menu(items));
        if let Some((_, items::Item::Group(group, is_open))) = self.items().only_chosen() {
            let name = if is_open { t!("common.close") } else { t!("menu.open") };
            section(&[(name, ui::action_on("win.open-group", &&*group.id))]);
        }
        section(&[
            (t!("menu.correct"), "win.correct".into()),
            (t!("menu.favourite"), "win.favourite".into()),
        ]);
        if self.panel.open_id().is_some() {
            section(&[(t!("menu.add_to_open"), "win.add-to-open".into())]);
        }
        section(&[
            (t!("menu.kit_from_folder"), ui::action_on("win.kit-from-folder", &folder)),
            (t!("menu.only_folder"), ui::action_on("win.only-folder", &folder)),
            (t!("menu.open_folder"), ui::action_on("win.show-in-files", &path)),
            (t!("menu.leave_out"), ui::action_on("win.leave-out", &folder)),
        ]);
        self.pop_up(&menu, &self.items().view, x, y);
    }

    fn only_folder(self: &This, folder: PathBuf) {
        self.set_filter(Filter { folder: Some(folder), ..Filter::default() });
        self.search.set_text("");
        self.items().focus_first();
    }

    fn leave_out(self: &This, folder: PathBuf) {
        // (The library's own folder is removed, not left out.)
        if self.data.borrow().roots.contains(&folder) {
            return self.show_folders();
        }
        self.tell(&t!("folders.was_left_out", name = fsx::name_of(&folder)));
        self.scanner.send(ScannerCommand::LeaveOut(folder));
    }

    fn show_in_files(&self, path: &Path) {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        launcher.open_containing_folder(
            Some(&self.window),
            gio::Cancellable::NONE,
            self.tell_if_not_opened(),
        );
    }

    /// Says why a folder couldn't be opened in the file manager.
    fn tell_if_not_opened(&self) -> impl FnOnce(Result<(), glib::Error>) + 'static {
        let weak = self.toasts.downgrade();
        move |done| {
            if let (Err(e), Some(t)) = (done, weak.upgrade()) {
                t.add_toast(adw::Toast::new(&glib::markup_escape_text(&e.to_string())));
            }
        }
    }

    fn hear(self: &This, event: ScannerEvent) {
        match event {
            ScannerEvent::ScanRunning(on) => {
                if !self.is_working.get() {
                    self.work_stop.set_visible(false);
                    self.work_progress.set_visible(false);
                    self.work_text.set_text(&t!("window.scanning"));
                    // (Most scans are over before one could read it.)
                    self.work_bar.set_reveal_child(on && self.data.borrow().sounds.is_empty());
                }
            }
            ScannerEvent::Progress(done, total) => {
                if !self.is_working.get() {
                    self.work_text.set_text(&t!("window.reading", done = done, total = total));
                    self.work_progress.set_visible(true);
                    self.work_progress.set_fraction(done as f64 / total.max(1) as f64);
                    self.work_bar.set_reveal_child(total > 500);
                }
            }
            ScannerEvent::Scanned { is_quiet, has_changes } => {
                self.is_quiet.set(is_quiet);
                // (It may only have been a cover that came or went.)
                self.grid.shapes.read_again(has_changes);
                if has_changes {
                    // (Which tells of zip files once it is done.)
                    self.reload();
                } else {
                    self.tell_of_zips();
                }
            }
            ScannerEvent::FoldersChanged => self.reload(),
            ScannerEvent::Error(e) => self.tell(&t!("error.library", error = e)),
            ScannerEvent::BackupFailed(e) => self.tell(&t!("backup.failed", error = e)),
            ScannerEvent::Damaged(e) => self.library_is_damaged(&e),
        }
    }

    /// Asks what to do about a damaged library. Nothing is written until the user has answered.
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
                // This window still has the old library file open, so a new window takes its place.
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

/// Replaces each new sound that is equal to the old one with the same id by the old object.
fn keep_same(before: &[Arc<Sound>], now: &mut [Arc<Sound>]) {
    let by_id: std::collections::HashMap<i64, &Arc<Sound>> = before.iter().map(|s| (s.id, s)).collect();
    for s in now {
        if let Some(old) = by_id.get(&s.id).filter(|old| ***old == *s) {
            *s = (*old).clone();
        }
    }
}
