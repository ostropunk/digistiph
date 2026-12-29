//! Every text Digistiph shows, by key: `t!("player.play")`, `t!("kit.slot", nr = 1, name = name)`,
//! `tn!("count.sounds", n)`. The texts are in `data/languages/`. Looking them up is done by the package `tiph`, which
//! has some texts of its own too. How it works: `data/languages/README.md`.

use std::fmt::Display;

pub use tiph::lang::decimal;

/// The languages Digistiph comes with: the code, and what is in the language file. English is first.
pub const BUILT_IN: &[(&str, &str)] = &[
    ("en", include_str!("../../data/languages/en.toml")),
    ("sv", include_str!("../../data/languages/sv.toml")),
];

/// The text for `key`, with the values in `args` filled in. If there is a `number`, it decides the form of the text,
/// and is filled in as `{count}`.
pub fn text(key: &str, number: Option<u64>, args: &[(&str, &dyn Display)]) -> String {
    crate::start();
    tiph::lang::text(key, number, args)
}

/// The text for a key, with `{name}`s filled in: `t!("files.renamed", name = new)`.
#[macro_export]
macro_rules! t {
    ($key:expr) => { $crate::lang::text($key, None, &[]) };
    ($key:expr, $($k:ident = $v:expr),+ $(,)?) => {
        $crate::lang::text($key, None, &[$((stringify!($k), &$v as &dyn std::fmt::Display)),+])
    };
}

/// A text with a number: its form follows the number, which is filled in as `{count}`: `tn!("count.sounds", n)`.
#[macro_export]
macro_rules! tn {
    ($key:expr, $n:expr) => { $crate::lang::text($key, Some($n as u64), &[]) };
    ($key:expr, $n:expr, $($k:ident = $v:expr),+ $(,)?) => {
        $crate::lang::text($key, Some($n as u64), &[$((stringify!($k), &$v as &dyn std::fmt::Display)),+])
    };
}
