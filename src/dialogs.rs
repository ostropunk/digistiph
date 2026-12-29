//! The questions the window asks: a name, how sounds are sorted, a machine, the library's folders, an export.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::ui;
use digistiph_core::audio::ChannelMode;
use digistiph_core::library::{self, Category, MachinePlace, NamedId, Sound, WaitingZip};
use digistiph_core::samplers::{ProjectTemplate, Sampler};
use digistiph_core::zips::Room;
use digistiph_core::{classify, format, names};

/// A dialog's page of rows under a header with Cancel and `button`.
fn page(title: &str, button: &str) -> (adw::Dialog, adw::PreferencesPage, gtk::Button) {
    let content = adw::PreferencesPage::new();
    let header = ui::dialog_header(title);
    header.set_show_end_title_buttons(false);
    let cancel = gtk::Button::with_label(&t!("common.cancel"));
    let save = gtk::Button::builder().label(button).css_classes(["suggested-action"]).build();
    header.pack_start(&cancel);
    header.pack_end(&save);
    let view = adw::ToolbarView::builder().content(&content).build();
    view.add_top_bar(&header);
    let dialog =
        adw::Dialog::builder().title(title).content_width(520).content_height(640).child(&view).build();
    let d = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(d) = d.upgrade() {
            d.close();
        }
    });
    (dialog, content, save)
}

/// Asks for a name; `None` if the user goes back.
pub async fn ask_name(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    now: &str,
    button: &str,
) -> Option<String> {
    let entry = adw::EntryRow::builder().title(t!("common.name")).text(now).activates_default(true).build();
    let rows =
        gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    rows.append(&entry);
    let dialog = adw::AlertDialog::builder().heading(heading).extra_child(&rows).build();
    let d = dialog.downgrade();
    entry.connect_changed(move |e| {
        if let Some(d) = d.upgrade() {
            d.set_response_enabled("yes", !e.text().trim().is_empty());
        }
    });
    let e = entry.clone();
    dialog.connect_map(move |d| {
        d.set_response_enabled("yes", !e.text().trim().is_empty());
        e.grab_focus();
    });
    let is_yes = ui::ask(&dialog, parent, button, false).await;
    is_yes.then(|| entry.text().trim().to_owned()).filter(|n| !n.is_empty())
}

/// What the Sort dialog is to do with the chosen sounds.
#[derive(Clone, Debug, Default)]
pub struct Correction {
    /// As in `library::correct`.
    pub groups: Vec<(Category, Option<String>)>,
    pub machines: Vec<(i64, bool)>,
    pub tags: Vec<(String, bool)>,
}

/// A row to say yes or no to; whether the user has touched it.
fn switch(
    name: &str,
    sounds: &[Arc<Sound>],
    has: impl Fn(&Sound) -> bool,
) -> (adw::SwitchRow, Rc<Cell<bool>>) {
    let count = sounds.iter().filter(|s| has(s)).count();
    let row =
        adw::SwitchRow::builder().title(glib::markup_escape_text(name)).active(count == sounds.len()).build();
    if count > 0 && count < sounds.len() {
        row.set_subtitle(&tn!("count.shown", count, all = sounds.len()));
    }
    let touched = Rc::new(Cell::new(false));
    let t = touched.clone();
    row.connect_active_notify(move |r| {
        t.set(true);
        r.set_subtitle("");
    });
    (row, touched)
}

