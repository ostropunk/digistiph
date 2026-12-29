//! Started from the Finder, a program on a Mac isn't told the language or where Homebrew's programs are, and what
//! GTK needs is in the app itself (`packaging/mac/app.sh` puts it there). In a terminal, what is set already stays.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

/// Where Homebrew and MacPorts put programs, such as Elektroid.
const PROGRAMS: &str = "/opt/homebrew/bin:/opt/local/bin:/usr/local/bin";

/// To be called first of all in `main`.
pub fn prepare() {
    let set = |name: &str, value: OsString| {
        // SAFETY: there are no other threads yet.
        unsafe { std::env::set_var(name, value) };
    };
    let is_set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if !["LANG", "LC_ALL", "LANGUAGE"].into_iter().any(is_set)
        && let Some(locale) = locale()
    {
        set("LANG", locale.into());
    }
    let mut path = std::env::var_os("PATH").unwrap_or_default();
    path.push(":");
    path.push(PROGRAMS);
    set("PATH", path);
    if let Some(share) = share_of(std::env::current_exe().ok().as_deref()) {
        set("GSETTINGS_SCHEMA_DIR", share.join("glib-2.0/schemas").into());
        set("XDG_DATA_DIRS", share.into());
    }
}

/// The app's own folder for what GTK needs. None: this isn't in an app.
fn share_of(program: Option<&Path>) -> Option<std::path::PathBuf> {
    let share = program?.parent()?.parent()?.join("Resources/share");
    share.is_dir().then_some(share)
}

fn locale() -> Option<String> {
    let said = Command::new("/usr/bin/defaults").args(["read", "-g", "AppleLocale"]).output().ok()?;
    as_locale(&String::from_utf8(said.stdout).ok()?)
}

/// "sv_SE@currency=EUR" as "sv_SE.UTF-8".
fn as_locale(said: &str) -> Option<String> {
    let name = said.trim().split('@').next().filter(|n| !n.is_empty())?;
    Some(format!("{}.UTF-8", name.replace('-', "_")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_locale() {
        assert_eq!(as_locale("sv_SE@currency=EUR\n").as_deref(), Some("sv_SE.UTF-8"));
        assert_eq!(as_locale("en-SE").as_deref(), Some("en_SE.UTF-8"));
        assert_eq!(as_locale("\n"), None);
    }
}
