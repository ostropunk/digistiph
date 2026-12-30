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
use digistiph_core::ready_kits::FoundKit;
use digistiph_core::samplers::{KitFile, ProjectTemplate, Sampler};
use digistiph_core::zips::Room;
use digistiph_core::{classify, format, names};

/// Makes a dialog with a page of rows, and above it a header with a Cancel button and one named `button_label`.
fn form_dialog(title: &str, button_label: &str) -> (adw::Dialog, adw::PreferencesPage, gtk::Button) {
    let page = adw::PreferencesPage::new();
    let header = ui::dialog_header(title);
    header.set_show_end_title_buttons(false);
    let cancel_button = gtk::Button::with_label(&t!("common.cancel"));
    let confirm_button = gtk::Button::builder().label(button_label).css_classes(["suggested-action"]).build();
    header.pack_start(&cancel_button);
    header.pack_end(&confirm_button);
    let view = adw::ToolbarView::builder().content(&page).build();
    view.add_top_bar(&header);
    let dialog =
        adw::Dialog::builder().title(title).content_width(520).content_height(640).child(&view).build();
    let weak_dialog = dialog.downgrade();
    cancel_button.connect_clicked(move |_| {
        if let Some(dialog) = weak_dialog.upgrade() {
            dialog.close();
        }
    });
    (dialog, page, confirm_button)
}

/// Asks for a name. `current_name`: what the field holds at first. `None`: the user pressed Cancel.
pub async fn ask_name(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    current_name: &str,
    button_label: &str,
) -> Option<String> {
    let entry =
        adw::EntryRow::builder().title(t!("common.name")).text(current_name).activates_default(true).build();
    let rows =
        gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    rows.append(&entry);
    let dialog = adw::AlertDialog::builder().heading(heading).extra_child(&rows).build();
    let weak_dialog = dialog.downgrade();
    entry.connect_changed(move |entry| {
        if let Some(dialog) = weak_dialog.upgrade() {
            dialog.set_response_enabled("yes", !entry.text().trim().is_empty());
        }
    });
    let entry_to_focus = entry.clone();
    dialog.connect_map(move |dialog| {
        dialog.set_response_enabled("yes", !entry_to_focus.text().trim().is_empty());
        entry_to_focus.grab_focus();
    });
    let is_confirmed = ui::ask_yes_no(&dialog, parent, button_label, false).await;
    is_confirmed.then(|| entry.text().trim().to_owned()).filter(|name| !name.is_empty())
}

/// What the Sort dialog is to do with the chosen sounds.
#[derive(Clone, Debug, Default)]
pub struct Correction {
    /// The new instrument, type or genre, if the user changed it. `None`: go back to what Digistiph guesses. Empty:
    /// unsorted.
    pub category_values: Vec<(Category, Option<String>)>,
    pub machines: Vec<(i64, bool)>,
    pub tags: Vec<(String, bool)>,
}

/// A row with a switch, which is on if all the sounds have this machine or tag. Also gives whether the user has changed it.
fn switch_row(
    name: &str,
    sounds: &[Arc<Sound>],
    has_it: impl Fn(&Sound) -> bool,
) -> (adw::SwitchRow, Rc<Cell<bool>>) {
    let count = sounds.iter().filter(|sound| has_it(sound)).count();
    let row =
        adw::SwitchRow::builder().title(glib::markup_escape_text(name)).active(count == sounds.len()).build();
    if count > 0 && count < sounds.len() {
        row.set_subtitle(&tn!("count.shown", count, all = sounds.len()));
    }
    let was_touched = Rc::new(Cell::new(false));
    let touched_flag = was_touched.clone();
    row.connect_active_notify(move |row| {
        touched_flag.set(true);
        row.set_subtitle("");
    });
    (row, was_touched)
}