/// Asks what the sounds are.
pub fn correct(
    parent: &impl IsA<gtk::Widget>,
    sounds: &[Arc<Sound>],
    genres: &[String],
    machines: &[NamedId],
    tags: &[NamedId],
    done: impl FnOnce(Correction) + 'static,
) {
    let (dialog, content, save) = page(&tn!("correct.title", sounds.len()), &t!("common.save"));
    let group = adw::PreferencesGroup::new();
    let pick =
        |title: String, keys: Vec<String>, name: fn(&str) -> String, now: &dyn Fn(&Sound) -> Arc<str>| {
            // What each line does with the group; None: nothing.
            let mut lines: Vec<(String, Option<Option<String>>)> = vec![
                (t!("correct.keep"), None),
                (t!("correct.guess"), Some(None)),
                (t!("group.unsorted"), Some(Some(String::new()))),
            ];
            lines.extend(keys.into_iter().map(|k| (name(&k), Some(Some(k)))));
            let (all, does): (Vec<String>, Vec<_>) = lines.into_iter().unzip();
            let all: Vec<&str> = all.iter().map(String::as_str).collect();
            let row = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(&all)).build();
            row.set_enable_search(all.len() > 12);
            row.set_expression(Some(gtk::PropertyExpression::new(
                gtk::StringObject::static_type(),
                gtk::Expression::NONE,
                "string",
            )));
            // What they are now, if they are all the same.
            let first = now(&sounds[0]);
            if sounds.iter().all(|s| now(s) == first) {
                let shown = if first.is_empty() { t!("group.unsorted") } else { name(&first) };
                row.set_subtitle(&glib::markup_escape_text(&shown));
            }
            group.add(&row);
            (row, does)
        };
    let owned = |keys: &[&str]| keys.iter().map(|k| k.to_string()).collect::<Vec<_>>();
    let instrument = pick(t!("group.instrument"), owned(classify::INSTRUMENTS), names::instrument, &|s| {
        s.instrument.clone()
    });
    let kind = pick(t!("group.kind"), owned(classify::KINDS), names::kind, &|s| s.kind.clone());
    let genre = pick(t!("group.genre"), genres.to_vec(), str::to_owned, &|s| s.genre.clone());
    let new_genre = adw::EntryRow::builder().title(t!("correct.new_genre")).build();
    group.add(&new_genre);
    content.add(&group);

    let mut machine_rows = vec![];
    if !machines.is_empty() {
        let group = adw::PreferencesGroup::builder().title(t!("correct.machines")).build();
        for m in machines {
            let (row, touched) = switch(&m.name, sounds, |s| s.machines.contains(&m.id));
            group.add(&row);
            machine_rows.push((m.id, row, touched));
        }
        content.add(&group);
    }
    let group = adw::PreferencesGroup::builder().title(t!("correct.tags")).build();
    let new_tag = adw::EntryRow::builder().title(t!("correct.new_tag")).build();
    group.add(&new_tag);
    let mut tag_rows = vec![];
    for tag in tags {
        let (row, touched) = switch(&tag.name, sounds, |s| s.tags.contains(&tag.id));
        group.add(&row);
        tag_rows.push((tag.name.clone(), row, touched));
    }
    content.add(&group);

    let done = Cell::new(Some(done));
    let d = dialog.downgrade();
    let (genre_entry, tag_entry) = (new_genre.clone(), new_tag.clone());
    save.connect_clicked(move |_| {
        let mut c = Correction::default();
        for (group, (row, does)) in
            [(Category::Instrument, &instrument), (Category::Kind, &kind), (Category::Genre, &genre)]
        {
            let chosen = does.get(row.selected() as usize).cloned().flatten();
            c.groups.extend(chosen.map(|value| (group, value)));
        }
        let typed = genre_entry.text().trim().to_owned();
        if !typed.is_empty() {
            c.groups.retain(|(g, _)| *g != Category::Genre);
            c.groups.push((Category::Genre, Some(typed)));
        }
        c.machines =
            machine_rows.iter().filter(|(_, _, t)| t.get()).map(|(id, r, _)| (*id, r.is_active())).collect();
        c.tags =
            tag_rows.iter().filter(|(_, _, t)| t.get()).map(|(n, r, _)| (n.clone(), r.is_active())).collect();
        let typed = tag_entry.text().trim().to_owned();
        if !typed.is_empty() {
            c.tags.push((typed, true));
        }
        if let Some(d) = d.upgrade() {
            d.close();
        }
        if let Some(done) = done.take() {
            done(c);
        }
    });
    for entry in [&new_genre, &new_tag] {
        // (Weak: the button holds the entries.)
        let save = save.downgrade();
        entry.connect_entry_activated(move |_| {
            if let Some(save) = save.upgrade() {
                save.emit_clicked();
            }
        });
    }
    dialog.present(Some(parent));
}

