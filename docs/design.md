# What Digistiph does

This page says what Digistiph does and how to use it. How it is built is in [specs.md](specs.md).

**Keyboard Shortcuts** in the menu lists all shortcuts. On a Mac, press Cmd where this page says Ctrl. Two are the same
on a Mac: Ctrl+M, for a new machine, and Ctrl+C in the terminal.

## The library

The library is all that Digistiph knows about your sounds. You choose the folders that it looks in: press the **+**
button at the top left and choose **Add Folder…**. Digistiph reads WAV, AIFF, FLAC, MP3 and Ogg files, and notices by
itself when files are added, removed or moved.

You can leave out a folder inside one of those, such as a backup. Right-click a sound in it and choose **Leave Its
Folder Out**. **Folders…** in the menu lists the folders you have left out, and can take them back in.

Digistiph never moves, changes or deletes your sound files. Your sorting, tags, kits and packs are kept in a file of
Digistiph's own.

### Packs in zip files

Sample packs often come as zip files. When there are new ones with sounds in your folders, Digistiph asks whether to
unpack them, and shows how much room they need and how much is free.

- **Unpack** unpacks the packs that are ticked, each into a folder beside its zip file.
- Untick a pack that you don't want. Digistiph doesn't ask about it again, even if you move the zip file.
- **Later** unpacks nothing now. A line above the sounds reminds you.

To unpack zip files from somewhere else, press **+** and choose **Add Packs from Zip…**. These packs go into your pack
folder. The first time, Digistiph asks where that should be.

Digistiph unpacks the sounds and the pack's cover. Other pictures, manuals and presets stay in the zip file. The cover
is a picture with a word such as "Cover" or "Artwork" in its name, or with the same name as the pack. It is saved as
"Cover" in the pack's folder, so the tiles show it. Digistiph also leaves out sounds that you would get twice:

- copies for a certain sampler or program, such as Kontakt or Maschine, if the pack has other sounds too;
- Apple Loops that the pack also has as WAV files.

The new folder gets the name that the pack has inside the zip file. If that name says nothing, such as "WAV", or is
taken, the folder is named after the zip file.

Digistiph doesn't unpack a pack that is unpacked already, and it never changes the zip files. If you close the window
while packs are being unpacked, the unfinished ones are removed again.

### Kits that come with a pack

Many sample packs have kits for other samplers and programs. Right-click a pack, or a sound in it, and choose **Kits in
This Pack…**. Tick the kits that you want, and Digistiph makes them. The line is in the menu only if the pack has kits
that Digistiph can read, and its zip file is still in one of your folders.

Digistiph can read kits for SFZ, Ableton Live and the newer MPCs, if they have at most 16 pads. An MPC program with more
gives one kit for each bank. Digistiph takes only which sound each pad has. Volume, pitch and effects aren't taken. If a
pad has several sounds, it gets the one for the hardest hits, or else the first.

## Listening

A sound plays as soon as you choose it. To turn that off, open the menu and untick **Play a Sound as Soon as It Is
Chosen**.

The player is at the bottom of the window. It shows the sound's shape, its waveform: one for mono, and two for stereo,
left above right. Click in the shape to play from there. Space plays and stops. **Repeat** plays the sound over and
over.

Click the loudspeaker to mute Digistiph, and again to hear it. The loudspeaker also shows when the computer's own
sound is off. A click then turns the computer's sound on.

## List and tiles

You can see your sounds in two ways. Ctrl+G, or the button with squares at the top, changes between them.

- The **list** has one line for each sound. Click the heading of a column to sort by it.
- The **tiles** show your kits and packs first, then your folders, and then the sounds in the folder you are in.

Open a folder with Return or a double click. The line above the tiles shows which folder you are in; click a name in
it to go back there. Backspace goes up one folder. A search shows the sounds it finds in this folder and all folders
below it.

A folder shows its cover, if it has one: a picture in the folder itself with a word such as "Cover" or "Artwork" in its
name. It can be a JPEG, PNG, WebP, GIF, BMP or TIFF file. A folder without a cover shows up to six covers of the packs in it. If there are none, it shows
the shapes of up to four of its sounds.

## The same sound in several files

Packs often have one file for each note of an instrument, or the same sound with 16 and with 24 bits. Digistiph shows
such files as one sound, for example "Solid Bass · 72 notes" or "Kick 01 · 16 + 24-bit". This is called a group.

- **In the list** a group has an arrow before its name, and beside the name it says what the group is, such as
  "Multisample · 72 notes". Click the arrow to see the files, and again to hide them. The right and left arrow keys,
  Return and a double click do that too.
- **In the tiles** a group looks like a stack. Open it with Return or a double click to see the files. Backspace goes
  back.
