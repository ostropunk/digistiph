# How Digistiph is built

Rust 2024. `src/` has three parts: the core, which knows nothing of GTK (`library`, `scanner`, `classify`, `audio`,
`browse`, `zips`, `export`, `digitakt`), the player (`player`), and the window (`window`, `list`, `grid`, `sidebar`,
`filterbar`, `panel`, `playbar`, `dialogs`). The list and the grid share `items` (the model, what is chosen, dragging), and
the sidebar and the filters share `rows`. It started from Apertiph's code: the scanner, backups, language files and safe file writing come from there.

## Threads

- The **window** holds every sound in memory and filters and sorts there. It never writes to the library.
- The **writer** makes all changes, one at a time. After each, the window reads the library anew on another thread.
- The **scanner** watches the folders and has its own connection. It reads new files on several threads.
- The **player** reads a file on one thread and plays on the sound card's.
- The **shapes** on the tiles are read on two threads, those asked for last first, and only for tiles on the screen.
  So are the **covers** in folders, which are kept small, 240 dots a side, up to 500 of them.

Sounds go to the Digitakt II with `elektroid-cli` (Elektroid 3.4, GPL-3.0, run as its own program and not part of
Digistiph), one at a time. Each is converted into a hidden folder in `~/.cache/digistiph` first, and removed when sent.

MIDI comes through ALSA's sequencer, on the window's thread. A device is connected to only while the window is active and
nothing is sent: a program such as Elektroid needs the Digitakt's port alone, and gets "device busy" otherwise.

What the keys play is mixed from memory: a kit's sounds are read when it is opened, up to 160 MB of them, and as much
again is kept of other sounds that played last. Other
pitches are made by reading along a cubic curve between the samples.

Whether the computer's sound is off is heard from `pactl subscribe`. Without `pactl` it counts as on.

## Zip files

A scan also lists the zip files in the folders (table `zips`) and looks into new ones: only their lists of files are
read. The window asks about those that are new once the folders have been quiet for a moment, so a large copy that is
still going on isn't asked about bit by bit. A zip file without its list of files, as while it is copied, is looked at
again by the next scan.

A pack counts as unpacked when its first sound is where it would go, with the right size. What the user said about a zip
file is kept with its size and date, so it is known where it was moved, and for 30 days after it is gone.

Three are unpacked at a time, each into a hidden folder that gets its name when it is whole. Each reserves its room on
the disk first. A hidden folder that a stopped Digistiph left is removed by a scan after a day.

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

`cargo test --release speed -- --ignored --nocapture` makes a library of 180 000 sounds and fails if it is slow. On an
SSD: first scan 5.3 s, scan again 0.6 s, reading the library 0.3 s, search 19 ms, sorting 130 ms, tiles 30 ms.

With `real_zips` instead of `speed`, and `DIGISTIPH_ZIPS=folder`, it only looks into the zip files in that folder and
below: 93 with 160 000 sounds take 2.7 s.

`DIGISTIPH_ZIPS=folder cargo test --release real_packs -- --ignored --nocapture` unpacks copies of real packs and lists
how each sound was sorted.

## Libraries

| Library | For | Licence |
| --- | --- | --- |
| gtk4, libadwaita | the window | MIT (the C libraries: LGPL) |
| rusqlite, with SQLite built in | the library file | MIT, public domain |
| symphonia | reading sound files | MPL-2.0 |
| cpal | playing | Apache-2.0 |
| alsa, glib-unix | MIDI keyboards | MIT (alsa: or Apache-2.0) |
| rubato | another sample rate | MIT |
| zip | packs | MIT |
| notify | seeing changes in folders | CC0-1.0 |
| md-5, async-channel, toml, libc, thiserror | fingerprints, threads, settings, errors | MIT or Apache-2.0 |