/// What the machine dialog gives.
#[derive(Clone, Debug)]
pub struct MachineAnswer {
    pub name: String,
    pub words: Vec<String>,
    pub yes: Vec<i64>,
    pub no: Vec<i64>,
}

/// The machine that is changed, if it isn't a new one.
pub struct MachineNow {
    pub id: i64,
    pub name: String,
    pub words: Vec<String>,
    /// The sounds that the user said aren't from it.
    pub not: HashSet<i64>,
}

fn split_words(name: &str, others: &str) -> Vec<String> {
    let all = std::iter::once(name).chain(others.split(','));
    let mut out: Vec<String> = vec![];
    for w in all.map(str::trim).filter(|w| !w.is_empty()) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(w)) {
            out.push(w.to_owned());
        }
    }
    out
}

/// More places than this aren't shown; their sounds count all the same.
const MOST_PLACES: usize = 100;

/// Makes or changes a machine. The places its sounds are in are looked for on another thread.
pub fn machine(
    parent: &impl IsA<gtk::Widget>,
    now: Option<MachineNow>,
    sounds: Vec<Arc<Sound>>,
    roots: Vec<PathBuf>,
    is_taken: impl Fn(&str) -> bool + 'static,
    save: impl FnOnce(MachineAnswer) + 'static,
    delete: impl FnOnce() + 'static,
) {
    let title = if now.is_some() { t!("machine.edit_title") } else { t!("machine.new_title") };
    let (dialog, content, button) = page(&title, &t!("common.save"));
    let group = adw::PreferencesGroup::builder().description(t!("machine.about")).build();
    let name = adw::EntryRow::builder().title(t!("machine.name")).build();
    let words = adw::EntryRow::builder().title(t!("machine.words")).build();
    group.add(&name);
    group.add(&words);
    content.add(&group);
    let found = adw::PreferencesGroup::new();
    content.add(&found);
    let not = now.as_ref().map(|n| n.not.clone()).unwrap_or_default();
    if let Some(n) = &now {
        name.set_text(&n.name);
        let others: Vec<&str> = n.words.iter().filter(|w| **w != n.name).map(String::as_str).collect();
        words.set_text(&others.join(", "));
        let group = adw::PreferencesGroup::new();
        let row = adw::ButtonRow::builder().title(t!("common.delete")).build();
        // (Added to its own classes, not in place of them.)
        row.add_css_class("destructive-action");
        let (delete, d) = (Cell::new(Some(delete)), dialog.downgrade());
        row.connect_activated(move |_| {
            if let Some(d) = d.upgrade() {
                d.close();
            }
            if let Some(f) = delete.take() {
                f();
            }
        });
        group.add(&row);
        content.add(&group);
    }

    // Each place found, with its row if it has one.
    let places: Rc<RefCell<Vec<(MachinePlace, Option<adw::SwitchRow>)>>> = Rc::default();
    // What the user has said about a place stays so when the words change.
    let answers: Rc<PlaceAnswers> = Rc::default();
    let search = Arc::new((sounds, roots, not));
    let nr = Rc::new(Cell::new(0u64));
    let look = {
        let (n, w, b, places) = (name.downgrade(), words.downgrade(), button.downgrade(), places.clone());
        move || {
            let (Some(name), Some(words)) = (n.upgrade(), w.upgrade()) else { return };
            let typed = name.text().trim().to_owned();
            let (is_free, all) = (!is_taken(&typed), split_words(&typed, &words.text()));
            nr.set(nr.get() + 1);
            let (this, latest, search) = (nr.get(), nr.clone(), search.clone());
            let (b, found, places, answers) = (b.clone(), found.clone(), places.clone(), answers.clone());
            glib::spawn_future_local(async move {
                let find = move || {
                    let (sounds, roots, not) = &*search;
                    library::find_machine_places(sounds, roots, &all, not)
                };
                let Ok(now) = gio::spawn_blocking(find).await else { return };
                let Some(button) = b.upgrade().filter(|_| latest.get() == this) else { return };
                for row in places.borrow_mut().drain(..).filter_map(|(_, row)| row) {
                    found.remove(&row);
                }
                let count: usize = now.iter().map(|p| p.sounds.len() + p.excluded_sounds.len()).sum();
                found.set_title(&if is_free { tn!("machine.found", count) } else { t!("machine.taken") });
                let more = now.len().saturating_sub(MOST_PLACES);
                let more = (more > 0).then(|| tn!("machine.more_places", more));
                found.set_description(more.as_deref());
                for (i, place) in now.into_iter().enumerate() {
                    let row = (i < MOST_PLACES).then(|| place_row(&place, &answers));
                    if let Some(row) = &row {
                        found.add(row);
                    }
                    places.borrow_mut().push((place, row));
                }
                button.set_sensitive(!typed.is_empty() && is_free);
            });
        }
    };
    let look = Rc::new(look);
    button.set_sensitive(false);
    look();
    let rest = ui::Rest::default();
    for entry in [&name, &words] {
        let (look, rest, b) = (look.clone(), rest.clone(), button.downgrade());
        entry.connect_changed(move |_| {
            if let Some(button) = b.upgrade() {
                button.set_sensitive(false);
            }
            let look = look.clone();
            rest.after(250, move || look());
        });
        let b = button.downgrade();
        entry.connect_entry_activated(move |_| {
            // (Not while the search for its sounds is under way, when it is off.)
            if let Some(button) = b.upgrade().filter(|b| b.is_sensitive()) {
                button.emit_clicked();
            }
        });
    }
    let (save, d) = (Cell::new(Some(save)), dialog.downgrade());
    let (n, w) = (name.clone(), words.clone());
    button.connect_clicked(move |_| {
        let Some(save) = save.take() else { return };
        let (mut yes, mut no) = (vec![], vec![]);
        for (place, row) in places.borrow().iter() {
            let is_on = row.as_ref().map_or(place.has_machine_sounds, |r| r.is_active());
            if is_on { &mut yes } else { &mut no }.extend(&place.sounds);
            no.extend(&place.excluded_sounds);
        }
        let name = n.text().trim().to_owned();
        let answer = MachineAnswer { words: split_words(&name, &w.text()), name, yes, no };
        if let Some(d) = d.upgrade() {
            d.close();
        }
        save(answer);
    });
    dialog.connect_map(move |_| {
        name.grab_focus();
    });
    dialog.present(Some(parent));
}

