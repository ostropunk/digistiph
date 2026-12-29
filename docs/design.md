# What Digistiph does

## The library

You choose the folders that Digistiph looks in, with **Add Folder…**. It reads WAV, AIFF, FLAC, MP3 and Ogg files,
and notices by itself when files come, go or move. You can leave a folder within them out, such as a backup.

Digistiph never moves, changes or deletes your files. Everything you do is kept in a file of its own.

### Packs in zip files

When zip files with sounds come into your folders, Digistiph asks whether to unpack them. It shows how much room they
need and how much is free. Take the tick off a pack that you don't want: Digistiph doesn't ask about it again, even if
you move the zip file. With **Later**, a line above the sounds reminds you. Each pack is unpacked into a folder beside
its zip file.

The folder is named as the pack is inside the zip file. If that says nothing, such as "WAV", or something else has the
name, it is named after the zip file.

**Add Packs from Zip…** unpacks zip files from anywhere into your pack folder. The first time, it asks where that
should be.

Either way, Digistiph leaves out what you don't need:

- what a Mac adds beside the files;
- copies for other samplers, such as Kontakt or Maschine, if the pack has plain WAV files too;
- Apple Loops that the pack also has as WAV files.

A pack that is unpacked already isn't unpacked again. The zip files stay as they are. If you close the window while
packs are being unpacked, those that aren't finished are removed again.

## Listening

A sound plays as soon as you choose it. You can turn that off in the menu. Space plays and stops, and a click in the
sound's shape plays from there. A sound in stereo has two shapes, one for each channel. **Repeat** plays it over and
over.

A click on the loudspeaker mutes Digistiph, and another makes it heard again. The loudspeaker also shows when the
computer's own sound is off; a click then turns that on.

## Two views

The **list** has one line for each sound. The **tiles** (Ctrl+G) show your kits and packs, the sample packs and other
folders, and the sounds with their shapes. Open a folder to see what is in it. The line above shows the way back, and
Backspace goes up one folder. A search shows the sounds it finds, whatever folder they are in below this one.

No tile looks like a folder. A sample pack shows its cover: a JPEG or PNG picture in the folder itself with a word such as
"Cover" or "Artwork" in its name. A folder without one, that has packs with covers in it, shows a collage of up to six of
those. If there are none, it shows the shapes of up to four of its sounds.

## The same sound in several files

Packs often have a file for each note of an instrument, or the same sounds with 16 and with 24 bits, or in mono and in
stereo. Digistiph shows these as one: "Solid Bass · 72 notes", or "Kick 01 · 16 + 24-bit". It finds them by the names of
the files and their folders.

- **In the list** it has an arrow before its name, and beside it what it is, such as "Multisample · 72 notes". Click the
  arrow, or press the right arrow key, to see each file below it. The left arrow key goes back to the name, and closes it.
  Return and a double click open and close it too.
- **In the tiles** it looks like a stack. Open it with Return or a double click to see each file. Backspace goes back.
- **It plays** the note nearest middle C (C3), in the best format there is. That is also the one that goes into a kit or
  pack. Open it to choose another.
- **On a MIDI keyboard** each key plays the nearest note there is, at the key's pitch.
- **Sorting, tags and favourites** go for all of its files.

At least three notes make an instrument. "Kick 01" and "Kick 02" stay apart, for they are often different sounds, and so
do the pads of a drum machine, "A1", "A2" and so on. The button with two sheets (Ctrl+Shift+G) shows every file on its
own.

In a folder with only one of the formats, that is the one that shows.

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

The filters above the sounds narrow down what shows, in both views: instrument, machine, genre, type, tags and format.
Several ticks in one filter widen it: "Kick" and "Snare" shows both. Different filters go together: "Snare" and "TR-909"
shows the snares from the 909. A click in the sidebar chooses only that one. **Show All** takes everything off.

The search looks in the names of files and folders, and finds sounds with all of the words.

## Kits and packs

A **kit** has 16 slots, for the Digitakt's tracks or a bank of pads. A **pack** is a list of any length. Both only point
to your sounds.

**For**, below the slots, says which sampler it is for: the Digitakt II or the MPC Sample. That decides the format of an
export, and whether the sounds can be sent straight to it. A new kit or pack is for the one you chose last.