/// The Sort dialog: asks which instrument, type, genre, machines and tags the sounds have.
pub fn ask_correction(
    parent: &impl IsA<gtk::Widget>,
    sounds: &[Arc<Sound>],
    genres: &[String],
    machines: &[NamedId],
    tags: &[NamedId],
    on_save: impl FnOnce(Correction) + 'static,
) {
    let (dialog, page, save_button) = form_dialog(&tn!("correct.title", sounds.len()), &t!("common.save"));
    let sorting_section = adw::PreferencesGroup::new();
    let add_choice_row = |title: String,
                          keys: Vec<String>,
                          name_of: fn(&str) -> String,
                          value_of: &dyn Fn(&Sound) -> Arc<str>| {
        // Each choice, and the value it gives the sounds. `None`: no change. `Some(None)`: back to the guess.
        let mut choices: Vec<(String, Option<Option<String>>)> = vec![
            (t!("correct.keep"), None),
            (t!("correct.guess"), Some(None)),
            (t!("group.unsorted"), Some(Some(String::new()))),
        ];
        choices.extend(keys.into_iter().map(|key| (name_of(&key), Some(Some(key)))));
        let (labels, values): (Vec<String>, Vec<_>) = choices.into_iter().unzip();
        let label_texts: Vec<&str> = labels.iter().map(String::as_str).collect();
        let row = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(&label_texts)).build();
        row.set_enable_search(label_texts.len() > 12);
        row.set_expression(Some(gtk::PropertyExpression::new(
            gtk::StringObject::static_type(),
            gtk::Expression::NONE,
            "string",
        )));
        // Shows the present value, if all the sounds have the same.
        let first_value = value_of(&sounds[0]);
        if sounds.iter().all(|sound| value_of(sound) == first_value) {
            let shown_value =
                if first_value.is_empty() { t!("group.unsorted") } else { name_of(&first_value) };
            row.set_subtitle(&glib::markup_escape_text(&shown_value));
        }
        sorting_section.add(&row);
        (row, values)
    };
    let to_strings = |keys: &[&str]| keys.iter().map(|key| key.to_string()).collect::<Vec<_>>();
    let instrument_row = add_choice_row(
        t!("group.instrument"),
        to_strings(classify::INSTRUMENTS),
        names::instrument,
        &|sound| sound.instrument.clone(),
    );
    let kind_row = add_choice_row(t!("group.kind"), to_strings(classify::KINDS), names::kind, &|sound| {
        sound.kind.clone()
    });
    let genre_row =
        add_choice_row(t!("group.genre"), genres.to_vec(), str::to_owned, &|sound| sound.genre.clone());
    let new_genre_entry = adw::EntryRow::builder().title(t!("correct.new_genre")).build();
    sorting_section.add(&new_genre_entry);
    page.add(&sorting_section);

    let mut machine_rows = vec![];
    if !machines.is_empty() {
        let machine_section = adw::PreferencesGroup::builder().title(t!("correct.machines")).build();
        for machine in machines {
            let (row, was_touched) =
                switch_row(&machine.name, sounds, |sound| sound.machine_ids.contains(&machine.id));
            machine_section.add(&row);
            machine_rows.push((machine.id, row, was_touched));
        }
        page.add(&machine_section);
    }
    let tag_section = adw::PreferencesGroup::builder().title(t!("correct.tags")).build();
    let new_tag_entry = adw::EntryRow::builder().title(t!("correct.new_tag")).build();
    tag_section.add(&new_tag_entry);
    let mut tag_rows = vec![];
    for tag in tags {
        let (row, was_touched) = switch_row(&tag.name, sounds, |sound| sound.tag_ids.contains(&tag.id));
        tag_section.add(&row);
        tag_rows.push((tag.name.clone(), row, was_touched));
    }
    page.add(&tag_section);

    let on_save = Cell::new(Some(on_save));
    let weak_dialog = dialog.downgrade();
    let (genre_entry, tag_entry) = (new_genre_entry.clone(), new_tag_entry.clone());
    save_button.connect_clicked(move |_| {
        let mut correction = Correction::default();
        for (category, (row, values)) in [
            (Category::Instrument, &instrument_row),
            (Category::Kind, &kind_row),
            (Category::Genre, &genre_row),
        ] {
            let chosen_value = values.get(row.selected() as usize).cloned().flatten();
            correction.category_values.extend(chosen_value.map(|value| (category, value)));
        }
        let typed_genre = genre_entry.text().trim().to_owned();
        if !typed_genre.is_empty() {
            correction.category_values.retain(|(category, _)| *category != Category::Genre);
            correction.category_values.push((Category::Genre, Some(typed_genre)));
        }
        correction.machines = machine_rows
            .iter()
            .filter(|(_, _, was_touched)| was_touched.get())
            .map(|(id, row, _)| (*id, row.is_active()))
            .collect();
        correction.tags = tag_rows
            .iter()
            .filter(|(_, _, was_touched)| was_touched.get())
            .map(|(tag_name, row, _)| (tag_name.clone(), row.is_active()))
            .collect();
        let typed_tag = tag_entry.text().trim().to_owned();
        if !typed_tag.is_empty() {
            correction.tags.push((typed_tag, true));
        }
        if let Some(dialog) = weak_dialog.upgrade() {
            dialog.close();
        }
        if let Some(on_save) = on_save.take() {
            on_save(correction);
        }
    });
    for entry in [&new_genre_entry, &new_tag_entry] {
        // (A weak reference, because the button's handler already holds the entries: otherwise none of them would be freed.)
        let weak_button = save_button.downgrade();
        entry.connect_entry_activated(move |_| {
            if let Some(save) = weak_button.upgrade() {
                save.emit_clicked();
            }
        });
    }
    dialog.present(Some(parent));
}

/// What the user chose in the machine dialog: the machine's name, all its spellings (the name is the first), and the
/// ids of the sounds that are from it and of those that aren't.
#[derive(Clone, Debug)]
pub struct MachineAnswer {
    pub name: String,
    pub spellings: Vec<String>,
    pub included: Vec<i64>,
    pub excluded: Vec<i64>,
}

/// The machine that is changed, if it isn't a new one.
pub struct CurrentMachine {
    pub id: i64,
    pub name: String,
    pub spellings: Vec<String>,
    /// The sounds that the user said aren't from it.
    pub excluded: HashSet<i64>,
}