/// The places that the user has turned on or off, by their names.
type PlaceAnswers = RefCell<HashMap<String, bool>>;

/// Whether a place counts: as the user said, or else as it was found.
fn is_place_on(place: &MachinePlace, answers: &PlaceAnswers) -> bool {
    answers.borrow().get(&place.name).copied().unwrap_or(place.has_machine_sounds)
}

/// The row of a place where a machine's sounds are.
fn place_row(place: &MachinePlace, answers: &Rc<PlaceAnswers>) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .title(glib::markup_escape_text(&place.name))
        .subtitle(tn!("count.sounds", place.sounds.len() + place.excluded_sounds.len()))
        .active(is_place_on(place, answers))
        .build();
    let (answers, name) = (answers.clone(), place.name.clone());
    row.connect_active_notify(move |r| {
        answers.borrow_mut().insert(name.clone(), r.is_active());
    });
    row
}

/// What the user does in the Folders dialog.
#[derive(Clone, Debug)]
pub enum FolderAct {
    Add,
    Remove(PathBuf),
    TakeBack(PathBuf),
    ChangePacks,
}

/// The library's folders. It closes with what is done in it.
pub fn folders(
    parent: &impl IsA<gtk::Widget>,
    roots: &[PathBuf],
    left_out: &[PathBuf],
    packs: Option<&Path>,
    act: impl Fn(FolderAct) + 'static,
) {
    let content = adw::PreferencesPage::new();
    let view = adw::ToolbarView::builder().content(&content).build();
    view.add_top_bar(&ui::dialog_header(&t!("folders.title")));
    let dialog = adw::Dialog::builder()
        .title(t!("folders.title"))
        .content_width(560)
        .content_height(520)
        .child(&view)
        .build();
    let act = Rc::new(act);
    let does = |what: FolderAct| {
        let (act, d) = (act.clone(), dialog.downgrade());
        move || {
            if let Some(d) = d.upgrade() {
                d.close();
            }
            act(what.clone());
        }
    };
    let list = |title: String,
                paths: &[PathBuf],
                icon: &str,
                label: &dyn Fn(&str) -> String,
                of: fn(PathBuf) -> FolderAct| {
        let group = adw::PreferencesGroup::builder().title(title).build();
        for path in paths {
            let name = digistiph_core::fsx::name_of(path);
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&name))
                .subtitle(glib::markup_escape_text(&path.to_string_lossy()))
                .build();
            let label = label(&name);
            let button = ui::row_button(icon, &label);
            let f = does(of(path.clone()));
            button.connect_clicked(move |_| f());
            row.add_suffix(&button);
            group.add(&row);
        }
        content.add(&group);
        group
    };
    let remove = |n: &str| t!("folders.remove", name = n);
    let group = list(t!("folders.in_library"), roots, "list-remove-symbolic", &remove, FolderAct::Remove);
    let add = adw::ButtonRow::builder().title(t!("folders.add")).start_icon_name("list-add-symbolic").build();
    let f = does(FolderAct::Add);
    add.connect_activated(move |_| f());
    group.add(&add);
    if !left_out.is_empty() {
        let back = |n: &str| t!("folders.take_back", name = n);
        list(t!("folders.left_out"), left_out, "list-add-symbolic", &back, FolderAct::TakeBack);
    }
    let group = adw::PreferencesGroup::builder().title(t!("folders.packs")).build();
    let shown = packs.map_or_else(|| t!("folders.packs_none"), |p| p.to_string_lossy().into_owned());
    let row = adw::ActionRow::builder().title(glib::markup_escape_text(&shown)).build();
    let label = t!("folders.packs_change");
    let button = ui::row_button("folder-open-symbolic", &label);
    let f = does(FolderAct::ChangePacks);
    button.connect_clicked(move |_| f());
    ui::row_presses(&row, &button);
    group.add(&row);
    content.add(&group);
    dialog.present(Some(parent));
}

