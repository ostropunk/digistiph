# What Digistiph does

## The library

You choose the folders that Digistiph looks in, with **Add Folder…**. It reads WAV, AIFF, FLAC, MP3 and Ogg files,
and notices by itself when files come, go or move. You can leave a folder within them out, such as a backup.

Digistiph never moves, changes or deletes your files. Everything you do is kept in a file of its own.

### Packs in zip files

**Add Packs from Zip…** unpacks one or many zip files into your pack folder, one folder for each pack. The first
time, it asks where the pack folder should be. It leaves out what you don't need:

- what a Mac adds beside the files;
- copies for other samplers, such as Kontakt or Maschine, if the pack has plain WAV files too;
- Apple Loops that the pack also has as WAV files.

A pack whose folder is there already isn't unpacked again. The zip files stay as they are.

## Listening

A sound plays as soon as you choose it. You can turn that off in the menu. Space plays and stops, and a click in the
sound's shape plays from there. **Repeat** plays it over and over.

## Sorting

Each sound has an **instrument**, a **genre** and a **type** (one-shot, loop or texture). Digistiph guesses them from
the names of the file and its folders, and from its length. It knows words such as "Snare" and drum machine codes such
as `BD` and `CH`. Where the names don't say, the sound is **Unsorted**.

Correct one sound or many at once with **Sort…** (Ctrl+E). A correction stays, whatever a later scan finds.
**As Digistiph Guesses** takes it away. You can write a genre of your own; it is then found in other names too.

You can also mark favourites and add tags.

### Machines

No machines are built in. When you add one, such as "TR-909", Digistiph shows the sounds with that name in their file
or folder name, by folder, and you switch off those that aren't from it. You can add other spellings, such as "909". New
sounds with the name are added later by themselves. You can also set the machine by hand on chosen sounds.

### Finding

What you choose in the sidebar goes together: "Snare" and "TR-909" shows the snares from the 909. The search looks in
the names of files and folders, and finds sounds with all of the words.

## Kits and packs

A **kit** has 16 slots, as on the Digitakt. A **pack** is a list of any length. Both only point to your sounds.

With a kit open:

| Do this | To |
| --- | --- |
| Return on a sound in the list | put it in the next empty slot |
| Ctrl+Return | put it in the chosen slot, in place of what is there |
| drag a sound to a slot | the same |
| 1234 / QWER / ASDF / ZXCV in the kit | play slots 1–16 |
| Alt+Up, Alt+Down, or drag | move a sound |
| Delete | take a sound out |

**Make a Kit from Its Folder** makes a kit of the first 16 sounds in the folder of the chosen sound.

Ctrl+Z takes back a change to sorting, machines, kits and packs, up to 100 steps.

## Exporting

**Export…** makes a new folder with a WAV file for each sound, 16 bits and 48 kHz. Kits are numbered by slot:
`01 Kick.wav`. You choose whether the sounds stay as they are, or become mono or stereo. Digistiph never writes over
anything: if the folder is there, the new one gets a number. It tells you when there are more sounds than the 1016
that a Digitakt II project has room for.

## Backups

Digistiph backs up its library once a day when something has changed. `digistiph backups` lists the backups, and
`digistiph restore NAME` goes back to one. If the library is ever damaged, Digistiph offers to go back by itself.

## What it doesn't do

It doesn't trim sounds, level their volume, find their tempo or key, make slice chains, or send anything to the Digitakt.