/// The name and the other spellings, which the user has written with commas between. Each is there once.
fn parse_spellings(name: &str, other_spellings: &str) -> Vec<String> {
    let all_words = std::iter::once(name).chain(other_spellings.split(','));
    let mut unique_words: Vec<String> = vec![];
    for word in all_words.map(str::trim).filter(|word| !word.is_empty()) {
        if !unique_words.iter().any(|unique_word| unique_word.eq_ignore_ascii_case(word)) {
            unique_words.push(word.to_owned());
        }
    }
    unique_words
}

/// More places than this aren't shown; their sounds count all the same.
const MAX_SHOWN_PLACES: usize = 100;

/// Makes or changes a machine. The places its sounds are in are looked for on another thread.
pub fn ask_machine(
    parent: &impl IsA<gtk::Widget>,
    current_machine: Option<CurrentMachine>,
    sounds: Vec<Arc<Sound>>,
    roots: Vec<PathBuf>,
    is_name_taken: impl Fn(&str) -> bool + 'static,
    on_save: impl FnOnce(MachineAnswer) + 'static,
    on_delete: impl FnOnce() + 'static,
) {
    let title = if current_machine.is_some() { t!("machine.edit_title") } else { t!("machine.new_title") };
    let (dialog, page, save_button) = form_dialog(&title, &t!("common.save"));
    let name_section = adw::PreferencesGroup::builder().description(t!("machine.about")).build();
    let name_entry = adw::EntryRow::builder().title(t!("machine.name")).build();
    let words_entry = adw::EntryRow::builder().title(t!("machine.words")).build();
    name_section.add(&name_entry);
    name_section.add(&words_entry);
    page.add(&name_section);
    let places_section = adw::PreferencesGroup::new();
    page.add(&places_section);
    let excluded = current_machine.as_ref().map(|machine| machine.excluded.clone()).unwrap_or_default();
    if let Some(machine) = &current_machine {
        name_entry.set_text(&machine.name);
        let other_words: Vec<&str> =
            machine.spellings.iter().filter(|word| **word != machine.name).map(String::as_str).collect();
        words_entry.set_text(&other_words.join(", "));
        let delete_section = adw::PreferencesGroup::new();
        let delete_row = adw::ButtonRow::builder().title(t!("common.delete")).build();
        // (`add_css_class` keeps the classes that the row already has. `css_classes` in the builder would replace them.)
        delete_row.add_css_class("destructive-action");
        let (on_delete, weak_dialog) = (Cell::new(Some(on_delete)), dialog.downgrade());
        delete_row.connect_activated(move |_| {
            if let Some(dialog) = weak_dialog.upgrade() {
                dialog.close();
            }
            if let Some(on_delete) = on_delete.take() {
                on_delete();
            }
        });
        delete_section.add(&delete_row);
        page.add(&delete_section);
    }

    // Each place found, with its row if it has one.
    let found_places: Rc<RefCell<Vec<(MachinePlace, Option<adw::SwitchRow>)>>> = Rc::default();
    // The places that the user has switched on or off stay so when the words change and the rows are made anew.
    let answers: Rc<PlaceAnswers> = Rc::default();
    let search_input = Arc::new((sounds, roots, excluded));
    let latest_search = Rc::new(Cell::new(0u64));
    let search_to_drop = latest_search.clone();
    let start_search = {
        let (weak_name_entry, weak_words_entry, weak_button, found_places) =
            (name_entry.downgrade(), words_entry.downgrade(), save_button.downgrade(), found_places.clone());
        move || {
            let (Some(name_entry), Some(words_entry)) =
                (weak_name_entry.upgrade(), weak_words_entry.upgrade())
            else {
                return;
            };
            let typed_name = name_entry.text().trim().to_owned();
            let (is_name_free, words) =
                (!is_name_taken(&typed_name), parse_spellings(&typed_name, &words_entry.text()));
            latest_search.set(latest_search.get() + 1);
            let (this_search, latest_search, search_input) =
                (latest_search.get(), latest_search.clone(), search_input.clone());
            let (weak_button, places_section, found_places, answers) =
                (weak_button.clone(), places_section.clone(), found_places.clone(), answers.clone());
            glib::spawn_future_local(async move {
                let find_places = move || {
                    let (sounds, roots, excluded) = &*search_input;
                    library::find_machine_places(sounds, roots, &words, excluded)
                };
                let Ok(new_places) = gio::spawn_blocking(find_places).await else { return };
                let Some(save_button) = weak_button.upgrade().filter(|_| latest_search.get() == this_search)
                else {
                    return;
                };
                for row in found_places.borrow_mut().drain(..).filter_map(|(_, row)| row) {
                    places_section.remove(&row);
                }
                let count: usize = new_places
                    .iter()
                    .map(|place| place.sound_ids.len() + place.excluded_sound_ids.len())
                    .sum();
                places_section.set_title(&if is_name_free {
                    tn!("machine.found", count)
                } else {
                    t!("machine.taken")
                });
                let hidden_count = new_places.len().saturating_sub(MAX_SHOWN_PLACES);
                let hidden_text = (hidden_count > 0).then(|| tn!("machine.more_places", hidden_count));
                places_section.set_description(hidden_text.as_deref());
                for (i, place) in new_places.into_iter().enumerate() {
                    let row = (i < MAX_SHOWN_PLACES).then(|| place_row(&place, &answers));
                    if let Some(row) = &row {
                        places_section.add(row);
                    }
                    found_places.borrow_mut().push((place, row));
                }
                save_button.set_sensitive(!typed_name.is_empty() && is_name_free);
            });
        }
    };
    let start_search = Rc::new(start_search);
    save_button.set_sensitive(false);
    start_search();
    let typing_delay = ui::DelayedCall::default();
    for entry in [&name_entry, &words_entry] {
        let (start_search, typing_delay, weak_button) =
            (start_search.clone(), typing_delay.clone(), save_button.downgrade());
        let latest_search = search_to_drop.clone();
        entry.connect_changed(move |_| {
            // (A search that is under way is for what was typed before.)
            latest_search.set(latest_search.get() + 1);
            if let Some(save_button) = weak_button.upgrade() {
                save_button.set_sensitive(false);
            }
            let start_search = start_search.clone();
            typing_delay.call_after(250, move || start_search());
        });
        let weak_button = save_button.downgrade();
        entry.connect_entry_activated(move |_| {
            // (The button can't be pressed while the search for the machine's sounds is under way.)
            if let Some(save_button) = weak_button.upgrade().filter(|save_button| save_button.is_sensitive())
            {
                save_button.emit_clicked();
            }
        });
    }
    let (on_save, weak_dialog) = (Cell::new(Some(on_save)), dialog.downgrade());
    let (name_entry_to_read, words_entry_to_read) = (name_entry.clone(), words_entry.clone());
    save_button.connect_clicked(move |_| {
        let Some(on_save) = on_save.take() else { return };
        let (mut included, mut excluded) = (vec![], vec![]);
        for (place, row) in found_places.borrow().iter() {
            let is_on = row.as_ref().map_or(place.has_machine_sounds, |row| row.is_active());
            if is_on { &mut included } else { &mut excluded }.extend(&place.sound_ids);
            excluded.extend(&place.excluded_sound_ids);
        }
        let name = name_entry_to_read.text().trim().to_owned();
        let answer = MachineAnswer {
            spellings: parse_spellings(&name, &words_entry_to_read.text()),
            name,
            included,
            excluded,
        };
        if let Some(dialog) = weak_dialog.upgrade() {
            dialog.close();
        }
        on_save(answer);
    });
    dialog.connect_map(move |_| {
        name_entry.grab_focus();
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
        .subtitle(tn!("count.sounds", place.sound_ids.len() + place.excluded_sound_ids.len()))
        .active(is_place_on(place, answers))
        .build();
    let (answers, place_name) = (answers.clone(), place.name.clone());
    row.connect_active_notify(move |row| {
        answers.borrow_mut().insert(place_name.clone(), row.is_active());
    });
    row
}

/// What the user does in the Folders dialog.
#[derive(Clone, Debug)]
pub enum FolderAction {
    Add,
    Remove(PathBuf),
    TakeBack(PathBuf),
    ChangePackFolder,
}

/// Shows the library's folders. The dialog closes as soon as the user chooses to do something in it.
pub fn show_folders(
    parent: &impl IsA<gtk::Widget>,
    roots: &[PathBuf],
    left_out: &[PathBuf],
    pack_folder: Option<&Path>,
    on_action: impl Fn(FolderAction) + 'static,
) {
    let page = adw::PreferencesPage::new();
    let view = adw::ToolbarView::builder().content(&page).build();
    view.add_top_bar(&ui::dialog_header(&t!("folders.title")));
    let dialog = adw::Dialog::builder()
        .title(t!("folders.title"))
        .content_width(560)
        .content_height(520)
        .child(&view)
        .build();
    let on_action = Rc::new(on_action);
    let closing_with = |action: FolderAction| {
        let (on_action, weak_dialog) = (on_action.clone(), dialog.downgrade());
        move || {
            if let Some(dialog) = weak_dialog.upgrade() {
                dialog.close();
            }
            on_action(action.clone());
        }
    };
    let add_folder_section = |title: String,
                              paths: &[PathBuf],
                              icon: &str,
                              label_for: &dyn Fn(&str) -> String,
                              action_for: fn(PathBuf) -> FolderAction| {
        let section = adw::PreferencesGroup::builder().title(title).build();
        for path in paths {
            let name = digistiph_core::fsx::name_of(path);
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&name))
                .subtitle(glib::markup_escape_text(&path.to_string_lossy()))
                .build();
            let label = label_for(&name);
            let button = ui::row_button(icon, &label);
            let on_click = closing_with(action_for(path.clone()));
            button.connect_clicked(move |_| on_click());
            row.add_suffix(&button);
            section.add(&row);
        }
        page.add(&section);
        section
    };
    let remove_label = |name: &str| t!("folders.remove", name = name);
    let library_section = add_folder_section(
        t!("folders.in_library"),
        roots,
        "list-remove-symbolic",
        &remove_label,
        FolderAction::Remove,
    );
    let add_row =
        adw::ButtonRow::builder().title(t!("folders.add")).start_icon_name("list-add-symbolic").build();
    let on_activated = closing_with(FolderAction::Add);
    add_row.connect_activated(move |_| on_activated());
    library_section.add(&add_row);
    if !left_out.is_empty() {
        let take_back_label = |name: &str| t!("folders.take_back", name = name);
        add_folder_section(
            t!("folders.left_out"),
            left_out,
            "list-add-symbolic",
            &take_back_label,
            FolderAction::TakeBack,
        );
    }
    let pack_section = adw::PreferencesGroup::builder().title(t!("folders.packs")).build();
    let shown_path =
        pack_folder.map_or_else(|| t!("folders.packs_none"), |path| path.to_string_lossy().into_owned());
    let row = adw::ActionRow::builder().title(glib::markup_escape_text(&shown_path)).build();
    let label = t!("folders.packs_change");
    let button = ui::row_button("folder-open-symbolic", &label);
    let on_click = closing_with(FolderAction::ChangePackFolder);
    button.connect_clicked(move |_| on_click());
    ui::add_button_pressed_by_row(&row, &button);
    pack_section.add(&row);
    page.add(&pack_section);
    dialog.present(Some(parent));
}