/// A list with a row to choose the channels in, and that row.
fn channels_row(channels: ChannelMode) -> (gtk::ListBox, adw::ComboRow) {
    let rows =
        gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let named = ChannelMode::ALL.map(|c| match c {
        ChannelMode::AsTheyAre => t!("export.as_they_are"),
        ChannelMode::Mono => t!("export.mono"),
        ChannelMode::Stereo => t!("export.stereo"),
    });
    let named = named.each_ref().map(String::as_str);
    let which =
        adw::ComboRow::builder().title(t!("export.channels")).model(&gtk::StringList::new(&named)).build();
    which.set_selected(ChannelMode::ALL.iter().position(|c| *c == channels).unwrap_or(0) as u32);
    rows.append(&which);
    (rows, which)
}

fn chosen_channels(row: &adw::ComboRow) -> ChannelMode {
    ChannelMode::ALL.get(row.selected() as usize).copied().unwrap_or_default()
}

/// Says too if a project on the sampler has no room for so many sounds.
fn with_most(body: String, count: usize, sampler: Sampler) -> String {
    match sampler.max_sounds().filter(|most| count > *most) {
        Some(most) => {
            format!("{body}\n\n{}", t!("export.too_many", sampler = sampler.name(), most = most))
        }
        None => body,
    }
}

/// What there is to export.
pub struct Export<'a> {
    pub name: &'a str,
    pub count: usize,
    pub sampler: Sampler,
    /// The one to begin with.
    pub folder: PathBuf,
    pub channels: ChannelMode,
    /// What the user can give, so that it becomes a project; kept beside the library.
    pub pattern: Option<ProjectTemplate>,
    pub library: &'a Path,
}

