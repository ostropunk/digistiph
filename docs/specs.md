# How Digistiph is built

Rust 2024. `src/` has three parts: the core, which knows nothing of GTK (`library`, `scanner`, `classify`, `audio`,
`browse`, `zips`, `export`), the player (`player`), and the window (`window`, `list`, `sidebar`, `panel`, `playbar`,
`dialogs`). It started from Apertiph's code: the scanner, backups, language files and safe file writing come from there.

## Threads

- The **window** holds every sound in memory and filters and sorts there. It never writes to the library.
- The **writer** makes all changes, one at a time. After each, the window reads the library anew on another thread.
- The **scanner** watches the folders and has its own connection. It reads new files on several threads.
- The **player** reads a file on one thread and plays on the sound card's.

Undo: while a change is made, triggers write down the SQL that takes it back.

## Where things are

| What | Where |
| --- | --- |
| Library (SQLite) | `~/.local/share/digistiph/library.db` |
| Backups | `backups` beside it |
| Settings | `~/.config/digistiph/settings.toml` |

The tables are described in `src/library/schema.rs`. A guess (`instrument`) and what the user said (`my_instrument`) are
kept apart, so a scan can't touch a correction. A moved file is known by its fingerprint and keeps everything. One that
is gone is forgotten after 30 days, unless it is marked or in a kit or pack.

## Limits

- A sound longer than 10 minutes plays only its first 10 minutes, and is not exported.
- Zip files are not trusted: a path that leads out of the pack's folder is skipped, and the disk is checked for room.

## Speed

`cargo test --release speed -- --ignored --nocapture` makes a library of 60 000 sounds and fails if it is slow. On an
SSD: first scan 1.6 s, scan again 0.2 s, reading the library 0.1 s, search 5 ms, sorting 40 ms.

`DIGISTIPH_ZIPS=folder cargo test --release real_packs -- --ignored --nocapture` unpacks copies of real packs and lists
how each sound was sorted.

## Libraries

| Library | For | Licence |
| --- | --- | --- |
| gtk4, libadwaita | the window | MIT (the C libraries: LGPL) |
| rusqlite, with SQLite built in | the library file | MIT, public domain |
| symphonia | reading sound files | MPL-2.0 |
| cpal | playing | Apache-2.0 |
| rubato | another sample rate | MIT |
| zip | packs | MIT |
| notify | seeing changes in folders | CC0-1.0 |
| md-5, async-channel, toml, libc, thiserror | fingerprints, threads, settings, errors | MIT or Apache-2.0 |
