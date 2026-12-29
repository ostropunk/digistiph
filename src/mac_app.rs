//! Sets environment variables at the start on a Mac. A program that is started from the Finder isn't told the
//! language or where Homebrew's programs are. GTK must also be told that its files are inside the app, where
//! `packaging/mac/app.sh` puts them. A language that is already set, as in a terminal, is kept.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use adw::prelude::*;
use gtk::gio;

/// Where Homebrew and MacPorts put programs, such as Elektroid.
const PROGRAMS: &str = "/opt/homebrew/bin:/opt/local/bin:/usr/local/bin";

/// Has to be called first in `main`: setting environment variables is only safe before there are other threads.
pub fn prepare() {
    let set = |name: &str, value: OsString| {
        // SAFETY: there are no other threads yet.
        unsafe { std::env::set_var(name, value) };
    };
    let is_set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if !["LANG", "LC_ALL", "LANGUAGE"].into_iter().any(is_set)
        && let Some((language, numbers)) = locales(&chosen().unwrap_or_default(), &known())
    {
        set("LANG", language.into());
        set("LC_NUMERIC", numbers.into());
    }
    let mut path =
        std::env::var_os("PATH").filter(|p| !p.is_empty()).unwrap_or_else(|| "/usr/bin:/bin".into());
    path.push(":");
    path.push(PROGRAMS);
    set("PATH", path);
    if let Some(share) = share_of(std::env::current_exe().ok().as_deref()) {
        set("GSETTINGS_SCHEMA_DIR", share.join("glib-2.0/schemas").into());
        // (These two don't exist, and that is on purpose: without them, GTK's libraries would load Homebrew's
        // add-ons, which may not fit the libraries in the app.)
        set("GIO_MODULE_DIR", share.join("no-modules").into());
        set("GDK_PIXBUF_MODULE_FILE", share.join("no-modules.cache").into());
        set("XDG_DATA_DIRS", share.into());
    }
}

/// The folder inside the app with the files that GTK needs. None: the program isn't run from an app.
fn share_of(program: Option<&Path>) -> Option<std::path::PathBuf> {
    let share = program?.parent()?.parent()?.join("Resources/share");
    share.is_dir().then_some(share)
}

/// The language and region that the user chose for the Mac, as "sv_SE".
fn chosen() -> Option<String> {
    let said = Command::new("/usr/bin/defaults").args(["read", "-g", "AppleLocale"]).output().ok()?;
    String::from_utf8(said.stdout).ok()
}

/// The locales that are installed on the Mac, sorted. The user can choose a language and region that have none
/// together, such as English in Sweden.
fn known() -> Vec<String> {
    let folders = std::fs::read_dir("/usr/share/locale").into_iter().flatten().flatten();
    let mut known: Vec<String> = folders.filter_map(|f| f.file_name().into_string().ok()).collect();
    known.sort();
    known
}

/// Picks two of the `known` locales for the user's choice: one for the language, and one for how numbers are written
/// in the region. None: there is no locale for the language.
fn locales(chosen: &str, known: &[String]) -> Option<(String, String)> {
    let name = chosen.trim().split('@').next()?.replace('-', "_");
    // (There may be a writing system between the language and the region, as in "zh_Hans_CN".)
    let language = name.split('_').next().filter(|l| !l.is_empty())?;
    let region = name.split('_').skip(1).last().unwrap_or_default();
    let is_known = |name: &String| known.contains(name);
    let both = Some(format!("{language}_{region}.UTF-8")).filter(is_known);
    let first =
        |start: &str, end: &str| known.iter().find(|k| k.starts_with(start) && k.ends_with(end)).cloned();
    let words = both
        .or_else(|| Some(format!("{language}_US.UTF-8")).filter(is_known))
        .or_else(|| first(&format!("{language}_"), ".UTF-8"))?;
    let numbers = first("", &format!("_{region}.UTF-8")).filter(|_| !words.contains(region));
    Some((words.clone(), numbers.unwrap_or(words)))
}

/// Adds the action that "Quit" in the Mac's menu runs: it closes the window, and that ends the program.
pub fn add_quit(app: &adw::Application) {
    let quit = gio::SimpleAction::new("quit", None);
    let weak = app.downgrade();
    quit.connect_activate(move |_, _| {
        if let Some(window) = weak.upgrade().and_then(|a| a.active_window()) {
            window.close();
        }
    });
    app.add_action(&quit);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locale_that_there_is() {
        let known = ["de_DE.UTF-8", "en_GB.UTF-8", "en_US.UTF-8", "sv_SE", "sv_SE.UTF-8", "zh_CN.UTF-8"];
        let known = known.map(str::to_owned);
        let of = |chosen| locales(chosen, &known).map(|(a, b)| format!("{a} {b}"));
        assert_eq!(of("sv_SE@currency=EUR\n").as_deref(), Some("sv_SE.UTF-8 sv_SE.UTF-8"));
        assert_eq!(of("en_SE\n").as_deref(), Some("en_US.UTF-8 sv_SE.UTF-8"));
        assert_eq!(of("zh-Hans_CN").as_deref(), Some("zh_CN.UTF-8 zh_CN.UTF-8"));
        assert_eq!(of("sv_FI").as_deref(), Some("sv_SE.UTF-8 sv_SE.UTF-8"));
        assert_eq!(of("en").as_deref(), Some("en_US.UTF-8 en_US.UTF-8"));
        assert_eq!(of("\n"), None);
    }
}
