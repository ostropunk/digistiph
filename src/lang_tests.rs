//! Checks of the texts against the code of the core and the window: every text asked for is there,
//! none is left over, and no words are written in the code. The language files themselves are checked in
//! the core's `lang.rs`.

use std::path::Path;

use digistiph_core::lang::{BUILT_IN, Texts, parse};

fn english() -> Texts {
    parse(BUILT_IN[0].1)
}

/// The source files of the core and the window, but this one: their paths and text.
pub fn source() -> Vec<(String, String)> {
    let mut out = vec![];
    let mut dirs = ["src", "core/src"].map(|dir| Path::new(env!("CARGO_MANIFEST_DIR")).join(dir)).to_vec();
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
                continue;
            }
            if p.extension().is_none_or(|x| x != "rs")
                || p.ends_with("lang.rs")
                || p.ends_with("lang_tests.rs")
                || p.ends_with("name_tests.rs")
            {
                continue;
            }
            out.push((p.display().to_string(), std::fs::read_to_string(&p).unwrap()));
        }
    }
    out
}

/// Every key the code asks for (`t!("…"`, `tn!("…"`, `key = "…"` in keys.rs' table…), from
/// the source: each is in English.
fn keys_in_code() -> Vec<(String, String)> {
    let mut out = vec![];
    for (file, s) in source() {
        for open in ["t!(", "tn!("] {
            for (i, _) in s.match_indices(open) {
                // Not format!( or print!(: the macro's own name.
                if s[..i].chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let part = &s[i + open.len()..];
                let Some(part) = part.trim_start().strip_prefix('"') else { continue };
                if let Some((k, _)) = part.split_once('"') {
                    out.push((k.to_string(), file.clone()));
                }
            }
        }
    }
    out
}

/// No menu item, title, label or tooltip is written in the code (only the program's name is).
#[test]
fn no_words_in_the_code() {
    let mut found = vec![];
    for (file, s) in source() {
        found.extend(words_in(&s).into_iter().map(|text| format!("{file}: {text}")));
    }
    assert!(found.is_empty(), "words in the code: {found:#?}");
}

/// The texts that a piece of code gives a widget, a dialog or a screen reader as they are, not
/// from the language files; also on the line after the call.
fn words_in(code: &str) -> Vec<String> {
    // Each also as `set_…`; `append` and `new` only with a label (`Some("…")`).
    let takes_text = [
        "title",
        "subtitle",
        "label",
        "with_label",
        "new_with_label",
        "tooltip_text",
        "tooltip_markup",
        "heading",
        "description",
        "body",
        "text",
        "markup",
        "placeholder_text",
        "button_label",
        "accept_label",
        "alternative_text",
        "accessible_label",
        "announce",
        "show_message",
        "show_message_with_button",
        "report_error",
        "Label",
        "Description",
        "ValueText",
        "append",
        "append_submenu",
        "append_section",
        "new",
    ];
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = vec![];
    for (i, _) in code.match_indices('(') {
        let before = &code[..i];
        let name = &before[before.trim_end_matches(is_name).len()..];
        let name = name.strip_prefix("set_").unwrap_or(name);
        if !takes_text.contains(&name) {
            continue;
        }
        let mut given = code[i + 1..].trim_start();
        let is_optional = given.starts_with("Some(");
        given = given.strip_prefix("Some(").unwrap_or(given).trim_start();
        given = given.trim_start_matches('&').trim_start();
        given = given.strip_prefix("format!(").unwrap_or(given).trim_start();
        if (name.starts_with("append") || name == "new") && !is_optional {
            continue;
        }
        let Some(text) = given.strip_prefix('"').and_then(|g| g.split('"').next()) else { continue };
        // An action's ("next") or a setting's own name ("export-folder") isn't read by anybody.
        let is_id = !text.contains(' ')
            && !text.starts_with(char::is_uppercase)
            && (name == "new" || text.contains('-'));
        if text.starts_with(char::is_alphabetic) && text != "Digistiph" && !is_id {
            found.push(text.to_string());
        }
    }
    found
}

#[test]
fn words_are_found_wherever_they_are_given() {
    let code = r#"
        menu.append(Some("Open"), Some("win.open"));
        page.set_title("No pictures");
        dialog.set_heading(Some("Rename"));
        page.set_description(
            Some("Add a folder"),
        );
        gtk::Button::with_label(
            "Close",
        );
        let row = gtk::Label::builder().label("Size").css_classes(["heading"]).build();
        w.update_property(&[gtk::accessible::Property::Label("Tags")]);
        window.show_message(&format!("Saved {n}"));
        title.set_title(&t!("menu.open"));
        zoom.set_label("100%");
        window.set_title(Some("Digistiph"));
        gio::SimpleAction::new("next", None);
    "#;
    let expected = ["Open", "No pictures", "Rename", "Add a folder", "Close", "Size", "Tags", "Saved {n}"];
    assert_eq!(words_in(code), expected);
}

#[test]
fn every_key_in_the_code_is_in_english() {
    let en = english();
    let missing: Vec<_> = keys_in_code().into_iter().filter(|(k, _)| !en.contains_key(k)).collect();
    assert!(missing.is_empty(), "not in en.toml: {missing:#?}");
    let missing: Vec<_> = crate::keys::SHORTCUTS
        .iter()
        .flat_map(|k| [k.section_key, k.text_key])
        .filter(|k| !k.is_empty() && !en.contains_key(*k))
        .collect();
    assert!(missing.is_empty(), "not in en.toml: {missing:#?}");
}

#[test]
fn every_english_text_is_used() {
    let mut used: std::collections::HashSet<String> = keys_in_code().into_iter().map(|(k, _)| k).collect();
    used.extend(
        crate::keys::SHORTCUTS.iter().flat_map(|k| [k.section_key.to_string(), k.text_key.to_string()]),
    );
    // Keys put together in the code: every key starting so counts as used.
    let made = ["instrument.", "kind.", "format."];
    let unused: Vec<_> = english()
        .into_keys()
        .filter(|k| !used.contains(k) && !made.iter().any(|m| k.starts_with(m)))
        .collect();
    assert!(unused.is_empty(), "in en.toml but not asked for: {unused:#?}");
}
