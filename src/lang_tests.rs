//! Checks the texts and the names in the code of the core and the window. The checks are in the package `tiph`.

use digistiph_core::APP;

const CODE_FOLDERS: &[&str] =
    &[concat!(env!("CARGO_MANIFEST_DIR"), "/src"), concat!(env!("CARGO_MANIFEST_DIR"), "/core/src")];

/// Every text that the code asks for is there, none is left over, no words are written in the code, and the languages
/// fit each other.
#[test]
fn the_texts_fit_the_code() {
    let shortcuts = crate::keys::SHORTCUTS.iter();
    let shortcut_keys = shortcuts.flat_map(|shortcut| [shortcut.section_key, shortcut.text_key]);
    let checks = tiph::testing::texts::Checks {
        app: &APP,
        code_folders: CODE_FOLDERS,
        key_starts: &["instrument.", "kind."],
        other_keys: shortcut_keys.filter(|key| !key.is_empty()).map(str::to_owned).collect(),
    };
    checks.run();
}

/// `tiph` doesn't know the window's own functions that show a text.
#[test]
fn no_messages_are_written_in_the_code() {
    let mut code_files = vec![];
    let mut folders: Vec<std::path::PathBuf> = CODE_FOLDERS.iter().map(Into::into).collect();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { folders.push(path) } else { code_files.push(path) }
        }
    }
    let found: Vec<_> = code_files
        .into_iter()
        .filter(|path| !path.ends_with("lang_tests.rs"))
        .filter(|path| has_written_message(&std::fs::read_to_string(path).unwrap()))
        .collect();
    assert!(found.is_empty(), "messages in the code: {found:#?}");
}

fn has_written_message(code: &str) -> bool {
    ["show_message(", "show_message_with_button(", "report_error("].iter().any(|call| {
        code.split(call).skip(1).any(|argument| {
            let argument = argument.trim_start().trim_start_matches('&');
            argument.strip_prefix("format!(").unwrap_or(argument).trim_start().starts_with('"')
        })
    })
}

#[test]
fn a_message_in_the_code_is_found() {
    assert!(has_written_message("w.show_message(\n    &format!(\"Saved {n}\"));"));
    assert!(!has_written_message(
        "w.show_message(&t!(\"menu.open\")); fn show_message(&self, text: &str) {}"
    ));
}

#[test]
fn the_names_say_enough() {
    tiph::testing::names::refuse_vague_names(CODE_FOLDERS);
}
