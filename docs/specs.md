# How Digistiph is built

This page is for those who want to change Digistiph or know how it works inside. What it does and how to use it is in
[design.md](design.md).

Digistiph is written in Rust (edition 2024). It began with code from Apertiph, a picture viewer by the same author.
What the two still have in common is in a package of its own, [tiph](https://github.com/ostropunk/tiph).

## The code

There are two packages: the core, which does the work, and the window. The core doesn't depend on GTK, the library
that draws the window, so that the commands work without a screen.

- **`digistiph-core`**, in `core/`: the library (`library`, `scanner`, `classify`), sound (`audio`, `player`), what is
  shown and in what order (`browse`, `groups`, `covers`, `names`), packs in zip files (`zips`), the kits in them
  (`ready_kits`), exports (`samplers`,
  `export`), the settings and texts (`settings`, `lang`), and the terminal's commands (`commands`). `threads` and
  `format` are help for the others: work on several threads, and how numbers are written. The core uses
  GLib and GIO for the system's folders, dates and the room on a disk.
- **`digistiph`**, in `src/`: the window (`window`, `list`, `grid`, `sidebar`, `filterbar`, `panel`, `playbar`,
  `dialogs`), the pictures on the tiles (`shapes`), the shortcuts (`keys`), MIDI keyboards (`midi`), and whether the
  computer is muted (`system_sound`). Parts of `window` are in the folder `window/`: `keyboard` (what the keys play),
  `kits`, `places` (folders and groups) and `work` (unpacking, exporting and sending).
  The view with tiles is called the grid in the code. The list and the grid share `items`
  (the rows, which of them are chosen, dragging), the sidebar and the filters share `rows`, and all share `ui`.

- **`tiph`**, at GitHub: opening the library file and bringing its tables up to date, its backups, the thread that
  writes to it, looking up texts, safe writing of files, the settings file, and watching folders. `core/src/lib.rs`
  tells it which program this is (`APP`), and `core/src/library/schema.rs` what the tables are (`TABLES`). A fault in
  one of these parts is mended in `tiph`. Then `Cargo.toml` gets its new version number.

The names in the code follow [names.md](names.md). `cargo test` tests the core and the window; `tiph` has tests of its
own. Test helpers that both use are in the core's `testutil.rs`, behind its feature `testing`, which only the window's
tests turn on.

### Linux and Mac

Where Linux and the Mac need different code, there is one file for what they have in common, and beside it one for
each system. The common file says at its top what a system's file has to have.

| Common file | Linux | Mac |
| --- | --- | --- |
| `src/midi.rs` | `midi/linux.rs`: ALSA's sequencer | `midi/mac.rs`: CoreMIDI |
| `src/system_sound.rs` | `system_sound/linux.rs`: `pactl` | `system_sound/mac.rs`: CoreAudio |

`tiph` does the same for files. Three other places ask which system it is: `src/keys.rs`, for the main key of the shortcuts (`keys::MAIN_MODIFIER`:
Ctrl, or Cmd on a Mac), `src/window/updates.rs`, and `src/main.rs`, which uses `src/mac_app.rs` only on a Mac. A program that is started from
the Finder isn't told the language or where other programs are; `mac_app.rs` finds that out.

On a Mac, GTK draws without the graphics chip (`GSK_RENDERER=cairo`). With the chip, the window is black on GitHub's
Macs, for GTK's own example programs too. To try the chip on another Mac, set `GSK_RENDERER=gl`.

Letters are measured and drawn with FreeType (`PANGOCAIRO_BACKEND=fc`), because the tops of some are cut off with the
Mac's own way. `packaging/mac/fonts.conf` says where the fonts are and which one to use: Helvetica Neue. The first start is
slower, since it looks through all fonts once.

`packaging/mac/app.sh` makes the Mac app, with GTK and everything else that it needs inside.
`.github/workflows/mac.yml` runs the tests on a Mac at GitHub, makes the app and starts it. That happens at each push,
unless only documents or the Arch package changed.

### The icon

The drawing is `data/icons/io.github.ostropunk.Digistiph.svg`, made for Digistiph and under the same licence. The Arch
package installs it as it is. The Mac app has it as `packaging/mac/Digistiph.icns`, which `packaging/mac/make-icon.py`
makes from the drawing; run that when the drawing has changed.

### New versions

`src/window/updates.rs` shows the question, the switch and the banner, and `tiph::updates` asks GitHub, with `curl`. A
version at GitHub counts if its tag is like `v0.2.0` and it has a file whose name ends with `-mac-arm64.zip`. Only those
who run a test version, such as `0.2.0-test.1`, are told about test versions: those with such a number, and those marked
as a pre-release at GitHub. So the version in `Cargo.toml` has to be
raised for each version that is published.

To try this on Linux, start a development build with `DIGISTIPH_TRY_UPDATES=1`.

## Threads

- The **window** holds every sound in memory, and filters and sorts there. It never writes to the library itself.
- The **writer** makes the user's changes to the library, one at a time. After each, the window reads the library anew
  on another thread.
- The **scanner** watches the folders and has its own connection to the library. It reads new files on up to eight
  threads. It also writes which folders are in the library or left out.
- The **player** has one thread that reads the sound to listen to, and one that reads what the keys play. The sound
  card's own thread mixes what is heard.
- The **shapes** on the tiles are read on two threads: the latest asked for first, and only for tiles on the screen.
- The **covers** are read on two other threads. Digistiph keeps up to 500 of them, at most 240 pixels wide and high.
  When it looks for the covers of packs in a folder, it looks in at most 2000 folders and four levels down.

A change can be undone because the library writes down the opposite of each step while the change is made: SQL that
puts the row back (`undo.rs`). Undoing runs those lines, the last first.

## Playing

The sounds that keys play are mixed from memory. Digistiph keeps three parts of up to 160 MB each: the sounds of the
open kit, the notes of the chosen group, and other sounds that played last. The notes of a group are read only if
there is a MIDI keyboard: from middle C outwards, up to 200 seconds of them. Other pitches are made by reading faster
or slower, along a cubic curve between the samples.

MIDI is heard on the window's thread. Digistiph is connected to a keyboard only while the window is active and nothing
is being sent. A program such as Elektroid needs the Digitakt's port alone, and would get "device busy" otherwise.

Whether the computer's sound is off comes from `pactl subscribe` on Linux, and from CoreAudio on a Mac. Without
`pactl`, or for an output of a Mac that can't be muted, the sound counts as on.

## Samplers

Each sampler or format has a file of its own in `core/src/samplers/`, such as `digitakt_2.rs`. The rest of the code
names no sampler; it asks a `Sampler` for what it needs. To add one:

1. Write a file with its `SamplerModel`. It must have a `saved_name`, such as "mpc-sample", a name to show, and the format of
   its WAV files. That is enough for exports. The `saved_name` is kept in the library, so it can never be changed.
2. Add what else the sampler can do, if anything: how many sounds it has room for, which characters it can show in
   names, how its card is recognised, a file that is written beside a kit's sounds (`kit_file`), how a kit becomes a project
   (`ProjectTemplate` and `ProjectBuilder`), and how
   sounds are sent to it (`SamplerConnection`).
3. Put it in `SAMPLER_MODELS` in `core/src/samplers.rs`, and its texts under a heading of its own in each language file.

Samplers are built into the program: a new one comes with a new version of Digistiph, not as a file to install. In the
library, the `saved_name` is in the column `sampler` of the table `collections`, since version 3 of the tables. If this
Digistiph doesn't know a `saved_name` there, it uses the first sampler in `SAMPLER_MODELS`.

**Digitakt II.** Sounds are sent with `elektroid-cli` from Elektroid (tested with 3.4, GPL-3.0). It runs as a program
of its own and is not part of Digistiph. The sounds are sent one at a time. Each is first converted into a hidden
folder in `~/.cache/digistiph`, and removed from there when it has been sent.

**MPC Sample.** A project is a file packed with gzip: five lines of text, then JSON. Digistiph changes the user's own
empty project. It adds the sounds to the lists `samples`, and puts each on the first layer of its pad, up to its last
sample frame. Everything else stays as it was, to the digit, for the MPC Sample treats `1.0` and `1` as different. How
the files are built was learnt from [mpcsample](https://github.com/WorldLinkStudio/mpcsample) (GPL-3.0); none of its
code or data is here.

**Polyend Tracker.** An instrument (`.pti`) is a header of 392 bytes and then the sound, with 16 bits at 44.1 kHz. In
stereo, the whole left side comes before the whole right side. The header ends with a CRC-32 of the rest of it. A kit
is one instrument in the play mode Beat Slice, with a slice for each slot up to the last one in use. Slices begin at
65 535ths of the whole length, so there is a little silence before each sound for the rounding. An empty slot is
10 ms of silence. An instrument with more than 60 MB of sound isn't made: the Mini and the Tracker+ have memory for that
much, and the first Tracker for 11 MB. The format was learnt from the source code of
[Tracker Community Edition](https://github.com/polyend/tracker-ce) and from
[pti-file-format](https://github.com/jaap3/pti-file-format) (Unlicense), and compared with instruments from a Tracker
Mini. No code or data from them is here. Polyend's own firmware and the Community Edition use the same version of the
format, 9. An exported kit passes the Community Edition's own check of instrument files. None has been loaded on a
Tracker yet.

**MPC.** A program (`.xpm`) is XML with 128 pads. The sound of slot 1 is on the first pad, which plays note 36. It has been
read back by Digistiph only, not by an MPC.

**Memory cards.** To send to a Polyend Tracker or an MPC Sample, Digistiph writes to its card as to any disk (`cards.rs`).
It looks for the card in the system's list of mounted disks (`/proc/self/mounts`, or `/Volumes` on a Mac). On Linux, only
disks with FAT or exFAT count. A Tracker's card has the folders `Instruments`, `Projects`, `Samples` and `Workspace`, and
an MPC Sample's has `MPC-Sample`. Digistiph says that the sounds are sent once the system has confirmed that they are
really on the card (`fsync`).

**SFZ.** Text with a `<region>` for each sound, from key 36 up. An exported kit has been played with sfizz.

## Groups

A group is several files of the same sound. `groups` finds them by their names when the library is read, if any file
has changed. Finding the groups among 166 000 sounds takes less than a second, on another thread than the window's.
Groups aren't kept in the library file.

- **Formats:** paths that are the same without "16 bit", "24-bit stereo" and the like, sounds as long as each other
  (within 0.05 s), and no two with the same bits and channels.
- **Notes:** at least three files in one folder whose names differ only in a note, such as "F#2", and perhaps in a
  number or a code that a sampling program added, such as "X7QK". C3 is note 60. Numbers before the note have to go up
  with it, or all be the same.

## Zip files

A scan also lists the zip files in the folders (table `zips`) and looks into the new ones. It reads only the list of
files at the end of each. A zip file without that list, such as one that is still being copied, is looked at again by
the next scan. Digistiph asks about new packs once the folders have been quiet for a moment, so that it doesn't ask in
the middle of a large copy.

A pack counts as unpacked if its first sound is where it would go, with the right size. What the user said about a zip
file is kept with the file's size and date, so Digistiph knows the file if it is moved. It is kept for 30 days after
the file is gone.

Three packs are unpacked at a time. Room on the disk is reserved for each before it begins, with 100 MB to spare. Each
is unpacked into a hidden folder, which gets its real name when all is there. If Digistiph is stopped in the middle, a
scan removes the hidden folder after a day.

The pack's cover is unpacked too, if there is one of at most 50 MB. A picture that belongs to only some of the pack's
sounds isn't taken. If the picture is damaged, the sounds are unpacked without it.

## Ready-made kits

What `ready_kits` reads from the kits in packs, as found by looking at such files:

| Format | Built as | A pad's place | Its sound |
| --- | --- | --- | --- |
| SFZ (`.sfz`) | text, a `<region>` for each sound | `key`, or `lokey` and `hikey` | `sample`, a path from the SFZ file |
| Ableton drum rack (`.adg`) | XML packed with gzip, a `DrumBranchPreset` for each pad | 128 minus `ReceivingNote` | `FileRef` in the first `SampleRef` |
| MPC program (`.xpm`) | XML, an `Instrument` for each pad | its `number`, 16 to a bank | the first `SampleName`, without folder or ending |

A file counts as a kit if it has more than one sound, and either its name has the word "kit" or its sounds are of at
least three instruments. The other SFZ files are instruments.

If a kit is there in several formats, it is given once. Two files of the same format are different kits, unless they have
the same files in the same slots. A file of another format is a copy of an earlier kit if the names of its sounds are
the same. If they are the same as in several kits, the name of the kit has to be the same too.

The sounds are looked for by name among the pack's own. If several have the name, the one whose nearest folders are most
like those in the kit is taken, and of equally good ones the one in the fewest folders. An MPC program doesn't say where
its sounds are; the MPC looks in the program's own folder, and so does Digistiph first.

A scan counts the kits in each new zip file (`ready_kits` in the table `zips`, since version 4 of the tables), so that the
window knows which packs have any. The kits themselves are read when the user asks for them.

A small zip file can unpack to something huge. So there are limits for how much is read of each file and each pack, and
for how many pads and XML elements a file has. Only one large file is read at a time.

Not read: MPC1000 programs (`.pgm`), whose sounds have shortened names that the pack's WAV files don't have, and the
closed formats of Kontakt, Battery, Maschine, Logic, Reason and FL Studio.

## Where things are

| What | Where |
| --- | --- |
| Library (SQLite) | `~/.local/share/digistiph/library.db` |
| Backups of the library | the folder `backups` beside it |
| The user's empty project for the MPC Sample | `empty-mpc-sample.xpj` beside it |
| The user's own language files | the folder `languages` beside it |
| Settings | `~/.config/digistiph/settings.toml` |
| Sounds on their way to the Digitakt II | `~/.cache/digistiph` |
| When GitHub was last asked for new versions, and its answer | `~/.cache/digistiph/updates.toml` |

Kept backups: the latest seven of the daily ones, and before those the last one of each of six months. Of the backups
made before an upgrade at least three are kept, and as many of those made before going back to another backup.

The tables are described in `core/src/library/schema.rs`. What Digistiph guesses (`instrument`) and what the user said
(`my_instrument`) are kept apart, so a scan can't touch a correction.

A file that was moved is known by its fingerprint, made from its size and first bytes, and keeps everything. A file
that is gone is forgotten after 30 days, unless the user has sorted, tagged or marked it, or it is in a kit or pack.

## Limits

- Of a sound longer than 10 minutes, Digistiph plays the first 10 minutes. It can't be exported or sent.
- Zip files are not trusted. Digistiph skips links and paths that lead out of the pack's folder, and unpacks no more
  of a file than the zip file says it has.
- A picture with more than 100 million pixels isn't read as a cover. A small file can hold such a picture, and reading
  it would take all memory.

## Speed

Three tests run only when you ask for them, for they take time or need real packs.

`cargo test --release speed -- --ignored --nocapture` makes a library of 180 000 sounds and says how long each step
takes. It fails if a step after the first scan is too slow. On an SSD:

| Step | Time |
| --- | --- |
| first scan | 5.3 s |
| scan again | 0.6 s |
| reading the library | 0.3 s |
| search | 19 ms |
| sorting | 130 ms |
| tiles | 30 ms |

`DIGISTIPH_ZIPS=folder cargo test --release real_zips -- --ignored --nocapture` looks into the zip files in that
folder and below, without unpacking them. 93 zip files with 160 000 sounds take 2.7 s.

`DIGISTIPH_ZIPS=folder cargo test --release real_packs -- --ignored --nocapture` unpacks the zip files in that folder
into a folder `Packs` there, and lists how each sound was sorted. Use copies in a folder of their own.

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
| roxmltree | ready-made kits for Ableton and the MPC | MIT or Apache-2.0 |
| image | covers in formats that the system's own library (gdk-pixbuf) can't read | MIT or Apache-2.0 |
| flate2, serde_json | projects for the MPC Sample, ready-made kits, check sums for the Tracker | MIT or Apache-2.0 |
| glib, gio | the system's folders, dates, room on a disk | MIT (the C libraries: LGPL) |
| tiph | what Digistiph shares with Apertiph | MIT |
| notify (through tiph) | seeing changes in folders | CC0-1.0 |
| md-5 | knowing files that were moved | MIT or Apache-2.0 |
| async-channel | messages between threads | MIT or Apache-2.0 |
| toml | settings and language files | MIT or Apache-2.0 |
| libc | stopping Elektroid | MIT or Apache-2.0 |
| thiserror | error messages | MIT or Apache-2.0 |