/// Makes a list with one row, where the user chooses mono, stereo or no change. Gives the list and the row.
fn channels_list(channels: ChannelMode) -> (gtk::ListBox, adw::ComboRow) {
    let list =
        gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let channel_names = ChannelMode::ALL.map(|option| match option {
        ChannelMode::AsTheyAre => t!("export.as_they_are"),
        ChannelMode::Mono => t!("export.mono"),
        ChannelMode::Stereo => t!("export.stereo"),
    });
    let channel_names = channel_names.each_ref().map(String::as_str);
    let channels_row = adw::ComboRow::builder()
        .title(t!("export.channels"))
        .model(&gtk::StringList::new(&channel_names))
        .build();
    channels_row
        .set_selected(ChannelMode::ALL.iter().position(|option| *option == channels).unwrap_or(0) as u32);
    list.append(&channels_row);
    (list, channels_row)
}

fn chosen_channels(row: &adw::ComboRow) -> ChannelMode {
    ChannelMode::ALL.get(row.selected() as usize).copied().unwrap_or_default()
}

/// `body`, with a warning after it if a project on the sampler has no room for so many sounds.
fn with_room_warning(body: String, sound_count: usize, sampler: Sampler) -> String {
    match sampler.max_sounds().filter(|max_sounds| sound_count > *max_sounds) {
        Some(max_sounds) => {
            format!("{body}\n\n{}", t!("export.too_many", sampler = sampler.name(), most = max_sounds))
        }
        None => body,
    }
}