The **Add** button by the player adds the sound you hear to the open kit or pack. If none is open, it asks which one, or
makes a new one. If you have chosen several sounds, it adds them all.

With a kit open:

| Do this | To |
| --- | --- |
| Return on a sound in the list | put it in the next empty slot |
| Ctrl+Return | put it in the chosen slot, in place of what is there |
| drag a sound to a slot | the same |
| 1234 / QWER / ASDF / ZXCV with a kit open | play slots 1–16, several at once |
| Alt+Up, Alt+Down, or drag | move a sound |
| Delete | take a sound out |

**Make a Kit from Its Folder** makes a kit of the first 16 sounds in the folder of the chosen sound. An instrument with
several notes counts as one.

Ctrl+Z takes back a change to sorting, machines, kits and packs, up to 100 steps.

## Playing from a keyboard

**The computer's keyboard:** with a kit open, its 16 keys play the slots wherever you are in the window, but not while
you type in a field.

**A MIDI keyboard** plays the sound in the player at different pitches: middle C (note 60) plays it as it is, the C above an
octave up. A sound with several notes is played by those. The keyboard button in the player shows when there is a MIDI keyboard. There you choose which keyboards
Digistiph listens to, and whether the keys play the slots of the open kit instead: from note 36, where pads usually
begin, and from middle C.

- Several keys sound at once, and a light touch is softer.
- A sound of up to two seconds plays to its end. A longer one ends when you let the key go, and so does any with
  **Repeat** on.
- Digistiph only listens while its window is in use, and not while it sends to the Digitakt.

## Exporting

**Export…** makes a new folder with a WAV file for each sound: 16 bits and 48 kHz for the Digitakt II, 24 bits and
44.1 kHz for the MPC Sample. Kits are numbered by slot:
`01 Kick.wav`. You choose whether the sounds stay as they are, or become mono or stereo. Digistiph never writes over
anything: if the folder is there, the new one gets a number. It tells you when there are more sounds than the 1016
that a Digitakt II project has room for.

### Kits for the MPC Sample

The MPC Sample loads a kit from a project: a file `Name.xpj`, and beside it a folder `Name_[ProjectData]` with the sounds.
Digistiph makes both, with slot 1 on pad 1 of bank A, and so on. It needs an empty project from an MPC Sample for that,
once:

1. On the MPC Sample, make a new project and save it on the microSD card without any sounds.
2. Choose **SD Card Access** in its Project menu, and connect it to the computer.
3. In Digistiph's **Export…**, press the button at **Empty Project** and choose the project's `.xpj` file.

Digistiph keeps a copy. Do it again if a new version of the MPC Sample's software doesn't take the kits.

Choose the card itself as the folder: kits go into `MPC-Sample/Projects`, and packs into `MPC-Sample/Samples`. Letters
such as "å" become "a" in the names, and other unusual characters `-`. Without the
empty project only a kit's sounds are exported. If you stop, no half project is left.

### From the terminal

`digistiph kits` lists the kits and packs, and `digistiph export NAME FOLDER` exports one of them without a window. It is
exported for its own sampler, or for another with `--for mpc-sample` or `--for digitakt-2`. The channels are those you chose
last in the window. If you stop it with Ctrl+C, the new folder stays with what is in it.

### Exports in the library

An export into a folder of the library is left out of the library, so that its sounds don't show twice. **Folders**
in the menu lists it, and can take it back in.

## Sending to the Digitakt II

**Send to Digitakt II…** (Ctrl+Shift+S) converts the sounds as an export does and sends them by USB into a new folder on
the Digitakt: `Digistiph/Name of the kit`. Nothing on the Digitakt is replaced, moved or deleted: if the folder is
there, the new one gets a number, and Digistiph checks that the new folder is empty before it sends. Names are cut to
32 characters, and characters that the Digitakt lacks become `-`. Digistiph asks first, and reminds you to save your project. The button shows when
the kit or pack is for the Digitakt II and Elektroid is installed. It sends sounds only, not the Digitakt's own kits: you choose the sounds on its tracks.

## Backups

Digistiph backs up its library once a day when something has changed. `digistiph backups` lists the backups, and
`digistiph restore NAME` goes back to one. If the library is ever damaged, Digistiph offers to go back by itself.

## What it doesn't do

It doesn't trim sounds, level their volume, find their tempo or key, make slice chains, or make the Digitakt's own kits.
