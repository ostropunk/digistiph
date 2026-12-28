//! Every text Digistiph shows, by key, in the chosen language: `t!("viewer.next")`,
//! `t!("files.renamed", name = new)`, `tn!("count.pictures", n)`. The texts are in
//! `data/languages/<code>.toml` (English, `en.toml`, has every key; see `data/languages/README.md`),
//! and a file of the user's own in `~/.local/share/digistiph/languages/<code>.toml` goes over them,
//! or adds a language. Which language: `language` in settings.toml, else the system's
//! (`LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, `LANG`), else English. A key missing in the language
//! shows the English; missing there too, the key itself (and the log says so). Month names and
//! the decimal mark follow the system's locale (`LC_TIME`, `LC_NUMERIC`); the files' are the
//! fallback.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;

/// The languages Digistiph comes with: (code, file).
pub const BUILT_IN: &[(&str, &str)] =
    &[("en", include_str!("../data/languages/en.toml")), ("sv", include_str!("../data/languages/sv.toml"))];

#[derive(Clone, Debug, PartialEq)]
pub enum Text {
    One(String),
    /// A number's forms, by CLDR category: zero, one, two, few, many, other.
    Forms(HashMap<String, String>),
}

pub type Texts = HashMap<String, Text>;

struct Lang {
    code: String,
    texts: Texts,
    english: Texts,
}

static LANG: OnceLock<Lang> = OnceLock::new();

fn lang() -> &'static Lang {
    LANG.get_or_init(|| {
        let code = chosen();
        let english = load("en");
        let texts = if code == "en" { english.clone() } else { load(&code) };
        Lang { code, texts, english }
    })
}

/// The language chosen: the setting, else the system's (its first part: sv_SE.UTF-8 is sv).
fn chosen() -> String {
    // The unit tests check English texts, whatever the machine's language.
    if cfg!(test) {
        return "en".into();
    }
    let from_env = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .flat_map(|v| v.split(':').map(str::to_string).collect::<Vec<_>>())
        .map(|v| short(&v))
        .find(|v| !v.is_empty());
    crate::settings::language()
        .map(|v| short(&v))
        .filter(|v| !v.is_empty())
        .or(from_env)
        .unwrap_or_else(|| "en".into())
}

fn short(v: &str) -> String {
    let c = v.split(['_', '.', '@', '-']).next().unwrap_or_default().to_lowercase();
    if c == "c" || c == "posix" { "en".into() } else { c }
}

/// A language's texts: built in, the user's own file over them.
fn load(code: &str) -> Texts {
    let mut texts = BUILT_IN.iter().find(|(c, _)| *c == code).map(|(_, f)| parse(f)).unwrap_or_default();
    let own = gtk::glib::user_data_dir().join("digistiph").join("languages").join(format!("{code}.toml"));
    if let Ok(s) = std::fs::read_to_string(&own) {
        texts.extend(parse(&s));
    }
    texts
}

const FORMS: &[&str] = &["zero", "one", "two", "few", "many", "other"];

/// A language file: dotted keys (`[viewer]` then `next = "…"` is `viewer.next`); a table of only
/// number forms is one text. Empty texts are left out (the English shows).
pub fn parse(s: &str) -> Texts {
    let mut out = Texts::new();
    match s.parse::<toml::Table>() {
        Ok(t) => walk(&t, "", &mut out),
        Err(e) => gtk::glib::g_warning!("digistiph", "a language file doesn't read: {e}"),
    }
    out
}

fn walk(t: &toml::Table, prefix: &str, out: &mut Texts) {
    for (k, v) in t {
        let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
        match v {
            toml::Value::String(s) if !s.is_empty() => {
                out.insert(key, Text::One(s.clone()));
            }
            toml::Value::Table(sub) if !sub.is_empty() && sub.keys().all(|k| FORMS.contains(&k.as_str())) => {
                let forms: HashMap<String, String> = sub
                    .iter()
                    .filter_map(|(k, v)| {
                        v.as_str().filter(|s| !s.is_empty()).map(|s| (k.clone(), s.to_string()))
                    })
                    .collect();
                if !forms.is_empty() {
                    out.insert(key, Text::Forms(forms));
                }
            }
            toml::Value::Table(sub) => walk(sub, &key, out),
            _ => {}
        }
    }
}

