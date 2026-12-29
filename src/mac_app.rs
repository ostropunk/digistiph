//! Sets environment variables at the start on a Mac. A program that is started from the Finder isn't told the
//! language or where Homebrew's programs are. GTK must also be told that its files are inside the app, where
//! `packaging/mac/app.sh` puts them. A language that is already set, as in a terminal, is kept.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use adw::prelude::*;
use gtk::gio;

/// Where Homebrew and MacPorts put programs, such as Elektroid.
const PROGRAM_FOLDERS: &str = "/opt/homebrew/bin:/opt/local/bin:/usr/local/bin";

/// Has to be called first in `main`: setting environment variables is only safe before there are other threads.
pub fn prepare_environment() {
    let set_variable = |name: &str, value: OsString| {
        // SAFETY: there are no other threads yet.
        unsafe { std::env::set_var(name, value) };
    };
    let is_set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if !["LANG", "LC_ALL", "LANGUAGE"].into_iter().any(is_set)
        && let Some((language_locale, number_locale)) =
            pick_locales(&user_locale().unwrap_or_default(), &installed_locales())
    {
        set_variable("LANG", language_locale.into());
        set_variable("LC_NUMERIC", number_locale.into());
    }
    // GTK's usual way of drawing uses the graphics chip, and leaves the window black on some Macs, such as GitHub's. This
    // one is slower, but always works.
    if !is_set("GSK_RENDERER") {
        set_variable("GSK_RENDERER", "cairo".into());
    }
    // The Mac's own way of measuring letters places them higher than GTK expects, and their tops are cut off. FreeType's
    // way ("fc") doesn't.
    if !is_set("PANGOCAIRO_BACKEND") {
        set_variable("PANGOCAIRO_BACKEND", "fc".into());
    }
    let mut path =
        std::env::var_os("PATH").filter(|path| !path.is_empty()).unwrap_or_else(|| "/usr/bin:/bin".into());
    path.push(":");
    path.push(PROGRAM_FOLDERS);
    set_variable("PATH", path);
    if let Some(share) = app_share_folder(std::env::current_exe().ok().as_deref()) {
        set_variable("GSETTINGS_SCHEMA_DIR", share.join("glib-2.0/schemas").into());
        // (These two don't exist, and that is on purpose: without them, GTK's libraries would load Homebrew's
        // add-ons, which may not fit the libraries in the app.)
        set_variable("GIO_MODULE_DIR", share.join("no-modules").into());
        set_variable("GDK_PIXBUF_MODULE_FILE", share.join("no-modules.cache").into());
        set_variable("FONTCONFIG_FILE", share.join("fonts.conf").into());
        set_variable("XDG_DATA_DIRS", share.into());
    }
}

/// Whether this is the Mac app, and not the program by itself.
pub fn is_run_from_app() -> bool {
    app_share_folder(std::env::current_exe().ok().as_deref()).is_some()
}

/// The folder inside the app with the files that GTK needs. None: the program isn't run from an app.
fn app_share_folder(program: Option<&Path>) -> Option<std::path::PathBuf> {
    let share = program?.parent()?.parent()?.join("Resources/share");
    share.is_dir().then_some(share)
}

/// The language and region that the user chose for the Mac, as "sv_SE".
fn user_locale() -> Option<String> {
    let output = Command::new("/usr/bin/defaults").args(["read", "-g", "AppleLocale"]).output().ok()?;
    String::from_utf8(output.stdout).ok()
}

/// The locales that are installed on the Mac, sorted. There may be none for the language and the region that the user
/// has chosen, such as English in Sweden.
fn installed_locales() -> Vec<String> {
    let folders = std::fs::read_dir("/usr/share/locale").into_iter().flatten().flatten();
    let mut locales: Vec<String> =
        folders.filter_map(|folder| folder.file_name().into_string().ok()).collect();
    locales.sort();
    locales
}

/// Picks two of the `known` locales for the user's choice: one for the language, and one for how numbers are written
/// in the region. None: there is no locale for the language.
fn pick_locales(chosen: &str, known: &[String]) -> Option<(String, String)> {
    let name = chosen.trim().split('@').next()?.replace('-', "_");
    // (There may be a writing system between the language and the region, as in "zh_Hans_CN".)
    let language = name.split('_').next().filter(|language| !language.is_empty())?;
    let region = name.split('_').skip(1).last().unwrap_or_default();
    let is_known = |name: &String| known.contains(name);
    let exact_locale = Some(format!("{language}_{region}.UTF-8")).filter(is_known);
    let first_match = |start: &str, end: &str| {
        known.iter().find(|locale| locale.starts_with(start) && locale.ends_with(end)).cloned()
    };
    let language_locale = exact_locale
        .or_else(|| Some(format!("{language}_US.UTF-8")).filter(is_known))
        .or_else(|| first_match(&format!("{language}_"), ".UTF-8"))?;
    let number_locale =
        first_match("", &format!("_{region}.UTF-8")).filter(|_| !language_locale.contains(region));
    Some((language_locale.clone(), number_locale.unwrap_or(language_locale)))
}

/// Makes text grey with a paler colour, where the theme does it by fading. On a Mac, GTK cuts off the top of faded text
/// when it draws without the graphics chip.
pub fn avoid_faded_text(_: &adw::Application) {
    let Some(display) = gtk::gdk::Display::default() else { return };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(
        ".dim-label, .dimmed, placeholder, .subtitle { opacity: 1; color: alpha(currentColor, 0.55); }",
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

/// Adds the action that "Quit" in the Mac's menu runs: it closes the window, and that ends the program.
pub fn add_quit_action(app: &adw::Application) {
    let quit = gio::SimpleAction::new("quit", None);
    let weak = app.downgrade();
    quit.connect_activate(move |_, _| {
        if let Some(window) = weak.upgrade().and_then(|app| app.active_window()) {
            window.close();
        }
    });
    app.add_action(&quit);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_installed_locales_are_picked() {
        let known = ["de_DE.UTF-8", "en_GB.UTF-8", "en_US.UTF-8", "sv_SE", "sv_SE.UTF-8", "zh_CN.UTF-8"];
        let known = known.map(str::to_owned);
        let picked =
            |chosen| pick_locales(chosen, &known).map(|(language, numbers)| format!("{language} {numbers}"));
        assert_eq!(picked("sv_SE@currency=EUR\n").as_deref(), Some("sv_SE.UTF-8 sv_SE.UTF-8"));
        assert_eq!(picked("en_SE\n").as_deref(), Some("en_US.UTF-8 sv_SE.UTF-8"));
        assert_eq!(picked("zh-Hans_CN").as_deref(), Some("zh_CN.UTF-8 zh_CN.UTF-8"));
        assert_eq!(picked("sv_FI").as_deref(), Some("sv_SE.UTF-8 sv_SE.UTF-8"));
        assert_eq!(picked("en").as_deref(), Some("en_US.UTF-8 en_US.UTF-8"));
        assert_eq!(picked("\n"), None);
    }
}
