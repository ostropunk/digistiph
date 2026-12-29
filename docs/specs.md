# How Digistiph is built

Rust 2024. It started from Apertiph's code: the scanner, backups, language files and safe file writing come from there,
and it is laid out in the same way.

## The code

There are two packages. GTK isn't among the core's dependencies, so nothing in it can come to need a window or a screen.

- **`digistiph-core`**, in `core/`: the library (`library`, `scanner`, `classify`), sound (`audio`, `player`), what is shown and
  in what order (`browse`, `groups`, `covers`, `names`), packs in zip files (`zips`), exports (`samplers`, `export`), the
  settings and texts (`settings`, `lang`), and the terminal's commands (`commands`). It uses GLib and GIO for the
  system's folders, dates and the room on a disk.
- **`digistiph`**, in `src/`: the window (`window`, `list`, `grid`, `sidebar`, `filterbar`, `panel`, `playbar`, `dialogs`),
  MIDI keyboards (`midi`), and whether the computer is muted (`system_sound`). The list and the grid share `items` (the
  model, what is chosen, dragging), and the sidebar and the filters share `rows`.

`cargo test` tests both. Test helpers that both use are in the core's `testutil.rs`, behind its feature `testing`, which only
the window's tests turn on.

### Linux and Mac

Where a system has a way of its own, there is a common part and one file for each system beside it, much as with the
samplers. The common part says at its top what a system's file has to give. Nothing else in Digistiph asks which system
it is on, but for the main key of the shortcuts (`keys::MAIN_MODIFIER`: Ctrl, or Cmd on a Mac).

| Common part | Linux | Mac |
| --- | --- | --- |
| `src/midi.rs` | `midi/linux.rs`: ALSA's sequencer | `midi/mac.rs`: CoreMIDI |
| `src/system_sound.rs` | `system_sound/linux.rs`: `pactl` | `system_sound/mac.rs`: CoreAudio |
| `core/src/fsx.rs` | `fsx/linux.rs` | `fsx/mac.rs` |

`src/mac_app.rs` is there only on a Mac: it sets what a program started from the Finder isn't told.

`packaging/mac/app.sh` makes the Mac app, with GTK and all else that it needs inside. `.github/workflows/mac.yml` runs the
tests on GitHub's Mac at each push, makes the app and starts it.

## Threads

- The **window** holds every sound in memory and filters and sorts there. It never writes to the library.
- The **writer** makes all changes that the window asks for, one at a time. After each, the window reads the library anew on another thread.
- The **scanner** watches the folders and has its own connection. It reads new files on several threads.
- The **player** reads a file on one thread and plays on the sound card's.
- The **shapes** on the tiles are read on two threads, those asked for last first, and only for tiles on the screen.
  The **covers** in folders are read on two others. They are kept small, 240 dots a side, up to 500 of them. For a
  collage up to 2,000 folders are looked in, at most four levels down.

Sounds go to the Digitakt II with `elektroid-cli` (Elektroid 3.4, GPL-3.0, run as its own program and not part of
Digistiph), one at a time. Each is converted into a hidden folder in `~/.cache/digistiph` first, and removed when sent.

### Samplers

Each sampler is a file of its own in `core/src/samplers/`: `digitakt_2.rs` and `mpc_sample.rs`. The rest of Digistiph has no
device by name; it asks a `Sampler` for what it needs. To add one:

1. Write a file with its `Device`. It must have a `saved_name` (kept in the library, so never changed), a name, and the format of
   its WAV files. That is enough for exports.
2. Say more if it is so: how many sounds it has room for, which names it can show, what its card looks like, how a kit
   becomes a project (`ProjectTemplate` and `ProjectBuilder`), or how sounds are sent to it (`SamplerConnection`).
3. Put it in `DEVICES` in `core/src/samplers.rs`, and its texts under a heading of its own in each language file.

They are built into the program: a new one comes with a new version of Digistiph, not as a file to install. The library
keeps the key in the column `sampler` of `collections` (version 3). A key that this version doesn't know counts as the
first in `DEVICES`.

A project for the MPC Sample is five lines of text and then JSON, packed with gzip. Digistiph changes the user's own empty
project: it adds the sounds to the lists `samples`, and puts each on the first layer of its pad, up to its last sample
frame. All else stays, number for number, for the MPC Sample tells `1.0` from `1`. How the files are built was learnt from
[mpcsample](https://github.com/WorldLinkStudio/mpcsample) (GPL-3.0); none of its code or data is here.

MIDI is heard on the window's thread. A device is connected to only while the window is active and
nothing is sent: a program such as Elektroid needs the Digitakt's port alone, and gets "device busy" otherwise.

What the keys play is mixed from memory: a kit's sounds are read when it is opened, up to 160 MB of them, and as much
again is kept of other sounds that played last. If there is a MIDI keyboard, the notes of a chosen group are read too,
from middle C outwards, up to 200 seconds of them. Other
pitches are made by reading along a cubic curve between the samples.

Whether the computer's sound is off is heard from `pactl subscribe`, and on a Mac from CoreAudio. Without `pactl`, or for an
output of a Mac that can't be muted, it counts as on.

## Groups

`groups` finds files of the same sound by their names each time the library is read, if any file has changed; nothing is
kept in the library file. For 166 000 sounds that takes under a second, off the window's thread.

- **Formats:** paths that are the same without "16 bit", "24-bit stereo" and the like, sounds as long as each other
  (within 0.05 s), and no two with the same bits and channels.
- **Notes:** files in one folder whose names differ only in a note, such as "F#2", and in a number or a code. C3 is note
  60. Numbers before the note have to go up with it, or be the same.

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

The tables are described in `core/src/library/schema.rs`. A guess (`instrument`) and what the user said (`my_instrument`) are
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
| alsa, glib-unix | MIDI keyboards, on Linux | MIT (alsa: or Apache-2.0) |
| coremidi | MIDI keyboards, on a Mac | MIT |
| objc2-core-audio | whether a Mac is muted | MIT, Zlib or Apache-2.0 |
| rubato | another sample rate | MIT |
| zip | packs | MIT |
| flate2, serde_json | projects for the MPC Sample | MIT or Apache-2.0 |
| notify | seeing changes in folders | CC0-1.0 |
| md-5, async-channel, toml, libc, thiserror | fingerprints, threads, settings, errors | MIT or Apache-2.0 |
