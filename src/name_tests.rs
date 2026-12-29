//! Refuses names that say too little. The rules for names are in docs/names.md.

use crate::lang_tests::source;

/// Words that aren't names by themselves: they don't say what a thing is or does. As a part of a name, such as in
/// `gone_paths`, they can be right.
const VAGUE_WORDS: &[&str] = &[
    "all", "done", "given", "gone", "got", "held", "here", "its", "keep", "kept", "made", "nr", "one",
    "ones", "others", "put", "said", "some", "stuff", "tell", "there", "thing", "things", "want", "wanted",
    "way", "ways", "what",
];

/// These files will be replaced by those in the package `tiph`, which has its own check.
const FILES_FOR_TIPH: &[&str] =
    &["fsx.rs", "fsx/linux.rs", "fsx/mac.rs", "library/backup.rs", "library/writer.rs"];

/// The code without comments and without what is in quotes.
fn without_texts(code: &str) -> String {
    let mut plain = String::new();
    let mut rest = code;
    while let Some(i) = rest.find(['"', '/', '\'']) {
        plain.push_str(&rest[..i]);
        rest = &rest[i..];
        let length = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if plain.ends_with("r#") {
            rest[1..].find("\"#").map_or(rest.len(), |end| end + 3)
        } else if rest.starts_with('"') {
            let mut is_escaped = false;
            let is_end = |c: char| {
                let ends = c == '"' && !is_escaped;
                is_escaped = c == '\\' && !is_escaped;
                ends
            };
            rest[1..].find(is_end).map_or(rest.len(), |end| end + 2)
        } else if rest.starts_with("'\"'") {
            3
        } else {
            plain.push_str(&rest[..1]);
            1
        };
        rest = &rest[length..];
    }
    plain + rest
}

/// The vague words that the code uses as names: of functions, fields, variants, parameters or variables.
fn vague_names(code: &str) -> Vec<String> {
    let is_in_name = |c: char| c.is_alphanumeric() || c == '_';
    let plain = without_texts(code);
    let mut vague_names = vec![];
    for (i, word) in plain.match_indices(|c: char| !is_in_name(c)).map(|(i, separator)| {
        let after = &plain[i + separator.len()..];
        (i + separator.len(), &after[..after.find(|c| !is_in_name(c)).unwrap_or(after.len())])
    }) {
        let (before, after) = (&plain[..i], &plain[i + word.len()..]);
        // What a library or a type has is called with a dot or `::`. Where it is defined, neither is there.
        let is_used_from_elsewhere =
            before.ends_with('.') && !before.ends_with("..") || before.ends_with("::");
        // In `tn!("…", count, all = total)`, `all` is the text's own name for it.
        let is_in_text = after.starts_with(" = ") && before.ends_with(", ");
        // `Sampler::all()` and `ChannelMode::ALL` are always written with the type.
        let is_of_type = word == "ALL" || (word == "all" && before.ends_with("fn "));
        if word != "Some"
            && !is_of_type
            && VAGUE_WORDS.contains(&word.to_lowercase().as_str())
            && !is_used_from_elsewhere
            && !is_in_text
        {
            vague_names.push(word.to_owned());
        }
    }
    vague_names
}

#[test]
fn no_vague_names() {
    let mut found = vec![];
    for (file, code) in source() {
        if FILES_FOR_TIPH.iter().any(|name| file.ends_with(name)) {
            continue;
        }
        found.extend(vague_names(&code).into_iter().map(|name| format!("{file}: {name}")));
    }
    assert!(found.is_empty(), "names that say too little (see docs/names.md): {found:#?}");
}

#[test]
fn vague_names_of_all_kinds_are_found() {
    let code = r##"
        // all of the things
        fn tell(what: &str) { let text = "one of all"; }
        struct Pair { held: bool }
        enum End { Done, Stopped(char) }
        for thing in things.iter().all(|one| one.is_on('"')) {}
        let (gone, kept_paths) = (paths.all(), tn!("kit.some", count, all = total));
    "##;
    let expected = ["tell", "what", "held", "Done", "thing", "things", "one", "one", "gone"];
    assert_eq!(vague_names(code), expected);
}