/// A dialog to choose files with this ending in, called `what`.
pub fn file_chooser(title: &str, what: &str, ending: &str) -> gtk::FileDialog {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(what));
    filter.add_suffix(ending);
    let filters = gio::ListStore::from_iter([filter]);
    gtk::FileDialog::builder().title(title).modal(true).filters(&filters).build()
}

/// A row where the user gives what projects are made from. `dialog`: the one it is in.
fn pattern_row(
    window: &adw::ApplicationWindow,
    dialog: &adw::AlertDialog,
    pattern: ProjectTemplate,
    library: &Path,
) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(&pattern.title).build();
    let say = |row: &adw::ActionRow, text: &str| row.set_subtitle(&glib::markup_escape_text(text));
    let is_there = pattern.copy_path(library).is_file();
    say(&row, if is_there { &pattern.chosen_text } else { &pattern.missing_text });
    let button = ui::row_button("document-open-symbolic", &pattern.choose_text);
    ui::row_presses(&row, &button);
    let (window, dialog, weak) = (window.clone(), dialog.downgrade(), row.downgrade());
    let (pattern, library) = (Arc::new(pattern), library.to_path_buf());
    button.connect_clicked(move |_| {
        let (window, dialog, weak) = (window.clone(), dialog.clone(), weak.clone());
        let (pattern, library) = (pattern.clone(), library.clone());
        glib::spawn_future_local(async move {
            let chooser = file_chooser(&pattern.choose_text, &pattern.title, pattern.file_ending);
            let Some(from) = chooser.open_future(Some(&window)).await.ok().and_then(|f| f.path()) else {
                return;
            };
            // (An export meanwhile would do without it.)
            let can_export = |on: bool| dialog.upgrade().inspect(|d| d.set_response_enabled("yes", on));
            can_export(false);
            let (p, l) = (pattern.clone(), library.clone());
            let done = gio::spawn_blocking(move || p.save_copy(&from, &l)).await;
            can_export(true);
            let (Ok(done), Some(row)) = (done, weak.upgrade()) else { return };
            match done {
                Ok(()) => say(&row, &pattern.chosen_text),
                Err(e) if pattern.copy_path(&library).is_file() => {
                    say(&row, &t!("export.pattern_stays", error = e));
                }
                Err(e) => say(&row, &e.to_string()),
            }
        });
    });
    row
}

/// Asks how to export; gives the folder to make the new one in, and the channels.
pub async fn export(window: &adw::ApplicationWindow, ask: Export<'_>) -> Option<(PathBuf, ChannelMode)> {
    let Export { name, count, sampler, folder, channels, pattern, library } = ask;
    let folder = Rc::new(RefCell::new(folder));
    let (rows, which) = channels_row(channels);
    let place = adw::ActionRow::builder()
        .title(t!("export.folder"))
        .subtitle(glib::markup_escape_text(&folder.borrow().to_string_lossy()))
        .build();
    let label = t!("export.choose");
    let choose = ui::row_button("folder-open-symbolic", &label);
    ui::row_presses(&place, &choose);
    rows.append(&place);
    let (w, f, p) = (window.clone(), folder.clone(), place.downgrade());
    choose.connect_clicked(move |_| {
        let (w, f, p) = (w.clone(), f.clone(), p.clone());
        glib::spawn_future_local(async move {
            let now = f.borrow().clone();
            if let (Some(path), Some(p)) =
                (choose_folder(&w, &t!("export.choose"), Some(&now)).await, p.upgrade())
            {
                p.set_subtitle(&glib::markup_escape_text(&path.to_string_lossy()));
                f.replace(path);
            }
        });
    });
    let wanted = sampler.wav_format();
    let body = tn!(
        "export.body",
        count,
        bits = wanted.bits,
        rate = names::rate(wanted.rate),
        sampler = sampler.name()
    );
    let body = with_most(body, count, sampler);
    let dialog = adw::AlertDialog::builder()
        .heading(t!("export.title", name = name))
        .body(body)
        .extra_child(&rows)
        .build();
    if let Some(pattern) = pattern {
        rows.append(&pattern_row(window, &dialog, pattern, library));
    }
    if !ui::ask(&dialog, window, &t!("export.button"), false).await {
        return None;
    }
    Some((folder.borrow().clone(), chosen_channels(&which)))
}

