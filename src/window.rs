//! The main window: the sidebar, the list or grid of sounds, the open kit or pack, and the player. It holds all
//! sounds in memory. When the user changes something, one thread writes it to the library, and then another
//! thread reads the whole library again.

mod keyboard;
mod kits;
mod places;
mod updates;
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
use crate::rows::{FilterContents, OnRowAction, RowAction};
use crate::sidebar::Sidebar;
use crate::{dialogs, keys, ui};
use digistiph_core::browse::{self, Filter, SortBy};
use digistiph_core::groups::{Group, GroupId, Groups};
use digistiph_core::library::{
    self, Collection, CollectionItem, NamedId, PackZip, Sound, UndoSteps, Writer, backup,
};
use digistiph_core::scanner::{Scanner, ScannerCommand, ScannerEvent};
use digistiph_core::{fsx, settings};

/// The most changes that can be taken back.
const MAX_UNDOABLE_CHANGES: usize = 100;

/// Everything that the window shows from the library, all read at the same time.
struct LibraryData {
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
    /// The unpacked packs that have ready-made kits in their zip file: by each pack's folder, its zip file.
    packs_with_ready_kits: HashMap<PathBuf, PackZip>,
    /// The open kit or pack with its contents. None: nothing is open, or it has been deleted.
    open_collection: Option<(Collection, Vec<CollectionItem>)>,
    /// Folders inside the library's folders that the user has left out of the library.
    left_out_folders: Vec<PathBuf>,
}

/// Reads the library file. `old_sounds`: the sounds from the last reading. A sound that hasn't changed keeps its
/// old object, so that its row in the list needn't be made again.
fn read_library(
    db_path: &Path,
    order: (SortBy, bool),
    wanted_collection_id: Option<i64>,
    old_sounds: &[Arc<Sound>],
    groups: &Arc<Groups>,
) -> rusqlite::Result<LibraryData> {
    let conn = library::TABLES.open_to_read(db_path)?;
    let mut sounds = library::sounds(&conn)?;
    reuse_unchanged_sounds(old_sounds, &mut sounds);
    browse::sort_sounds(&mut sounds, order.0, order.1);
    let collections = library::collections(&conn)?;
    let open_collection =
        collections.iter().find(|collection| Some(collection.id) == wanted_collection_id).cloned();
    Ok(LibraryData {
        open_collection: open_collection
            .map(|collection| {
                library::collection_items(&conn, collection.id).map(|items| (collection, items))
            })
            .transpose()?,
        groups: Groups::find_if_changed(groups, &sounds),
        sounds,
        machines: library::machines(&conn)?,
        tags: library::tags(&conn)?,
        collections,
        roots: library::roots(&conn)?,
        left_out_folders: library::left_out_folders(&conn)?,
        previews: library::collection_previews(&conn)?,
        zips: library::waiting_zips(&conn)?,
        packs_with_ready_kits: library::packs_with_ready_kits(&conn)?,
    })
}

pub struct Window {
    pub window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    count_label: gtk::Label,
    search_field: gtk::SearchEntry,
    filter_bar: FilterBar,
    show_all_button: gtk::Button,
    /// What is above the sounds: the filters, the path of folders down to the open one, and the number of sounds.
    view_header: gtk::Box,
    /// What the path above the sounds shows: the folders from the library's own folder down to the one that is
    /// open, and the name of the open group. None until it is first shown.
    breadcrumbs: RefCell<Option<(Vec<PathBuf>, Option<String>)>>,
    breadcrumb_box: adw::WrapBox,
    /// Says that there are packs in zip files to unpack.
    zip_banner: adw::Banner,
    /// Says that there is a newer version of Digistiph.
    update_banner: adw::Banner,
    /// The address of the page where that version is.
    update_page: RefCell<Option<String>>,
    sidebar: Sidebar,
    list: Rc<SoundList>,
    grid: Rc<Grid>,
    /// The list, the grid, and the pages that show when there are no sounds to list.
    pages: gtk::Stack,
    panel: Rc<Panel>,
    panel_split: adw::OverlaySplitView,
    play_bar: Rc<PlayBar>,
    /// None: the computer has no MIDI.
    midi: std::cell::OnceCell<Rc<Midi>>,
    /// Whether the MIDI keyboard's keys play the slots of the open kit instead of the sound in the player.
    midi_plays_kit: Cell<bool>,
    /// The groups that are open in the list.
    open_groups: RefCell<HashSet<GroupId>>,
    /// The chosen group, if it has a file for each of several notes: each MIDI key then plays the nearest note.
    played_group: RefCell<Option<Rc<Group>>>,
    /// Waits to read the group's notes until the user has stopped going from one group to another.
    notes_read_delay: ui::DelayedCall,
    /// The keys on the computer's keyboard that are held down and play slots, by their hardware key codes.
    held_slot_keys: RefCell<HashSet<u32>>,
    work_bar: gtk::Revealer,
    work_label: gtk::Label,
    work_progress_bar: gtk::ProgressBar,
    work_stop_button: gtk::Button,
    /// Set to true to stop the unpacking, export or sending that is going on.
    stop_flag: RefCell<Arc<AtomicBool>>,
    /// Something is being unpacked, exported or sent: the work bar shows that, and not a scan.
    is_working: Cell<bool>,
    /// The user has closed the window while such work was going on: the window closes once the work has stopped.
    is_closing: Cell<bool>,
    db_path: PathBuf,
    /// The window's own connection to the library. It only reads.
    conn: Connection,
    writer: Writer,
    scanner: Scanner,
    data: RefCell<LibraryData>,
    filter: RefCell<Filter>,
    /// The filter that applied when the list or grid was last filled.
    shown_filter: RefCell<Filter>,
    /// The id of the kit or pack that the user has opened. The panel shows it once it has been read.
    wanted_collection_id: Cell<Option<i64>>,
    undoable_changes: RefCell<Vec<(String, UndoSteps)>>,
    /// The number of the latest reading of the library. The result of an earlier one that ends later isn't shown.
    latest_reading_number: Cell<u64>,
    has_asked_about_damage: Cell<bool>,
    has_asked_about_updates: Cell<bool>,
    /// The scanner has seen no changes in the folders for a moment, so no large copying seems to be going on.
    are_folders_settled: Cell<bool>,
    /// The user is choosing zip files or being asked about them, or those are being unpacked.
    is_handling_zips: Cell<bool>,
}