/// What the export dialog needs to know about the kit or pack.
pub struct ExportQuestion<'a> {
    pub name: &'a str,
    pub sound_count: usize,
    pub sampler: Sampler,
    /// The file that the export gets beside the sounds, if any.
    pub kit_file: Option<KitFile>,
    /// The folder that the dialog suggests.
    pub start_folder: PathBuf,
    pub channels: ChannelMode,
    /// The file from the user's own sampler that a project is made from, if the sampler needs one. Digistiph keeps a copy
    /// beside the library.
    pub template: Option<ProjectTemplate>,
    pub library_path: &'a Path,
}

/// A dialog to choose files in. It only shows those with this ending. `type_name`: what the user sees such files called.
pub fn file_chooser(title: &str, type_name: &str, ending: &str) -> gtk::FileDialog {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(type_name));
    filter.add_suffix(ending);
    let filters = gio::ListStore::from_iter([filter]);
    gtk::FileDialog::builder().title(title).modal(true).filters(&filters).build()
}

/// A row where the user chooses the file that projects are made from. `dialog`: the one that the row is in.
fn template_row(
    window: &adw::ApplicationWindow,
    dialog: &adw::AlertDialog,
    template: ProjectTemplate,
    library_path: &Path,
) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(&template.title).build();
    let set_status = |row: &adw::ActionRow, text: &str| row.set_subtitle(&glib::markup_escape_text(text));
    let has_copy = template.copy_path(library_path).is_file();
    set_status(&row, if has_copy { &template.chosen_text } else { &template.missing_text });
    let button = ui::row_button("document-open-symbolic", &template.choose_text);
    ui::add_button_pressed_by_row(&row, &button);
    let (window, weak_dialog, weak_row) = (window.clone(), dialog.downgrade(), row.downgrade());
    let (template, library_path) = (Arc::new(template), library_path.to_path_buf());
    button.connect_clicked(move |_| {
        let (window, weak_dialog, weak_row) = (window.clone(), weak_dialog.clone(), weak_row.clone());
        let (template, library_path) = (template.clone(), library_path.clone());
        glib::spawn_future_local(async move {
            let chooser = file_chooser(&template.choose_text, &template.title, template.file_ending);
            let Some(chosen_file) =
                chooser.open_future(Some(&window)).await.ok().and_then(|file| file.path())
            else {
                return;
            };
            // (An export that began before the file is copied would make no project.)
            let set_can_export = |is_on: bool| {
                weak_dialog.upgrade().inspect(|dialog| dialog.set_response_enabled("yes", is_on))
            };
            set_can_export(false);
            let (template_to_save, library_path_to_use) = (template.clone(), library_path.clone());
            let result =
                gio::spawn_blocking(move || template_to_save.save_copy(&chosen_file, &library_path_to_use))
                    .await;
            set_can_export(true);
            let (Ok(result), Some(row)) = (result, weak_row.upgrade()) else { return };
            match result {
                Ok(()) => set_status(&row, &template.chosen_text),
                Err(e) if template.copy_path(&library_path).is_file() => {
                    set_status(&row, &t!("export.template_stays", error = e));
                }
                Err(e) => set_status(&row, &e.to_string()),
            }
        });
    });
    row
}