/// Asks whether to send to the sampler; gives the channels. `about`: what that does.
pub async fn send(
    window: &adw::ApplicationWindow,
    name: &str,
    sampler: Sampler,
    about: String,
    count: usize,
    channels: ChannelMode,
) -> Option<ChannelMode> {
    let (rows, which) = channels_row(channels);
    let dialog = adw::AlertDialog::builder()
        .heading(t!("send.title", name = name, sampler = sampler.name()))
        .body(with_most(about, count, sampler))
        .extra_child(&rows)
        .build();
    ui::ask(&dialog, window, &t!("send.button"), false).await.then(|| chosen_channels(&which))
}

pub async fn choose_folder(
    window: &adw::ApplicationWindow,
    title: &str,
    from: Option<&Path>,
) -> Option<PathBuf> {
    let dialog = gtk::FileDialog::builder().title(title).modal(true).build();
    if let Some(from) = from.filter(|f| f.is_dir()) {
        dialog.set_initial_folder(Some(&gio::File::for_path(from)));
    }
    dialog.select_folder_future(Some(window)).await.ok()?.path()
}

/// Asks which packs in zip files to unpack: their zip files, or `None` for later. `room`: that on the disk
/// for some of them.
pub async fn unpack(
    parent: &impl IsA<gtk::Widget>,
    zips: &[WaitingZip],
    room: impl Fn(&[&WaitingZip]) -> Option<Room> + 'static,
) -> Option<HashSet<PathBuf>> {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .valign(gtk::Align::Start)
        .build();
    let check = || gtk::CheckButton::builder().active(true).valign(gtk::Align::Center).build();
    let row = |title: &str, about: &str, check: &gtk::CheckButton| {
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(title))
            .subtitle(glib::markup_escape_text(about))
            .activatable_widget(check)
            .build();
        row.add_prefix(check);
        list.append(&row);
    };
    let all = check();
    if zips.len() > 1 {
        row(&t!("zip.all"), "", &all);
    }
    let checks: Rc<Vec<(gtk::CheckButton, WaitingZip)>> = Rc::new(
        zips.iter()
            .map(|z| {
                let check = check();
                let about =
                    format!("{} · {}", tn!("count.sounds", z.sounds), format::file_size(z.unpacked_bytes));
                row(&z.name, &about, &check);
                (check, z.clone())
            })
            .collect(),
    );
    let text =
        |classes: &[&str]| gtk::Label::builder().wrap(true).xalign(0.0).css_classes(classes.to_vec()).build();
    let (body, needs) = (text(&[]), text(&["heading"]));
    body.set_text(&t!("zip.ask_body"));
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    content.append(&body);
    content.append(&needs);
    content.append(&list);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&content)
        .build();
    let view = adw::ToolbarView::builder().content(&scroll).build();
    let title = tn!("zip.ask_title", zips.len());
    view.add_top_bar(&ui::dialog_header(&title));
    let (later, go) = (
        gtk::Button::with_label(&t!("zip.later")),
        gtk::Button::builder().css_classes(["suggested-action"]).build(),
    );
    let buttons = gtk::Box::builder()
        .spacing(12)
        .homogeneous(true)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(18)
        .margin_end(18)
        .build();
    for b in [&later, &go] {
        b.set_hexpand(true);
        buttons.append(b);
    }
    view.add_bottom_bar(&buttons);
    view.set_bottom_bar_style(adw::ToolbarStyle::RaisedBorder);
    let dialog = adw::Dialog::builder().title(&title).content_width(480).child(&view).build();
    dialog.set_default_widget(Some(&go));

    // What the text and the button say follows the ticks.
    let is_setting = Rc::new(Cell::new(false));
    let update: Rc<dyn Fn()> = {
        let (checks, all, go) = (checks.clone(), all.clone(), go.clone());
        let is_setting = is_setting.clone();
        Rc::new(move || {
            if is_setting.get() {
                return;
            }
            let on: Vec<&WaitingZip> = checks.iter().filter(|(c, _)| c.is_active()).map(|(_, z)| z).collect();
            is_setting.set(true);
            all.set_active(on.len() == checks.len());
            all.set_inconsistent(!on.is_empty() && on.len() < checks.len());
            is_setting.set(false);
            let room = room(&on);
            let is_enough = room.is_none_or(|r| r.is_enough());
            needs.set_visible(room.is_some());
            if let Some(r) = room {
                let (need, free) = (format::file_size(r.needed), format::file_size(r.free));
                needs.set_text(&if is_enough {
                    t!("zip.room", need = need, free = free)
                } else {
                    t!("zip.too_little_room", need = need, free = free)
                });
            }
            go.set_sensitive(is_enough);
            go.set_label(&if on.is_empty() { t!("zip.none") } else { tn!("zip.unpack", on.len()) });
        })
    };
    update();
    for (check, _) in checks.iter() {
        // (Weak: it holds the ticks itself.)
        let update = Rc::downgrade(&update);
        check.connect_toggled(move |_| {
            if let Some(update) = update.upgrade() {
                update();
            }
        });
    }
    let (others, setting, weak) = (checks.clone(), is_setting, Rc::downgrade(&update));
    all.connect_toggled(move |all| {
        if setting.replace(true) {
            return;
        }
        for (check, _) in others.iter() {
            check.set_active(all.is_active());
        }
        setting.set(false);
        if let Some(update) = weak.upgrade() {
            update();
        }
    });

    let (tell, told) = async_channel::bounded(1);
    let (answer, d) = (tell.clone(), dialog.downgrade());
    go.connect_clicked(move |_| {
        let on = checks.iter().filter(|(c, _)| c.is_active()).map(|(_, z)| z.path.clone()).collect();
        let _ = answer.try_send(Some(on));
        if let Some(d) = d.upgrade() {
            d.close();
        }
    });
    let d = dialog.downgrade();
    later.connect_clicked(move |_| {
        if let Some(d) = d.upgrade() {
            d.close();
        }
    });
    // (Escape is for later too; an answer that was given stays the first.)
    dialog.connect_closed(move |_| drop(tell.try_send(None)));
    dialog.present(Some(parent));
    let answer = told.recv().await.ok().flatten();
    drop(update);
    answer
}