- **When you play a group**, you hear the note nearest middle C (C3), in the best format there is. The same file goes
  into a kit or pack. To use another file, open the group and choose it.
- **On a MIDI keyboard** each key plays the nearest note in the group, at the key's pitch.
- **When you sort or tag a group**, or make it a favourite, that goes for all its files.

To see every file by itself, press Ctrl+Shift+G, or the button with two sheets at the top.

Digistiph finds groups by the names of files and folders:

- A multisample, the notes of one instrument, has at least three notes. "Kick 01" and "Kick 02" stay apart, for they
  are often different sounds. So do the pads of a drum machine, "A1", "A2" and so on.
- Copies in other formats are found if the names say how many bits they have, such as "24-bit" or "16-bit mono", or if
  only the ending of the file's name differs. They also have to be equally long.

## Sorting

Each sound has an **instrument**, a **genre** and a **type** (One-Shot, Loop or Texture). Digistiph guesses them from
the names of the file and its folders, and from the length of the sound. It knows words such as "Snare", and the short
forms that drum machines use, such as `BD` for a kick and `CH` for a hi-hat. If it can't tell, the sound is
**Unsorted**.

To correct one or more sounds, choose them and press Ctrl+E, or right-click them and choose **Sort…**. Your correction
stays when Digistiph looks through the folders again. To undo it later, choose **As Digistiph Guesses**. You can also
write a genre of your own. Digistiph then looks for that genre in the names of all sounds.

You add tags in the same place. Ctrl+D makes a sound a favourite.

### Machines

A machine is a drum machine or synth that sounds were recorded from. Digistiph has none from the start: you add those
you want.

1. Press **New Machine…** in the sidebar, or Ctrl+M.
2. Write its name, such as "TR-909". You can add other spellings, such as "909".
3. Digistiph shows the folders with sounds that have the name in their file or folder name. Switch off the folders
   whose sounds aren't from the machine.

New sounds with the name are added by themselves. For sounds without the name, choose them, open **Sort…** and switch
the machine on.

### Finding

Write in the search field at the top (Ctrl+F) to find sounds by the names of their files and folders. Digistiph shows
the sounds that have all the words.

The filters above the sounds show only some of them: by instrument, machine, genre, type, tags or format.

- Tick several in one filter to see them all: "Kick" and "Snare" shows kicks and snares.
- Use several filters to see what fits them all: "Snare" and "TR-909" shows the snares from the TR-909.
- A click in the sidebar chooses one instrument, machine, genre, type or tag, in place of others of its sort.

**Show All** takes away the search and all filters.

## Kits and packs

A **kit** has 16 slots, one for each of the Digitakt's tracks or of the pads in a bank. A **pack** is a list of sounds
of any length that you make yourself, not a sample pack from a shop. Kits and packs have no copies of your sounds, only
a note of where they are.

Make one with **New Kit…** or **New Pack…** under the **+** button. It opens at the right side of the window. **For**,
below the sounds, says which sampler or format it is for (see "Exporting"). That decides the format of an
export, and whether Digistiph can send the sounds to the sampler. A new kit or pack is for the sampler that you chose
last.

To add sounds, choose one or more and press **Add** in the player. If no kit or pack is open, Digistiph asks which one
to use, or makes a new one.

With a kit open:

| Do this | To |
| --- | --- |
| Return on a sound | put it in the chosen slot, or in the next empty one if that is taken |
| Ctrl+Return on a sound, or drag it to a slot | put it in that slot, in place of what is there |
| the keys 1234, QWER, ASDF and ZXCV | play slots 1–16, several at once if you like |
| Alt+Up or Alt+Down on a slot, or drag it to another | let the two slots change places |
| Delete on a slot | take the sound out |

In an open pack, Return adds the sound at the end. A pack has each sound only once. Return on a group opens the group
instead: to add it, press **Add** or drag it.

To make a kit of a whole folder, right-click a sound in it and choose **Make a Kit from Its Folder**. The kit gets the
first 16 sounds. A group counts as one.

Ctrl+Z undoes your changes to sorting, tags, favourites, machines, kits and packs, up to 100 steps back. When you
close the window, the steps are forgotten.

## Playing from a keyboard

**The computer's keyboard:** with a kit open, 16 keys play its slots: 1234, QWER, ASDF and ZXCV. That works everywhere
in the window, except while you type in a field.

**A MIDI keyboard** plays the sound in the player at different pitches. Middle C (note 60) plays the sound as it is,
and the C above it plays it an octave higher. If you have chosen a group with several notes, each key plays the
nearest of them.

- You can play up to 32 keys at once. A light touch gives a softer sound.
- A sound of up to two seconds plays to its end. A longer sound stops when you let go of the key. With **Repeat** on,
  every sound stops when you let go.