/// The number form `n` takes in a language (CLDR's rules, for the languages likely here).
pub fn form(code: &str, n: u64) -> &'static str {
    let (n10, n100) = (n % 10, n % 100);
    match code {
        "ja" | "zh" | "ko" | "th" | "vi" | "id" => "other",
        "fr" | "pt" => {
            if n <= 1 {
                "one"
            } else {
                "other"
            }
        }
        "pl" => match n {
            1 => "one",
            _ if (2..=4).contains(&n10) && !(12..=14).contains(&n100) => "few",
            _ => "many",
        },
        "ru" | "uk" => match () {
            _ if n10 == 1 && n100 != 11 => "one",
            _ if (2..=4).contains(&n10) && !(12..=14).contains(&n100) => "few",
            _ => "many",
        },
        "cs" | "sk" => match n {
            1 => "one",
            2..=4 => "few",
            _ => "other",
        },
        "ro" => match n {
            1 => "one",
            _ if n == 0 || (1..=19).contains(&n100) => "few",
            _ => "other",
        },
        _ => {
            if n == 1 {
                "one"
            } else {
                "other"
            }
        }
    }
}

fn pick(text: &Text, code: &str, n: Option<u64>) -> String {
    match text {
        Text::One(s) => s.clone(),
        Text::Forms(f) => {
            let want = form(code, n.unwrap_or(0));
            f.get(want).or_else(|| f.get("other")).or_else(|| f.values().next()).cloned().unwrap_or_default()
        }
    }
}

/// Fills `{name}` with its value.
pub fn fill(mut s: String, args: &[(&str, &dyn Display)]) -> String {
    for (k, v) in args {
        let mark = format!("{{{k}}}");
        if s.contains(&mark) {
            s = s.replace(&mark, &v.to_string());
        }
    }
    s
}

/// A number written with a point, with the system's decimal mark (its locale's `LC_NUMERIC`:
/// 2,4 in Swedish), else the language file's.
pub fn decimal(s: String) -> String {
    let mark = system_decimal_mark().unwrap_or_else(|| text("format.decimal_mark", None, &[]));
    if mark == "." { s } else { s.replace('.', &mark) }
}

unsafe extern "C" {
    fn setlocale(category: i32, locale: *const std::ffi::c_char) -> *mut std::ffi::c_char;
    fn nl_langinfo(item: i32) -> *const std::ffi::c_char;
}

/// The system locale's decimal mark (None: no locale set up, or it gives none).
fn system_decimal_mark() -> Option<String> {
    static MARK: OnceLock<Option<String>> = OnceLock::new();
    MARK.get_or_init(|| {
        if cfg!(test) {
            return None;
        }
        const LC_NUMERIC: i32 = 1;
        const RADIXCHAR: i32 = LC_NUMERIC << 16; // glibc's _NL_ITEM(LC_NUMERIC, 0)
        // SAFETY: setlocale with "" takes the environment's locale (GTK does the same when it
        // starts); nl_langinfo's answer is read at once, before anything changes the locale.
        unsafe {
            if setlocale(LC_NUMERIC, c"".as_ptr()).is_null() {
                return None;
            }
            let p = nl_langinfo(RADIXCHAR);
            if p.is_null() {
                return None;
            }
            let s = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
            (!s.is_empty()).then_some(s)
        }
    })
    .clone()
}

/// The text for `key` (see `t!`); `n`: the number its form follows (`tn!`).
pub fn text(key: &str, n: Option<u64>, args: &[(&str, &dyn Display)]) -> String {
    let l = lang();
    let s = match (l.texts.get(key), l.english.get(key)) {
        (Some(t), _) => pick(t, &l.code, n),
        (None, Some(t)) => pick(t, "en", n),
        (None, None) => {
            gtk::glib::g_warning!("digistiph", "no text for the key {key}");
            key.to_string()
        }
    };
    match n {
        Some(n) => {
            let mut all: Vec<(&str, &dyn Display)> = vec![("count", &n)];
            all.extend_from_slice(args);
            fill(s, &all)
        }
        None => fill(s, args),
    }
}

/// The text for a key, with `{name}`s filled in: `t!("files.renamed", name = new)`.
#[macro_export]
macro_rules! t {
    ($key:expr) => { $crate::lang::text($key, None, &[]) };
    ($key:expr, $($k:ident = $v:expr),+ $(,)?) => {
        $crate::lang::text($key, None, &[$((stringify!($k), &$v as &dyn std::fmt::Display)),+])
    };
}