/// Tells of several things that went wrong, one on each line.
pub fn tell_all(parent: &impl IsA<gtk::Widget>, heading: &str, lines: &[String]) {
    const MOST: usize = 12;
    let mut text = lines.iter().take(MOST).cloned().collect::<Vec<_>>().join("\n");
    if lines.len() > MOST {
        text.push_str("\n…");
    }
    let dialog = adw::AlertDialog::new(Some(heading), Some(&text));
    dialog.add_response("close", &t!("common.close"));
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_stays_as_the_user_said() {
        let place = |is_on| MachinePlace {
            name: "Pack".into(),
            sounds: vec![],
            excluded_sounds: vec![],
            has_machine_sounds: is_on,
        };
        let answers = PlaceAnswers::default();
        assert!(is_place_on(&place(true), &answers) && !is_place_on(&place(false), &answers));
        for said in [true, false] {
            answers.borrow_mut().insert("Pack".into(), said);
            assert_eq!([true, false].map(|is_on| is_place_on(&place(is_on), &answers)), [said, said]);
        }
    }

    #[test]
    fn spellings() {
        assert_eq!(split_words("TR-909", "909, tr-909 ,, TR909"), ["TR-909", "909", "TR909"]);
        assert!(split_words(" ", ",").is_empty());
    }
}