/// Asks how to export; gives the folder to make the new one in, and the channels.
pub async fn ask_export(
    window: &adw::ApplicationWindow,
    question: ExportQuestion<'_>,
) -> Option<(PathBuf, ChannelMode)> {
    let ExportQuestion {
        name,
        sound_count: count,
        sampler,
        kit_file,
        start_folder: folder,
        channels,
        template,
        library_path: library,
    } = question;
    let folder = Rc::new(RefCell::new(folder));
    let (list, channels_row) = channels_list(channels);
    let folder_row = adw::ActionRow::builder()
        .title(t!("export.folder"))
        .subtitle(glib::markup_escape_text(&folder.borrow().to_string_lossy()))
        .build();
    let label = t!("export.choose");
    let choose_button = ui::row_button("folder-open-symbolic", &label);
    ui::add_button_pressed_by_row(&folder_row, &choose_button);
    list.append(&folder_row);
    let (owned_window, chosen_folder, weak_folder_row) =
        (window.clone(), folder.clone(), folder_row.downgrade());
    choose_button.connect_clicked(move |_| {
        let (owned_window, chosen_folder, weak_folder_row) =
            (owned_window.clone(), chosen_folder.clone(), weak_folder_row.clone());
        glib::spawn_future_local(async move {
            let current_folder = chosen_folder.borrow().clone();
            if let (Some(path), Some(folder_row)) = (
                choose_folder(&owned_window, &t!("export.choose"), Some(&current_folder)).await,
                weak_folder_row.upgrade(),
            ) {
                folder_row.set_subtitle(&glib::markup_escape_text(&path.to_string_lossy()));
                chosen_folder.replace(path);
            }
        });
    });
    let wanted_format = sampler.wav_format();
    let body = tn!(
        "export.body",
        count,
        bits = wanted_format.bits,
        rate = names::rate(wanted_format.rate),
        sampler = sampler.name()
    );
    let body = match kit_file {
        Some(kit_file) => {
            format!("{body}\n\n{}", t!("export.kit_file", ending = format!(".{}", kit_file.ending)))
        }
        None => body,
    };
    let body = with_room_warning(body, count, sampler);
    let dialog = adw::AlertDialog::builder()
        .heading(t!("export.title", name = name))
        .body(body)
        .extra_child(&list)
        .build();
    if let Some(template) = template {
        list.append(&template_row(window, &dialog, template, library));
    }
    if !ui::ask_yes_no(&dialog, window, &t!("export.button"), false).await {
        return None;
    }
    Some((folder.borrow().clone(), chosen_channels(&channels_row)))
}

/// What the dialog before sending needs to know about the kit or pack.
pub struct SendQuestion<'a> {
    pub name: &'a str,
    pub sound_count: usize,
    pub sampler: Sampler,
    /// Tells the user what sending does.
    pub description: String,
    pub channels: ChannelMode,
    /// As in `ExportQuestion`.
    pub template: Option<ProjectTemplate>,
    pub library_path: &'a Path,
}

/// Asks whether to send to the sampler, and gives the channels. None: the user cancelled.
pub async fn ask_send(window: &adw::ApplicationWindow, question: SendQuestion<'_>) -> Option<ChannelMode> {
    let SendQuestion { name, sound_count, sampler, description, channels, template, library_path } = question;
    let (list, channels_row) = channels_list(channels);
    let dialog = adw::AlertDialog::builder()
        .heading(t!("send.title", name = name, sampler = sampler.name()))
        .body(with_room_warning(description, sound_count, sampler))
        .extra_child(&list)
        .build();
    if let Some(template) = template {
        list.append(&template_row(window, &dialog, template, library_path));
    }
    ui::ask_yes_no(&dialog, window, &t!("send.button"), false).await.then(|| chosen_channels(&channels_row))
}

pub async fn choose_folder(
    window: &adw::ApplicationWindow,
    title: &str,
    start_folder: Option<&Path>,
) -> Option<PathBuf> {
    let dialog = gtk::FileDialog::builder().title(title).modal(true).build();
    if let Some(start_folder) = start_folder.filter(|folder| folder.is_dir()) {
        dialog.set_initial_folder(Some(&gio::File::for_path(start_folder)));
    }
    dialog.select_folder_future(Some(window)).await.ok()?.path()
}

/// A list with a row for each thing that can be ticked.
fn tick_list() -> gtk::ListBox {
    gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .valign(gtk::Align::Start)
        .build()
}

fn add_tick_row(list: &gtk::ListBox, title: &str, subtitle: &str, is_ticked: bool) -> gtk::CheckButton {
    let check = gtk::CheckButton::builder().active(is_ticked).valign(gtk::Align::Center).build();
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(title))
        .subtitle(glib::markup_escape_text(subtitle))
        .activatable_widget(&check)
        .build();
    row.add_prefix(&check);
    list.append(&row);
    check
}