/// A text with a number: its form follows the number, which fills `{count}`:
/// `tn!("count.pictures", n)`.
#[macro_export]
macro_rules! tn {
    ($key:expr, $n:expr) => { $crate::lang::text($key, Some($n as u64), &[]) };
    ($key:expr, $n:expr, $($k:ident = $v:expr),+ $(,)?) => {
        $crate::lang::text($key, Some($n as u64), &[$((stringify!($k), &$v as &dyn std::fmt::Display)),+])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn english() -> Texts {
        parse(BUILT_IN[0].1)
    }

    /// The `{name}`s in a text.
    fn marks(t: &Text) -> Vec<String> {
        let all = match t {
            Text::One(s) => vec![s.clone()],
            Text::Forms(f) => f.values().cloned().collect(),
        };
        let mut out: Vec<String> = all
            .iter()
            .flat_map(|s| s.split('{').skip(1).filter_map(|p| p.split_once('}').map(|(m, _)| m.to_string())))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// The source files but this one: their paths and text.
    fn source() -> Vec<(String, String)> {
        let mut out = vec![];
        let mut dirs = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                    continue;
                }
                if p.extension().is_none_or(|x| x != "rs") || p.ends_with("lang.rs") {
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
            "tell",
            "toast",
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
            organiser.tell(&format!("Saved {n}"));
            title.set_title(&t!("menu.open"));
            zoom.set_label("100%");
            window.set_title(Some("Digistiph"));
            gio::SimpleAction::new("next", None);
        "#;
        let expected =
            ["Open", "No pictures", "Rename", "Add a folder", "Close", "Size", "Tags", "Saved {n}"];
        assert_eq!(words_in(code), expected);
    }

    #[test]
    fn every_key_in_the_code_is_in_english() {
        let en = english();
        let missing: Vec<_> = keys_in_code().into_iter().filter(|(k, _)| !en.contains_key(k)).collect();
        assert!(missing.is_empty(), "not in en.toml: {missing:#?}");
        let missing: Vec<_> = crate::keys::KEYS
            .iter()
            .flat_map(|k| [k.section, k.what])
            .filter(|k| !k.is_empty() && !en.contains_key(*k))
            .collect();
        assert!(missing.is_empty(), "not in en.toml: {missing:#?}");
    }

    #[test]
    fn every_english_text_is_used() {
        let mut used: std::collections::HashSet<String> =
            keys_in_code().into_iter().map(|(k, _)| k).collect();
        used.extend(crate::keys::KEYS.iter().flat_map(|k| [k.section.to_string(), k.what.to_string()]));
        // Keys put together in the code: every key starting so counts as used.
        let made = ["instrument.", "kind.", "format."];
        let unused: Vec<_> = english()
            .into_keys()
            .filter(|k| !used.contains(k) && !made.iter().any(|m| k.starts_with(m)))
            .collect();
        assert!(unused.is_empty(), "in en.toml but not asked for: {unused:#?}");
    }

    /// Each language file reads as TOML (a broken one would leave only the English).
    #[test]
    fn language_files_read() {
        for (code, file) in BUILT_IN {
            assert!(file.parse::<toml::Table>().is_ok(), "{code}.toml doesn't read");
        }
    }

    /// Each language: only keys English has, the same `{name}`s, and its number forms.
    #[test]
    fn languages_match_english() {
        let en = english();
        for (code, file) in &BUILT_IN[1..] {
            for (k, t) in parse(file) {
                let e = en.get(&k).unwrap_or_else(|| panic!("{code}: {k} isn't in English"));
                assert_eq!(marks(&t), marks(e), "{code}: {k} fills other names");
                if let (Text::Forms(f), Text::Forms(_)) = (&t, e) {
                    for n in [0, 1, 2, 5, 22] {
                        let want = form(code, n);
                        assert!(f.contains_key(want) || f.contains_key("other"), "{code}: {k} lacks {want}");
                    }
                }
            }
        }
    }

    #[test]
    fn forms_fill_and_fall_back() {
        let t = parse(
            "[count]\npictures = { one = \"{count} picture\", other = \"{count} pictures\" }\nx = \"\"\n",
        );
        assert!(!t.contains_key("count.x"));
        let p = &t["count.pictures"];
        assert_eq!(fill(pick(p, "en", Some(1)), &[("count", &1)]), "1 picture");
        assert_eq!(fill(pick(p, "pl", Some(3)), &[("count", &3)]), "3 pictures"); // no "few": other
        assert_eq!(form("pl", 22), "few");
        assert_eq!(form("pl", 12), "many");
        assert_eq!(form("fr", 0), "one");
        assert_eq!(short("sv_SE.UTF-8"), "sv");
        assert_eq!(short("C"), "en");
    }
}