When a MIDI keyboard is connected, a button with a keyboard shows in the player. There you choose:

- which keyboards Digistiph listens to;
- whether the keys play the sound in the player or the slots of the open kit. The slots begin at note 36, where pads
  usually begin, and also at middle C.

Digistiph listens to the MIDI keyboard only while you use its window, and not while it sends to the Digitakt.

## Exporting

Open a kit or pack and press **Export…** (Ctrl+Shift+E). Choose a folder, and whether the sounds stay as they are or
become mono or stereo.

Digistiph makes a new folder there, with the name of the kit or pack and a WAV file for each sound:

| For | Format |
| --- | --- |
| Digitakt II | 16 bits, 48 kHz |
| MPC Sample | 24 bits, 44.1 kHz |
| MPC One, Live, X, Key | 24 bits, 44.1 kHz |
| Polyend Tracker | 16 bits, 44.1 kHz |
| SFZ | 24 bits, 44.1 kHz |

The files are numbered in order, such as `01 Kick.wav`. In a kit, the number is the slot.

Digistiph never writes over anything. If there is a folder with the name already, the new one gets a number after its
name. A project on the Digitakt II has room for 1016 sounds. If you export more, Digistiph tells you.

If you export to a folder in the library, Digistiph leaves the new folder out of the library, so that the sounds don't
show twice. **Folders…** in the menu lists it, and can take it back in.

### Kits as one file to load

For some samplers, a kit also gets a file that loads all of it at once. It is in the kit's folder, beside the sounds. If
you stop the export, there is no such file.

| For | File | Slot 1 is |
| --- | --- | --- |
| MPC One, Live, X, Key | `Name.xpm`, a drum program | the first pad, A01 |
| Polyend Tracker | `Name.pti`, an instrument | the first slice |
| SFZ | `Name.sfz`, for samplers and players that read SFZ | the key C1 (note 36, which some programs call C2) |

Keep the MPC's and SFZ's files in the same folder as the sounds. The Tracker's has the sounds inside it, so it can be
moved alone. The files for the MPC and the Tracker haven't been tried on real ones yet.

**On a Tracker:** choose the memory card itself as the folder, and Digistiph puts the kit in `Samples`. Load the `.pti`
file as an instrument. It is in the play mode Beat Slice, where each note plays one sound. An empty slot between two
sounds is a silent slice, so the numbers stay the same as in Digistiph. The same file is for the first Tracker, the
Mini and the Tracker+, with Polyend's own firmware or the Community Edition.

If any sound in the kit is stereo, the whole instrument is. The first Tracker plays stereo only with the Community
Edition 1.1 or later. For its own firmware, choose Mono when you export. A kit can have about 60 MB of sound (6 minutes
in stereo) on the Mini and the Tracker+, and 11 MB (2 minutes in mono) on the first Tracker. If it has more than 60 MB,
Digistiph exports only the sounds.

### Kits for the MPC Sample

The MPC Sample loads a kit as a project. Digistiph makes the project for you, with slot 1 on pad 1 of bank A, slot 2
on pad 2, and so on. For that it needs an empty project from an MPC Sample. You do this only once:

1. On the MPC Sample, make a new project and save it on the microSD card, without any sounds.
2. Choose **SD Card Access** in the MPC Sample's Project menu, and connect it to the computer.
3. In Digistiph, open a kit that is for the MPC Sample and press **Export…**.
4. Press **Empty Project** and choose the project's `.xpj` file.

Digistiph keeps a copy of it. If a kit doesn't load after you have updated the MPC Sample's software, do the steps
again.

When you export, choose the card itself as the folder. Digistiph then puts kits in `MPC-Sample/Projects` and packs in
`MPC-Sample/Samples`, where the MPC Sample finds them. A project is a file, `Name.xpj`, and a folder beside it,
`Name_[ProjectData]`. Keep the two together if you move them.

- Without the empty project, Digistiph exports only the sounds of the kit.
- In names, letters such as "å" become "a". Other characters that the MPC Sample may not show become `-`.
- If you stop an export with **Stop** in the window, nothing of the project is left.

## Sending to the Digitakt II