fn wrapped_label(classes: &[&str]) -> gtk::Label {
    gtk::Label::builder().wrap(true).xalign(0.0).css_classes(classes.to_vec()).build()
}

/// A dialog with `content` from top to bottom, which can be scrolled, and below it a button that closes the dialog and
/// `main_button`, which is its default button.
fn scrolling_dialog(
    title: &str,
    content: &[&gtk::Widget],
    close_label: &str,
    main_button: &gtk::Button,
) -> adw::Dialog {
    let content_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    content.iter().for_each(|widget| content_box.append(*widget));
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&content_box)
        .build();
    let view = adw::ToolbarView::builder().content(&scroll).build();
    view.add_top_bar(&ui::dialog_header(title));
    let close_button = gtk::Button::with_label(close_label);
    let buttons = gtk::Box::builder()
        .spacing(12)
        .homogeneous(true)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(18)
        .margin_end(18)
        .build();
    for button in [&close_button, main_button] {
        button.set_hexpand(true);
        buttons.append(button);
    }
    view.add_bottom_bar(&buttons);
    view.set_bottom_bar_style(adw::ToolbarStyle::RaisedBorder);
    let dialog = adw::Dialog::builder().title(title).content_width(480).child(&view).build();
    dialog.set_default_widget(Some(main_button));
    let weak_dialog = dialog.downgrade();
    close_button.connect_clicked(move |_| {
        if let Some(dialog) = weak_dialog.upgrade() {
            dialog.close();
        }
    });
    dialog
}

/// Shows a dialog and waits for the user's answer: what `read_answer` gives when `main_button` is pressed, or None if the
/// dialog is closed in another way.
async fn answer_of<T: 'static>(
    dialog: &adw::Dialog,
    parent: &impl IsA<gtk::Widget>,
    main_button: &gtk::Button,
    read_answer: impl Fn() -> T + 'static,
) -> Option<T> {
    let (sender, receiver) = async_channel::bounded(1);
    let (close_sender, weak_dialog) = (sender.clone(), dialog.downgrade());
    main_button.connect_clicked(move |_| {
        let _ = sender.try_send(Some(read_answer()));
        if let Some(dialog) = weak_dialog.upgrade() {
            dialog.close();
        }
    });
    // (If the user has already answered, this second answer is dropped.)
    dialog.connect_closed(move |_| drop(close_sender.try_send(None)));
    dialog.present(Some(parent));
    receiver.recv().await.ok().flatten()
}

/// Asks which of a pack's ready-made kits to make. Gives the chosen ones; none if the user cancelled.
pub async fn ask_ready_kits(
    parent: &impl IsA<gtk::Widget>,
    pack_name: &str,
    kits: &[FoundKit],
) -> Vec<FoundKit> {
    let list = tick_list();
    let add_row = |kit: &FoundKit| {
        let (sound_count, found_count) = (kit.sound_ids.len(), kit.found_count());
        let sounds = tn!("count.sounds", sound_count);
        let subtitle = if found_count == sound_count {
            sounds
        } else {
            t!("ready_kits.found", sounds = sounds, found = found_count)
        };
        (add_tick_row(&list, &kit.kit.name, &subtitle, false), kit.clone())
    };
    let checks: Rc<Vec<(gtk::CheckButton, FoundKit)>> = Rc::new(kits.iter().map(add_row).collect());
    let make_button = gtk::Button::builder().css_classes(["suggested-action"]).build();
    let body_label = wrapped_label(&[]);
    body_label.set_text(&t!("ready_kits.body"));
    let title = t!("ready_kits.title", name = pack_name);
    let content: [&gtk::Widget; 2] = [body_label.upcast_ref(), list.upcast_ref()];
    let dialog = scrolling_dialog(&title, &content, &t!("common.cancel"), &make_button);
    let update_button = {
        // (Weak references, because the button holds the ticks: otherwise none of them would be freed.)
        let (weak_checks, weak_button) = (Rc::downgrade(&checks), make_button.downgrade());
        move || {
            let (Some(checks), Some(make_button)) = (weak_checks.upgrade(), weak_button.upgrade()) else {
                return;
            };
            let chosen_count = checks.iter().filter(|(check, _)| check.is_active()).count();
            make_button.set_sensitive(chosen_count > 0);
            // (With nothing ticked, the button says what it will do for one.)
            make_button.set_label(&tn!("ready_kits.make", chosen_count.max(1)));
        }
    };
    update_button();
    for (check, _) in checks.iter() {
        let update_button = update_button.clone();
        check.connect_toggled(move |_| update_button());
    }
    let chosen_kits =
        move || checks.iter().filter(|(check, _)| check.is_active()).map(|(_, kit)| kit.clone()).collect();
    answer_of(&dialog, parent, &make_button, chosen_kits).await.unwrap_or_default()
}