type This = Rc<Window>;

impl Window {
    pub fn new(app: &adw::Application) -> This {
        let db_path = library::default_path();
        let (conn, open_error) = match library::TABLES.open_to_read(&db_path) {
            Ok(conn) => (conn, None),
            Err(e) => (library::TABLES.open_in_memory().expect("a library in memory"), Some(e)),
        };
        let (scanner, events) = Scanner::start(db_path.clone());
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Digistiph")
            .default_width(1320)
            .default_height(820)
            .build();
        window.set_size_request(360, 360);
        let search_field = gtk::SearchEntry::builder()
            .placeholder_text(t!("window.search"))
            .hexpand(true)
            .search_delay(80)
            .build();
        search_field.update_property(&[gtk::accessible::Property::Label(&t!("window.search"))]);
        let show_all_button = gtk::Button::builder()
            .label(t!("window.show_all"))
            .action_name("win.show-all")
            .css_classes(["flat"])
            .build();
        let work_label =
            gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).build();
        let work_progress_bar = gtk::ProgressBar::builder().hexpand(true).valign(gtk::Align::Center).build();
        let work_stop_button =
            gtk::Button::builder().label(t!("common.stop")).action_name("win.stop").build();
        let w = Rc::new_cyclic(|weak: &std::rc::Weak<Window>| {
            let weak = weak.clone();
            let on_row_action: OnRowAction = Rc::new(move |row_action| {
                if let Some(w) = weak.upgrade() {
                    w.handle_row_action(row_action);
                }
            });
            Window {
                window,
                toasts: adw::ToastOverlay::new(),
                count_label: gtk::Label::builder().css_classes(["dim-label", "numeric"]).build(),
                search_field,
                filter_bar: FilterBar::new(on_row_action.clone(), &show_all_button),
                show_all_button,
                breadcrumbs: RefCell::default(),
                breadcrumb_box: adw::WrapBox::builder().child_spacing(2).hexpand(true).build(),
                zip_banner: adw::Banner::builder()
                    .button_label(t!("zip.look"))
                    .action_name("win.unpack-zips")
                    .build(),
                update_banner: adw::Banner::builder()
                    .button_label(t!("update.page"))
                    .action_name("win.open-update-page")
                    .build(),
                update_page: RefCell::default(),
                view_header: gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .visible(false)
                    .build(),
                sidebar: Sidebar::new(on_row_action),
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
                play_bar: PlayBar::new(),
                midi: Default::default(),
                midi_plays_kit: Cell::new(settings::midi_plays_kit()),
                open_groups: RefCell::default(),
                played_group: RefCell::default(),
                notes_read_delay: ui::DelayedCall::default(),
                held_slot_keys: RefCell::default(),
                work_bar: gtk::Revealer::builder()
                    .transition_type(gtk::RevealerTransitionType::SlideUp)
                    .build(),
                work_label,
                work_progress_bar,
                work_stop_button,
                stop_flag: RefCell::default(),
                is_working: Cell::new(false),
                is_closing: Cell::new(false),
                writer: Writer::start(&library::TABLES, db_path.clone()),
                db_path,
                conn,
                scanner,
                data: RefCell::new(LibraryData {
                    groups: Arc::default(),
                    sounds: vec![],
                    machines: vec![],
                    tags: vec![],
                    collections: vec![],
                    left_out_folders: vec![],
                    roots: vec![],
                    previews: HashMap::new(),
                    zips: vec![],
                    packs_with_ready_kits: HashMap::new(),
                    open_collection: None,
                }),
                filter: RefCell::default(),
                shown_filter: RefCell::default(),
                wanted_collection_id: Cell::new(None),
                undoable_changes: RefCell::default(),
                latest_reading_number: Cell::new(0),
                has_asked_about_damage: Cell::new(false),
                has_asked_about_updates: Cell::new(false),
                are_folders_settled: Cell::new(false),
                is_handling_zips: Cell::new(false),
            }
        });
        w.build_widgets();
        w.add_actions();
        w.set_up_updates();
        w.connect_signals();
        let weak = Rc::downgrade(&w);
        glib::spawn_future_local(async move {
            while let Ok(event) = events.recv().await {
                let Some(w) = weak.upgrade() else { return };
                w.handle_scanner_event(event);
            }
        });
        // (If the library is damaged, the scanner says so.)
        if let Some(e) = open_error.filter(|e| !backup::is_damage(e)) {
            w.show_message(&t!("library.couldnt_open", error = e));
        }
        w.reload_library();
        // Nothing else keeps the window's object alive, so it is kept here until the window is destroyed.
        let kept_window = RefCell::new(Some(w.clone()));
        w.window.connect_destroy(move |_| drop(kept_window.take()));
        w
    }

    fn build_widgets(self: &This) {
        let add_menu = gio::Menu::new();
        add_menu.append_section(
            None,
            &ui::make_menu(&[
                (t!("menu.add_folder"), "win.add-folder"),
                (t!("menu.add_zips"), "win.add-zips"),
            ]),
        );
        add_menu.append_section(
            None,
            &ui::make_menu(&[
                (t!("menu.new_kit"), "win.new-kit"),
                (t!("menu.new_pack"), "win.new-pack"),
                (t!("menu.new_machine"), "win.new-machine"),
            ]),
        );
        let add_button = ui::menu_button("list-add-symbolic", &t!("window.add"), &add_menu);
        let main_menu = gio::Menu::new();
        main_menu.append_section(None, &ui::make_menu(&[(t!("player.at_once"), "win.play-at-once")]));
        main_menu.append_section(
            None,
            &ui::make_menu(&[
                (t!("menu.folders"), "win.folders"),
                (t!("menu.shortcuts"), "win.shortcuts"),
                (t!("menu.about"), "win.about"),
            ]),
        );
        if updates::is_supported() {
            let look_for_updates = (t!("menu.look_for_updates"), "win.look-for-updates");
            main_menu.append_section(None, &ui::make_menu(&[look_for_updates]));
        }
        let menu_button = ui::menu_button("open-menu-symbolic", &t!("common.menu"), &main_menu);
        // F10 opens this menu.
        menu_button.set_primary(true);

        let sidebar_header =
            adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new("Digistiph", "")).build();
        let sidebar_view = adw::ToolbarView::builder().content(&self.sidebar.widget).build();
        sidebar_view.add_top_bar(&sidebar_header);
        sidebar_header.pack_start(&add_button);

        let header = adw::HeaderBar::builder().title_widget(&self.search_field).build();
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
            ui::set_tooltip_and_label(&button, &label);
            header.pack_end(&button);
        }
        header.pack_end(&ui::icon_button("edit-undo-symbolic", &t!("window.undo"), "win.undo"));

        let breadcrumb_line = gtk::Box::builder()
            .spacing(8)
            .margin_start(8)
            .margin_end(16)
            .margin_top(2)
            .margin_bottom(4)
            .height_request(34)
            .build();
        self.breadcrumb_box.set_valign(gtk::Align::Center);
        self.breadcrumb_box.set_align(0.0);
        breadcrumb_line.append(&self.breadcrumb_box);
        breadcrumb_line.append(&self.count_label);
        self.view_header.append(&self.filter_bar.widget);
        self.view_header.append(&breadcrumb_line);

        let list_scroll = gtk::ScrolledWindow::builder().child(&self.list.view).vexpand(true).build();
        self.pages.add_named(&list_scroll, Some("list"));
        let grid_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&self.grid.view)
            .vexpand(true)
            .build();
        self.pages.add_named(&grid_scroll, Some("grid"));
        let nothing_found_page = adw::StatusPage::builder()
            .icon_name("edit-find-symbolic")
            .title(t!("window.nothing_title"))
            .description(t!("window.nothing_body"))
            .build();
        self.pages.add_named(&nothing_found_page, Some("nothing"));
        let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
        for (label, action, class) in [
            (t!("menu.add_folder"), "win.add-folder", "suggested-action"),
            (t!("menu.add_zips"), "win.add-zips", "pill"),
        ] {
            buttons.append(
                &gtk::Button::builder().label(label).action_name(action).css_classes(["pill", class]).build(),
            );
        }
        let empty_library_page = adw::StatusPage::builder()
            .icon_name("audio-x-generic-symbolic")
            .title(t!("window.empty_title"))
            .description(t!("window.empty_body"))
            .child(&buttons)
            .build();
        self.pages.add_named(&empty_library_page, Some("empty"));
        self.pages.set_visible_child_name("list");

        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&self.update_banner);
        content.append(&self.zip_banner);
        content.append(&self.view_header);
        content.append(&self.pages);
        self.toasts.set_child(Some(&content));
        self.panel_split.set_content(Some(&self.toasts));
        self.panel_split.set_sidebar(Some(&self.panel.widget));

        let work_box = gtk::Box::builder()
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        work_box.append(&self.work_label);
        work_box.append(&self.work_progress_bar);
        work_box.append(&self.work_stop_button);
        self.work_bar.set_child(Some(&work_box));

        let main_view = adw::ToolbarView::builder()
            .content(&self.panel_split)
            .bottom_bar_style(adw::ToolbarStyle::Raised)
            .build();
        main_view.add_top_bar(&header);
        main_view.add_bottom_bar(&self.work_bar);
        main_view.add_bottom_bar(&self.play_bar.widget);
        let sidebar_split = adw::OverlaySplitView::builder()
            .sidebar(&sidebar_view)
            .content(&main_view)
            .min_sidebar_width(210.0)
            .max_sidebar_width(270.0)
            .build();
        self.window.set_content(Some(&sidebar_split));

        let medium_breakpoint =
            adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 1000sp").expect("a condition"));
        medium_breakpoint.add_setter(&self.panel_split, "collapsed", Some(&true.to_value()));
        self.window.add_breakpoint(medium_breakpoint);
        let narrow_breakpoint =
            adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 760sp").expect("a condition"));
        narrow_breakpoint.add_setter(&sidebar_split, "collapsed", Some(&true.to_value()));
        narrow_breakpoint.add_setter(&self.panel_split, "collapsed", Some(&true.to_value()));
        self.play_bar.add_narrow_setters(&narrow_breakpoint);
        self.window.add_breakpoint(narrow_breakpoint);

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
        let split = sidebar_split.clone();
        let toggle_sidebar = gio::SimpleAction::new("sidebar", None);
        toggle_sidebar.connect_activate(move |_, _| split.set_show_sidebar(!split.shows_sidebar()));
        self.window.add_action(&toggle_sidebar);
    }

    fn add_actions(self: &This) {
        let add_action =
            |name: &str, run: fn(&This)| self.window.add_action(&ui::make_action(name, self, run));
        add_action("search", |w| {
            w.search_field.grab_focus();
        });
        add_action("show-all", |w| {
            w.set_filter(Filter::default());
            w.search_field.set_text("");
        });
        add_action("unpack-zips", |w| w.ask_about_zips());
        add_action("correct", |w| w.correct_sounds());
        add_action("favourite", |w| w.toggle_favourite());
        add_action("undo", |w| w.undo_last_change());
        add_action("new-machine", |w| w.edit_machine(None));
        add_action("add-folder", |w| w.add_folder());
        add_action("add-zips", |w| w.add_zips());
        add_action("folders", |w| w.show_folders());
        add_action("new-kit", |w| w.ask_for_new_collection(library::CollectionKind::Kit, vec![]));
        add_action("new-pack", |w| w.ask_for_new_collection(library::CollectionKind::Pack, vec![]));
        add_action("add-to-open", |w| w.add_chosen_to_open_collection());
        add_action("add-heard", |w| w.add_to_open_collection_or_ask());
        add_action("mute", |w| w.play_bar.toggle_mute());
        add_action("rename-open", |w| {
            if let Some(id) = w.panel.open_collection_id() {
                w.rename_collection(id);
            }
        });
        add_action("delete-open", |w| {
            if let Some(id) = w.panel.open_collection_id() {
                w.delete_collection(id);
            }
        });
        add_action("close-kit", |w| w.close_collection());
        add_action("export", |w| w.export_open_collection());
        add_action("send", |w| w.send_open_collection());
        add_action("stop", |w| w.stop_flag.borrow().store(true, std::sync::atomic::Ordering::Relaxed));
        add_action("heard-to-new-kit", |w| {
            w.ask_for_new_collection(library::CollectionKind::Kit, w.sound_ids_to_add())
        });
        add_action("heard-to-new-pack", |w| {
            w.ask_for_new_collection(library::CollectionKind::Pack, w.sound_ids_to_add())
        });
        // These actions take a value from the menu they are in: a path, or the id of a kit or pack.
        let add_folder_action = |name: &str, run: fn(&This, PathBuf)| {
            self.window.add_action(&ui::make_action_with_parameter(name, self, move |w, path: String| {
                run(w, path.into())
            }))
        };
        add_folder_action("go-to", |w, folder| w.go_to_folder(Some(folder)));
        add_folder_action("only-folder", |w, folder| w.show_only_folder(folder));
        add_folder_action("leave-out", |w, folder| w.leave_out_folder(folder));
        add_folder_action("open-folder", |w, folder| w.open_in_file_manager(&folder));
        add_folder_action("show-in-files", |w, path| w.show_in_file_manager(&path));
        add_folder_action("kit-from-folder", |w, folder| w.create_kit_from_folder(&folder));
        add_folder_action("ready-kits", |w, folder| w.choose_ready_kits(folder));
        self.window.add_action(&ui::make_action_with_parameter("open-group", self, |w, id: String| {
            w.toggle_group(id.into())
        }));
        let add_collection_action = |name: &str, run: fn(&This, i64)| {
            self.window.add_action(&ui::make_action_with_parameter(name, self, move |w, id: i64| run(w, id)))
        };
        add_collection_action("open-kit", |w, id| w.open_collection(id));
        add_collection_action("rename-kit", |w, id| w.rename_collection(id));
        add_collection_action("delete-kit", |w, id| w.delete_collection(id));
        add_collection_action("heard-to", |w, id| w.add_sounds(id, w.sound_ids_to_add(), 1));
        add_action("shortcuts", |w| keys::shortcuts_dialog().present(Some(&w.window)));
        add_action("about", |w| w.show_about());
        add_action("close", |w| w.window.close());
        let weak = Rc::downgrade(self);
        self.window.add_action(&ui::make_switch_action("grid", settings::shows_grid(), move |on| {
            if let Some(w) = weak.upgrade() {
                w.set_shows_grid(on);
            }
        }));
        let weak = Rc::downgrade(self);
        self.window.add_action(&ui::make_switch_action("groups", settings::shows_groups(), move |on| {
            if let Some(w) = weak.upgrade() {
                w.set_shows_groups(on);
            }
        }));
        let weak_play_bar = Rc::downgrade(&self.play_bar);
        self.window.add_action(&ui::make_switch_action("repeat", settings::is_repeating(), move |on| {
            settings::set_repeating(on);
            if let Some(play_bar) = weak_play_bar.upgrade() {
                play_bar.set_repeating(on);
            }
        }));
        self.window.add_action(&ui::make_switch_action(
            "play-at-once",
            settings::plays_when_chosen(),
            settings::set_plays_when_chosen,
        ));
    }

    fn connect_signals(self: &This) {
        // Unpacking, exporting and sending are stopped first, so that nothing half done stays on the disk. If the
        // user closes the window a second time, it closes at once.
        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |_| match weak.upgrade() {
            Some(w) if w.is_working.get() && !w.is_closing.replace(true) => {
                w.stop_flag.borrow().store(true, std::sync::atomic::Ordering::Relaxed);
                w.work_label.set_text(&t!("window.stopping"));
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        let weak = Rc::downgrade(self);
        self.search_field.connect_search_changed(move |search_field| {
            let Some(w) = weak.upgrade() else { return };
            let filter =
                Filter { search_text: search_field.text().trim().to_owned(), ..w.filter.borrow().clone() };
            if filter.search_text != w.filter.borrow().search_text {
                w.set_filter(Filter { group: None, ..filter });
            }
        });
        // Down or Return in the search field moves the focus to the sounds that were found.
        let key_controller = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        key_controller.connect_key_pressed(move |_, key, _, _| {
            let Some(w) = weak.upgrade() else { return glib::Propagation::Proceed };
            if key == gdk::Key::Down || key == gdk::Key::Return {
                w.visible_item_view().focus_chosen_or_first();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.search_field.add_controller(key_controller);

        self.connect_item_view(&self.list.item_view);
        self.connect_item_view(&self.grid.item_view);
        let weak = Rc::downgrade(self);
        self.grid.connect_tile_menu_asked(move |tile, tile_widget, x, y| {
            if let Some(w) = weak.upgrade() {
                w.show_tile_menu(tile, tile_widget, x, y);
            }
        });
        let weak = Rc::downgrade(self);
        self.list.connect_sort_changed(move || {
            let Some(w) = weak.upgrade() else { return };
            let (sort_by, is_reversed) = w.list.sort_order();
            browse::sort_sounds(&mut w.data.borrow_mut().sounds, sort_by, is_reversed);
            w.show_sounds();
        });
        let weak = Rc::downgrade(self);
        self.list.view.connect_activate(move |_, position| {
            if let Some(w) = weak.upgrade() {
                w.activate_item(position);
            }
        });
        let weak = Rc::downgrade(self);
        self.grid.view.connect_activate(move |_, position| {
            if let Some(w) = weak.upgrade() {
                w.activate_item(position);
            }
        });

        let weak = Rc::downgrade(self);
        self.panel.connect_action(move |panel_action| {
            if let Some(w) = weak.upgrade() {
                w.handle_panel_action(panel_action);
            }
        });
        let weak = Rc::downgrade(self);
        self.play_bar.on_error.replace(Some(Box::new(move |text| {
            if let Some(w) = weak.upgrade() {
                w.show_message(&text);
            }
        })));
        self.connect_keyboards();
    }

    /// Connects the signals that the list and the grid both have.
    fn connect_item_view(self: &This, item_view: &Rc<items::ItemView>) {
        let weak = Rc::downgrade(self);
        item_view.connect_choice_changed(move || {
            let Some(w) = weak.upgrade() else { return };
            // (Nothing plays when several sounds are chosen.)
            if let (1, Some(sound)) = w.visible_item_view().chosen_count_and_first() {
                w.play_or_show_sound(&sound.path, w.is_action_on("play-at-once"));
            }
            w.set_played_group(w.visible_item_view().chosen_group());
        });
        let weak = Rc::downgrade(self);
        item_view.connect_menu_asked(move |x, y| {
            if let Some(w) = weak.upgrade() {
                w.show_sounds_menu(x, y);
            }
        });
        let key_controller = gtk::EventControllerKey::new();
        key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        key_controller.connect_key_pressed(move |_, key, _, state| {
            use glib::Propagation::{Proceed, Stop};
            let Some(w) = weak.upgrade() else { return Proceed };
            let modifiers = state & gtk::accelerator_get_default_mod_mask();
            let no_modifiers = gdk::ModifierType::empty();
            match key {
                gdk::Key::space if modifiers == no_modifiers => w.play_or_stop(),
                gdk::Key::Return | gdk::Key::KP_Enter if modifiers == keys::MAIN_MODIFIER => {
                    w.put_chosen_in_slot()
                }
                gdk::Key::Menu => w.show_menu_at_focus(),
                gdk::Key::F10 if modifiers == gdk::ModifierType::SHIFT_MASK => w.show_menu_at_focus(),
                gdk::Key::BackSpace if modifiers == no_modifiers => w.go_up(),
                gdk::Key::Right if modifiers == no_modifiers && w.open_or_close_group_by_key(true) => {}
                gdk::Key::Left if modifiers == no_modifiers && w.open_or_close_group_by_key(false) => {}
                _ => return Proceed,
            }
            Stop
        });
        item_view.view.add_controller(key_controller);
    }

    /// Does what Return or a double click does on the item at this position in the list or grid.
    fn activate_item(self: &This, position: u32) {
        match self.visible_item_view().item_at(position) {
            Some(items::ShownItem::Tile(tile)) => self.open_tile_target(&tile.target),
            Some(items::ShownItem::Group(group, _)) => self.toggle_group(group.id.clone()),
            _ if self.panel.open_collection_id().is_some() => self.add_chosen_to_open_collection(),
            _ => self.play_bar.play_from_start(),
        }
    }

    /// Turns an action on or off. Buttons and menu rows for an action that is off are grey.
    fn set_action_enabled(&self, action: &str, is_enabled: bool) {
        if let Some(simple_action) = self.window.lookup_action(action).and_downcast::<gio::SimpleAction>() {
            simple_action.set_enabled(is_enabled);
        }
    }

    fn is_action_on(&self, action: &str) -> bool {
        self.window.action_state(action).and_then(|state| state.get::<bool>()).unwrap_or(false)
    }

    /// Puts a sound in the player, and plays it if `plays` is true.
    fn play_or_show_sound(&self, path: &Path, plays: bool) {
        if plays {
            self.play_bar.play(path)
        } else {
            self.play_bar.show_without_playing(path)
        }
        self.set_action_enabled("add-heard", true);
    }

    fn play_or_stop(&self) {
        self.play_bar.play_or_stop();
    }

    pub fn show_message(&self, text: &str) {
        self.show_message_with_button(text, None);
    }

    /// Shows a message for six seconds. `button`: the text of a button in it, and the action that the button runs.
    fn show_message_with_button(&self, text: &str, button: Option<(&str, &str)>) {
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
    fn reload_library(self: &This) {
        let reading_number = self.latest_reading_number.get() + 1;
        self.latest_reading_number.set(reading_number);
        let (db_path, order, weak) = (self.db_path.clone(), self.list.sort_order(), Rc::downgrade(self));
        let wanted_collection_id = self.wanted_collection_id.get();
        let (old_sounds, groups) = {
            let data = self.data.borrow();
            (data.sounds.clone(), data.groups.clone())
        };
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                read_library(&db_path, order, wanted_collection_id, &old_sounds, &groups)
            })
            .await;
            let Some(w) = weak.upgrade().filter(|w| w.latest_reading_number.get() == reading_number) else {
                return;
            };
            match result {
                Ok(Ok(mut data)) => {
                    // The user has chosen another order in the meantime.
                    let new_order = w.list.sort_order();
                    if new_order != order {
                        browse::sort_sounds(&mut data.sounds, new_order.0, new_order.1);
                    }
                    let machine_names =
                        data.machines.iter().map(|machine| (machine.id, machine.name.clone())).collect();
                    w.list.machine_names.replace(machine_names);
                    let open_collection = data.open_collection.take();
                    for (facet, existing) in
                        [(browse::Facet::Machine, &data.machines), (browse::Facet::Tag, &data.tags)]
                    {
                        w.filter.borrow_mut().drop_missing_choices(facet, existing);
                    }
                    // (The open group is closed if its files are gone.)
                    w.filter.borrow_mut().group.take_if(|id| data.groups.group_name(id).is_none());
                    w.grid.pictures.set_left_out_folders(std::mem::take(&mut data.left_out_folders));
                    w.data.replace(data);
                    if w.wanted_collection_id.get() == wanted_collection_id {
                        w.show_collection(open_collection);
                    } else {
                        // The user has opened another kit or pack in the meantime.
                        w.load_open_collection();
                    }
                    w.show_sounds();
                    w.announce_zips();
                }
                Ok(Err(e)) if backup::is_damage(&e) => {}
                Ok(Err(e)) => w.show_message(&t!("error.library", error = e)),
                Err(_) => {}
            }
        });
    }

    /// Shows what the filter lets through.
    fn show_sounds(self: &This) {
        let data = self.data.borrow();
        let filter = self.filter.borrow().clone();
        let group_sounds = filter.group.as_ref().map(|id| {
            let mut sounds = data.groups.sounds_of_group(id, &data.sounds);
            self.sort_group_sounds(&mut sounds);
            sounds
        });
        let shown = browse::filter_sounds(group_sounds.as_ref().unwrap_or(&data.sounds), &filter);
        let (total, shown_count) = (data.sounds.len(), shown.sounds.len());
        self.count_label.set_text(&if shown_count == total {
            tn!("count.sounds", total)
        } else {
            tn!("count.shown", shown_count, all = total)
        });
        let is_grid = self.is_action_on("grid");
        let page = match (total, shown_count) {
            (0, _) if data.roots.is_empty() => "empty",
            (_, 0) if !filter.is_empty() => "nothing",
            _ if is_grid => "grid",
            _ => "list",
        };
        self.pages.set_visible_child_name(page);
        self.view_header.set_visible(page != "empty");
        self.show_all_button.set_visible(!filter.is_empty());
        self.set_action_enabled("undo", !self.undoable_changes.borrow().is_empty());
        self.set_action_enabled("add-heard", self.play_bar.current_path().is_some());
        self.show_which_collection_is_open(&data.collections);
        let group_name = filter.group.as_ref().and_then(|id| data.groups.group_name(id));
        self.show_breadcrumbs(filter.folder.as_deref(), &data.roots, group_name);
        let contents = FilterContents {
            filter: &filter,
            counts: &shown.counts,
            sound_count: total,
            favourite_count: data.sounds.iter().filter(|sound| sound.is_favourite).count(),
            machines: &data.machines,
            tags: &data.tags,
        };
        self.sidebar.show_contents(&contents);
        self.filter_bar.show_contents(&contents);
        let items = if is_grid {
            self.grid_items(&data, &filter, shown.sounds)
        } else {
            self.sound_items(&data, &filter, shown.sounds)
        };
        drop(data);
        let is_new_filter = self.shown_filter.replace(filter.clone()) != filter;
        self.visible_item_view().show_items(items, is_new_filter);
        self.set_played_group(self.visible_item_view().chosen_group());
    }

    fn set_filter(self: &This, filter: Filter) {
        if *self.filter.borrow() != filter {
            self.filter.replace(filter);
            self.show_sounds();
        }
    }

    fn handle_row_action(self: &This, row_action: RowAction) {
        let mut filter = Filter { group: None, ..self.filter.borrow().clone() };
        match row_action {
            RowAction::ShowAll => {
                return WidgetExt::activate_action(&self.window, "win.show-all", None).unwrap_or(());
            }
            RowAction::ToggleFavourites => filter.is_favourites_only = !filter.is_favourites_only,
            RowAction::ChooseOnly(facet, value) => filter.choose_only(facet, value),
            RowAction::Toggle(facet, value) => filter.toggle(facet, value),
            RowAction::ClearFacet(facet) => drop(filter.chosen_values.remove(&facet)),
            RowAction::OpenCollection(id) if self.panel.open_collection_id() == Some(id) => {
                return self.close_collection();
            }
            RowAction::OpenCollection(id) => return self.open_collection(id),
            RowAction::NewMachine => return self.edit_machine(None),
            RowAction::EditMachine(id) => return self.edit_machine(Some(id)),
        }
        self.set_filter(filter);
    }

    /// Changes something in the library with `write`, in a way that can be undone. `description` is what the user
    /// is told was undone. `on_success` gets what `write` returned.
    fn change_library<T: Send + 'static>(
        self: &This,
        description: String,
        write: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
        on_success: impl FnOnce(&This, T) + 'static,
    ) {
        let (weak, writer) = (Rc::downgrade(self), self.writer.clone());
        glib::spawn_future_local(async move {
            let result = writer.run(move |conn| library::make_undoable_change(conn, write)).await;
            let Some(w) = weak.upgrade() else { return };
            match result {
                Ok((value, undo_steps)) => {
                    if !undo_steps.is_empty() {
                        let mut undoable_changes = w.undoable_changes.borrow_mut();
                        undoable_changes.push((description, undo_steps));
                        if undoable_changes.len() > MAX_UNDOABLE_CHANGES {
                            undoable_changes.remove(0);
                        }
                    }
                    on_success(&w, value);
                    w.reload_library();
                }
                Err(e) => {
                    w.show_message(&t!("error.library", error = e));
                    w.load_open_collection();
                }
            }
        });
    }

    fn undo_last_change(self: &This) {
        let Some((description, undo_steps)) = self.undoable_changes.borrow_mut().pop() else { return };
        let (weak, writer) = (Rc::downgrade(self), self.writer.clone());
        glib::spawn_future_local(async move {
            let steps_to_run = undo_steps.clone();
            let result = writer.run(move |conn| library::undo(conn, &steps_to_run)).await;
            let Some(w) = weak.upgrade() else { return };
            match result {
                Ok(()) => w.show_message(&t!("window.undone", what = description)),
                Err(e) => {
                    w.show_message(&t!("error.library", error = e));
                    // (So that it can be tried again.)
                    w.undoable_changes.borrow_mut().push((description, undo_steps));
                }
            }
            w.reload_library();
        });
    }

    fn chosen_sound_ids(&self) -> Vec<i64> {
        self.visible_item_view().chosen_main_sounds().iter().map(|sound| sound.id).collect()
    }

    fn toggle_favourite(self: &This) {
        let chosen = self.visible_item_view().all_chosen_sounds();
        if chosen.is_empty() {
            return;
        }
        let is_favourite = !chosen.iter().all(|sound| sound.is_favourite);
        let ids: Vec<i64> = chosen.iter().map(|sound| sound.id).collect();
        self.change_library(
            t!("done.favourite"),
            move |conn| library::set_favourite(conn, &ids, is_favourite),
            |_, ()| (),
        );
    }

    fn correct_sounds(self: &This) {
        let sounds = self.visible_item_view().all_chosen_sounds();
        if sounds.is_empty() {
            return;
        }
        let ids: Vec<i64> = sounds.iter().map(|sound| sound.id).collect();
        let (machines, tags, genres) = {
            let data = self.data.borrow();
            let genres: HashSet<String> = data
                .sounds
                .iter()
                .filter(|sound| !sound.genre.is_empty())
                .map(|sound| sound.genre.to_string())
                .collect();
            let mut genres: Vec<String> = genres.into_iter().collect();
            genres.sort_by(|a, b| browse::compare_names(a, b));
            (data.machines.clone(), data.tags.clone(), genres)
        };
        let weak = Rc::downgrade(self);
        dialogs::ask_correction(&self.window, &sounds, &genres, &machines, &tags, move |correction| {
            let Some(w) = weak.upgrade() else { return };
            let has_genre =
                correction.category_values.iter().any(|(group, _)| *group == library::Category::Genre);
            let write = move |conn: &Connection| {
                for (group, value) in &correction.category_values {
                    library::correct_category(conn, &ids, *group, value.as_deref())?;
                }
                for (machine, is_set) in &correction.machines {
                    library::set_from_machine(conn, &ids, *machine, *is_set)?;
                }
                for (tag, is_set) in &correction.tags {
                    library::set_tag(conn, &ids, tag, *is_set)?;
                }
                Ok(())
            };
            w.change_library(t!("done.correct"), write, move |w, ()| {
                // A genre that the user has just made up may also be in the names of other files.
                if has_genre {
                    w.scanner.send(ScannerCommand::Scan);
                }
            });
        });
    }

    fn edit_machine(self: &This, id: Option<i64>) {
        let data = self.data.borrow();
        let current_machine = id.and_then(|id| {
            let name = data.machines.iter().find(|machine| machine.id == id)?.name.clone();
            let words = library::machine_spellings(&self.conn, id).ok()?;
            let excluded = library::sounds_not_from_machine(&self.conn, id).ok()?;
            Some(dialogs::CurrentMachine { id, name, spellings: words, excluded })
        });
        let id = current_machine.as_ref().map(|machine| machine.id);
        let other_names: Vec<String> = data
            .machines
            .iter()
            .filter(|machine| Some(machine.id) != id)
            .map(|machine| machine.name.to_lowercase())
            .collect();
        let is_taken = move |name: &str| other_names.contains(&name.to_lowercase());
        let (weak, weak_for_delete) = (Rc::downgrade(self), Rc::downgrade(self));
        let save = move |answer: dialogs::MachineAnswer| {
            let Some(w) = weak.upgrade() else { return };
            let write = move |conn: &Connection| {
                library::save_machine(
                    conn,
                    id,
                    &answer.name,
                    &answer.spellings,
                    &answer.included,
                    &answer.excluded,
                )
            };
            w.change_library(t!("done.machine"), write, |w, saved| {
                if saved.is_none() {
                    w.show_message(&t!("machine.taken"));
                }
                w.scanner.send(ScannerCommand::Scan);
            });
        };
        let delete = move || {
            let (Some(w), Some(id)) = (weak_for_delete.upgrade(), id) else { return };
            w.delete_machine(id);
        };
        dialogs::ask_machine(
            &self.window,
            current_machine,
            data.sounds.clone(),
            data.roots.clone(),
            is_taken,
            save,
            delete,
        );
    }

    fn delete_machine(self: &This, id: i64) {
        let name = self
            .data
            .borrow()
            .machines
            .iter()
            .find(|machine| machine.id == id)
            .map(|machine| machine.name.clone());
        let (Some(name), weak) = (name, Rc::downgrade(self)) else { return };
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            let title = t!("machine.delete_title", name = name);
            let (body, button) = (t!("machine.delete_body"), t!("common.delete"));
            let is_sure = ui::confirm_removal(&window, &title, &body, &button).await;
            let (true, Some(w)) = (is_sure, weak.upgrade()) else { return };
            let mut filter = w.filter.borrow().clone();
            if filter.is_chosen(browse::Facet::Machine, &browse::FacetValue::Id(id)) {
                filter.toggle(browse::Facet::Machine, browse::FacetValue::Id(id));
            }
            w.set_filter(filter);
            w.change_library(
                t!("done.machine_deleted"),
                move |conn| library::delete_machine(conn, id),
                |w, ()| {
                    let undo_label = t!("common.undo");
                    w.show_message_with_button(&t!("done.machine_deleted"), Some((&undo_label, "win.undo")));
                },
            );
        });
    }

    fn show_menu_at_focus(self: &This) {
        if self.is_action_on("grid") && self.grid.ask_for_tile_menu_at_focus() {
            return;
        }
        let (x, y) = self.visible_item_view().menu_place_at_focus();
        self.show_sounds_menu(x, y);
    }

    /// The menu of the chosen sounds.
    fn show_sounds_menu(self: &This, x: f64, y: f64) {
        let Some(sound) = self.visible_item_view().chosen_count_and_first().1 else { return };
        let (Some(path), Some(folder)) = (sound.path.to_str(), sound.path.parent().and_then(Path::to_str))
        else {
            return;
        };
        let menu = gio::Menu::new();
        let add_section = |items: &[(String, String)]| menu.append_section(None, &ui::make_menu(items));
        if let Some((_, items::ShownItem::Group(group, is_open))) =
            self.visible_item_view().only_chosen_item()
        {
            let name = if is_open { t!("common.close") } else { t!("menu.open") };
            add_section(&[(name, ui::action_name_with("win.open-group", &&*group.id))]);
        }
        add_section(&[
            (t!("menu.correct"), "win.correct".into()),
            (t!("menu.favourite"), "win.favourite".into()),
        ]);
        if self.panel.open_collection_id().is_some() {
            add_section(&[(t!("menu.add_to_open"), "win.add-to-open".into())]);
        }
        self.add_ready_kits_item(&menu, &sound.path);
        add_section(&[
            (t!("menu.kit_from_folder"), ui::action_name_with("win.kit-from-folder", &folder)),
            (t!("menu.only_folder"), ui::action_name_with("win.only-folder", &folder)),
            (t!("menu.open_folder"), ui::action_name_with("win.show-in-files", &path)),
            (t!("menu.leave_out"), ui::action_name_with("win.leave-out", &folder)),
        ]);
        self.pop_up_menu(&menu, &self.visible_item_view().view, x, y);
    }

    fn show_only_folder(self: &This, folder: PathBuf) {
        self.set_filter(Filter { folder: Some(folder), ..Filter::default() });
        self.search_field.set_text("");
        self.visible_item_view().focus_first_item();
    }

    fn leave_out_folder(self: &This, folder: PathBuf) {
        // (One of the library's own folders can't be left out, only removed. The user does that in this dialog.)
        if self.data.borrow().roots.contains(&folder) {
            return self.show_folders();
        }
        self.show_message(&t!("folders.was_left_out", name = fsx::name_of(&folder)));
        self.scanner.send(ScannerCommand::LeaveOut(folder));
    }

    fn show_in_file_manager(&self, path: &Path) {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        launcher.open_containing_folder(
            Some(&self.window),
            gio::Cancellable::NONE,
            self.open_failure_handler(),
        );
    }

    /// Gives the function to call when the file manager has been asked to open a folder. If that failed, the function
    /// tells the user why.
    fn open_failure_handler(&self) -> impl FnOnce(Result<(), glib::Error>) + 'static {
        let weak = self.toasts.downgrade();
        move |result| {
            if let (Err(e), Some(toasts)) = (result, weak.upgrade()) {
                toasts.add_toast(adw::Toast::new(&glib::markup_escape_text(&e.to_string())));
            }
        }
    }

    fn handle_scanner_event(self: &This, event: ScannerEvent) {
        match event {
            ScannerEvent::ScanRunning(is_scanning) => {
                if !self.is_working.get() {
                    self.work_stop_button.set_visible(false);
                    self.work_progress_bar.set_visible(false);
                    self.work_label.set_text(&t!("window.scanning"));
                    // (Most scans are over before one could read it.)
                    self.work_bar.set_reveal_child(is_scanning && self.data.borrow().sounds.is_empty());
                }
            }
            ScannerEvent::Progress(read_count, total) => {
                if !self.is_working.get() {
                    self.work_label.set_text(&t!("window.reading", done = read_count, total = total));
                    self.work_progress_bar.set_visible(true);
                    self.work_progress_bar.set_fraction(read_count as f64 / total.max(1) as f64);
                    self.work_bar.set_reveal_child(total > 500);
                }
            }
            ScannerEvent::Scanned { is_settled, has_changes } => {
                self.are_folders_settled.set(is_settled);
                // (It may only have been a cover that came or went.)
                self.grid.pictures.reload_all(has_changes);
                if has_changes {
                    // (Once the library has been read, zip files are announced too.)
                    self.reload_library();
                } else {
                    self.announce_zips();
                }
            }
            ScannerEvent::FoldersChanged => self.reload_library(),
            ScannerEvent::Error(e) => self.show_message(&t!("error.library", error = e)),
            ScannerEvent::BackupFailed(e) => self.show_message(&t!("backup.failed", error = e)),
            ScannerEvent::Damaged(e) => self.ask_about_damaged_library(&e),
        }
    }

    /// Asks what to do about a damaged library. Nothing is written until the user has answered.
    fn ask_about_damaged_library(self: &This, error: &str) {
        glib::g_warning!("digistiph", "library: {error}");
        if self.has_asked_about_damage.replace(true) {
            return;
        }
        let latest_backup = library::TABLES.latest_good_backup(&self.db_path);
        let body = match &latest_backup {
            Some(backup) => t!("backup.damaged_body", time = backup.time()),
            None => t!("backup.damaged_body_none"),
        };
        let dialog = adw::AlertDialog::new(Some(&t!("backup.damaged_heading")), Some(&body));
        dialog.add_response("cancel", &t!("backup.not_now"));
        dialog.add_response("empty", &t!("backup.start_empty"));
        dialog.set_response_appearance("empty", adw::ResponseAppearance::Destructive);
        if latest_backup.is_some() {
            dialog.add_response("back", &t!("backup.go_back"));
            dialog.set_response_appearance("back", adw::ResponseAppearance::Suggested);
        }
        dialog.set_close_response("cancel");
        ui::wrap_button_labels(&dialog);
        let weak = Rc::downgrade(self);
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            let answer = dialog.choose_future(Some(&window)).await;
            let Some(w) = weak.upgrade() else { return };
            let result = match answer.as_str() {
                "back" => library::TABLES.restore_backup(&w.db_path, backup::LATEST_GOOD),
                "empty" => library::TABLES.start_empty(&w.db_path),
                _ => return,
            };
            match result {
                // This window still has the old library file open, so a new window takes its place.
                Ok(replaced) => {
                    let Some(app) = w.window.application().and_downcast::<adw::Application>() else { return };
                    let new_window = Window::new(&app);
                    new_window.window.present();
                    w.window.destroy();
                    // (Said before the window is on the screen, nobody would see it.)
                    let text = replaced.text();
                    glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || {
                        new_window.show_message(&text)
                    });
                }
                Err(e) => w.show_message(&t!("error.library", error = e)),
            }
        });
    }

    fn show_about(&self) {
        let about_dialog = adw::AboutDialog::builder()
            .application_name("Digistiph")
            .application_icon(crate::APP_ID)
            .version(env!("CARGO_PKG_VERSION"))
            .comments(t!("about.comments"))
            .license_type(gtk::License::MitX11)
            .build();
        about_dialog.present(Some(&self.window));
    }
}

/// Replaces each new sound that is equal to the old one with the same id by the old object.
fn reuse_unchanged_sounds(old_sounds: &[Arc<Sound>], new_sounds: &mut [Arc<Sound>]) {
    let old_sounds_by_id: std::collections::HashMap<i64, &Arc<Sound>> =
        old_sounds.iter().map(|sound| (sound.id, sound)).collect();
    for sound in new_sounds {
        if let Some(old) = old_sounds_by_id.get(&sound.id).filter(|old| ***old == *sound) {
            *sound = (*old).clone();
        }
    }
}