Digistiph can send a kit or pack to the Digitakt II by USB. It uses the program Elektroid for that, which you install
yourself ([README](../README.md#send-to-the-digitakt-ii)).

1. Save your project on the Digitakt.
2. Open a kit or pack that is for the Digitakt II, and press **Send to Digitakt II…** (Ctrl+Shift+S). The button is
   there only if Elektroid is installed.
3. Choose whether the sounds stay as they are or become mono or stereo, and press **Send**.
4. On the Digitakt, choose the sounds on its tracks. You find them in the folder `Digistiph/Name of the kit`.

Digistiph sends only sounds, not the Digitakt's own kits.

Nothing on the Digitakt is replaced, moved or deleted. If there is a folder with the name already, the new one gets a
number, and Digistiph checks that the new folder is empty before it sends. Names are cut to 32 characters, and
characters that the Digitakt lacks become `-`.

## Sending to a Polyend Tracker

Digistiph can put a kit or pack straight on a Tracker's memory card. No other program is needed.

1. Save your project on the Tracker, and turn on its USB storage while it is connected to the computer. Or put its card in
   the computer's card reader. The first Tracker has USB storage only with the Community Edition 1.1 or later.
2. Wait until the computer shows the card as a disk. (Some systems do that only when you open it in the file manager.)
3. Open a kit or pack that is for the Polyend Tracker, and press **Send to Polyend Tracker…** (Ctrl+Shift+S).
4. Choose whether the sounds stay as they are or become mono or stereo, and press **Send**.
5. Eject the card on the computer, and turn off the USB storage.
6. On the Tracker, load the sounds from the folder `Samples/Name of the kit`. A kit also has an instrument there, with all
   its sounds: `Name.pti` (see "Kits as one file to load").

Nothing on the card is replaced, moved or deleted. If there is a folder with the name already, the new one gets a number.
This has been tried with a card made for tests, but not with a real Tracker yet.

## Sending to an MPC Sample

Digistiph can put a kit or pack straight on the MPC Sample's memory card. No other program is needed.

1. Save your project on the MPC Sample, choose **SD Card Access** in its Project menu, and connect it to the computer. Or
   put its card in the computer's card reader.
2. Wait until the computer shows the card as a disk. (Some systems do that only when you open it in the file manager.)
3. Open a kit or pack that is for the MPC Sample, and press **Send to MPC Sample…** (Ctrl+Shift+S).
4. For a kit, press **Empty Project** the first time, and choose your empty project (see "Kits for the MPC Sample").
   Without it, only the sounds are sent.
5. Press **Send**.
6. Eject the card on the computer, and leave SD Card Access.
7. On the MPC Sample, load the project with the kit's name. The sounds of a pack are in `Samples`, in a folder with its
   name.

Nothing on the card is replaced, moved or deleted. This has been tried with a card made for tests, but not with a real
MPC Sample yet.

## Backups

Digistiph makes a backup of its library once a day, if something has changed. It doesn't back up your sound files. If
the library is damaged, Digistiph asks whether to go back to the newest good backup.

You can also go back to a backup yourself, from the terminal:

1. `digistiph backups` lists the backups, each line beginning with its name.
2. `digistiph restore NAME` goes back to that one, and `digistiph restore latest` to the newest. The library that you
   had is kept as a backup too.

## New versions

The Mac app can tell you when there is a newer Digistiph. It asks for your permission once, when you have added sounds.
If you agree, it asks GitHub once a day. A line above the sounds then says which version is out, and **Download Page**
opens the page where you can get it. Digistiph doesn't download or install anything by itself.

Nothing about you or your sounds is sent. Like every website, GitHub sees which internet address the question comes
from. To turn this on or off, choose **Look for New Versions** in the menu.

On Linux, Digistiph doesn't do this: there, your package manager keeps it up to date.

## From the terminal

You can list and export kits and packs without opening the window:

- `digistiph kits` lists them.
- `digistiph export NAME FOLDER` exports one of them into a new folder in FOLDER.

If a name has spaces, put it in quotes: `digistiph export "My Kit" ~/Music`. The export is for the kit's own sampler.
For another one, add `--for` and one of `digitakt-2`, `mpc-sample`, `mpc`, `polyend-tracker` and `sfz`. The sounds become
mono or stereo, or stay as they are, as you chose last in the window. If you stop the export with Ctrl+C, the new folder stays, with the files that
were done. The MPC Sample can't load a kit from such a folder as a project.

The ready-made kits in a pack (see "Kits that come with a pack") can be made from the terminal too:

- `digistiph ready-kits PACK.zip` lists the kits in a pack, and says how many of their sounds are in your library.
- `digistiph ready-kits PACK.zip --make NAME` makes one of them. Unpack the pack with Digistiph first.

On a Mac, the command is inside the app. If the app is in Applications, write
`/Applications/Digistiph.app/Contents/MacOS/digistiph` in place of `digistiph`.

## What it doesn't do

Digistiph doesn't trim sounds, make them equally loud, or find their tempo or key. It doesn't make slice chains (many
sounds in one file, for a sampler to cut apart) other than kits for the Polyend Tracker, or the Digitakt's own kits.