/// Asks which packs in zip files to unpack. Gives the paths of the chosen zip files, or `None` if the user chose Later.
/// `room_for`: how much room these zip files need, and how much is free on the disk.
pub async fn ask_unpack(
    parent: &impl IsA<gtk::Widget>,
    zips: &[WaitingZip],
    room_for: impl Fn(&[&WaitingZip]) -> Option<Room> + 'static,
) -> Option<HashSet<PathBuf>> {
    let list = tick_list();
    // (For a single pack, this tick isn't shown.)
    let all_check =
        if zips.len() > 1 { add_tick_row(&list, &t!("zip.all"), "", true) } else { gtk::CheckButton::new() };
    let checks: Rc<Vec<(gtk::CheckButton, WaitingZip)>> = Rc::new(
        zips.iter()
            .map(|zip| {
                let subtitle = format!(
                    "{} · {}",
                    tn!("count.sounds", zip.sound_count),
                    format::file_size(zip.unpacked_bytes)
                );
                (add_tick_row(&list, &zip.name, &subtitle, true), zip.clone())
            })
            .collect(),
    );
    let (body_label, room_label) = (wrapped_label(&[]), wrapped_label(&["heading"]));
    body_label.set_text(&t!("zip.ask_body"));
    let unpack_button = gtk::Button::builder().css_classes(["suggested-action"]).build();
    let title = tn!("zip.ask_title", zips.len());
    let content: [&gtk::Widget; 3] = [body_label.upcast_ref(), room_label.upcast_ref(), list.upcast_ref()];
    let dialog = scrolling_dialog(&title, &content, &t!("zip.later"), &unpack_button);

    // Each time a tick changes, the text about the room and the button's label change too.
    let is_updating_ticks = Rc::new(Cell::new(false));
    let update_texts: Rc<dyn Fn()> = {
        let (checks, all_check, unpack_button) = (checks.clone(), all_check.clone(), unpack_button.clone());
        let is_updating_ticks = is_updating_ticks.clone();
        Rc::new(move || {
            if is_updating_ticks.get() {
                return;
            }
            let chosen_zips: Vec<&WaitingZip> =
                checks.iter().filter(|(check, _)| check.is_active()).map(|(_, zip)| zip).collect();
            is_updating_ticks.set(true);
            all_check.set_active(chosen_zips.len() == checks.len());
            all_check.set_inconsistent(!chosen_zips.is_empty() && chosen_zips.len() < checks.len());
            is_updating_ticks.set(false);
            let room = room_for(&chosen_zips);
            let is_enough = room.is_none_or(|room| room.is_enough());
            room_label.set_visible(room.is_some());
            if let Some(room) = room {
                let (need, free) = (format::file_size(room.needed), format::file_size(room.free));
                room_label.set_text(&if is_enough {
                    t!("zip.room", need = need, free = free)
                } else {
                    t!("zip.too_little_room", need = need, free = free)
                });
            }
            unpack_button.set_sensitive(is_enough);
            unpack_button.set_label(&if chosen_zips.is_empty() {
                t!("zip.none")
            } else {
                tn!("zip.unpack", chosen_zips.len())
            });
        })
    };
    update_texts();
    for (check, _) in checks.iter() {
        // (A weak reference, because `update_texts` already holds the ticks: otherwise none of them would be freed.)
        let weak_update = Rc::downgrade(&update_texts);
        check.connect_toggled(move |_| {
            if let Some(update_texts) = weak_update.upgrade() {
                update_texts();
            }
        });
    }
    let (pack_checks, is_updating_ticks, weak_update) =
        (checks.clone(), is_updating_ticks, Rc::downgrade(&update_texts));
    all_check.connect_toggled(move |all_check| {
        if is_updating_ticks.replace(true) {
            return;
        }
        for (check, _) in pack_checks.iter() {
            check.set_active(all_check.is_active());
        }
        is_updating_ticks.set(false);
        if let Some(update_texts) = weak_update.upgrade() {
            update_texts();
        }
    });

    let chosen_paths = move || {
        checks.iter().filter(|(check, _)| check.is_active()).map(|(_, zip)| zip.path.clone()).collect()
    };
    // (Escape means Later too.)
    let answer = answer_of(&dialog, parent, &unpack_button, chosen_paths).await;
    drop(update_texts);
    answer
}

/// Tells of several things that went wrong, one on each line.
pub fn show_errors(parent: &impl IsA<gtk::Widget>, heading: &str, lines: &[String]) {
    const MAX_LINES: usize = 12;
    let mut text = lines.iter().take(MAX_LINES).cloned().collect::<Vec<_>>().join("\n");
    if lines.len() > MAX_LINES {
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
            sound_ids: vec![],
            excluded_sound_ids: vec![],
            has_machine_sounds: is_on,
        };
        let answers = PlaceAnswers::default();
        assert!(is_place_on(&place(true), &answers) && !is_place_on(&place(false), &answers));
        for answer in [true, false] {
            answers.borrow_mut().insert("Pack".into(), answer);
            assert_eq!([true, false].map(|is_on| is_place_on(&place(is_on), &answers)), [answer, answer]);
        }
    }

    #[test]
    fn a_machines_words_are_split_and_each_kept_once() {
        assert_eq!(parse_spellings("TR-909", "909, tr-909 ,, TR909"), ["TR-909", "909", "TR909"]);
        assert!(parse_spellings(" ", ",").is_empty());
    }
}
