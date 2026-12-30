# Digistiph

<img src="data/icons/io.github.ostropunk.Digistiph.svg" width="128" alt="Digistiph's icon: a dinner jacket with a cocktail glass for a shirt front, and a bow tie that is a sound wave">

Digistiph finds, sorts and plays samples on Linux and Mac, and builds kits and packs for the Elektron Digitakt II,
the Akai MPCs, the Polyend Trackers and programs that read SFZ.

- **Listen:** choose a sound with the arrow keys, and it plays at once.
- **Browse:** see your sounds as a list or as tiles, and narrow them down with filters.
- **Sort:** Digistiph guesses each sound's instrument, genre and type, and you can correct it. You can also find the
  sounds of a drum machine or synth by its name.
- **Build:** put sounds in the 16 slots of a kit, or in a pack, which can be of any length.
- **Play:** play a kit from the computer's keyboard, or any sound from a MIDI keyboard.
- **Export:** make a folder of WAV files in the format of your sampler. A kit can also become one file that loads all of
  it: a project for the MPC Sample, a program for other new MPCs, an instrument for the Polyend Tracker, or an SFZ
  file.
- **Send:** send a kit or pack to the Digitakt II by USB, with the help of the program Elektroid, or straight to the
  memory card of a Polyend Tracker or an MPC Sample.
- **Group:** see the notes of an instrument, or the 16-bit and 24-bit copies of a sound, as one sound.
- **Unpack:** let Digistiph unpack the sample packs that arrive in your folders as zip files. It asks first.

Digistiph never moves or changes your sound files. What it does and how to use it is in
[docs/design.md](docs/design.md); how it is built is in [docs/specs.md](docs/specs.md).

## Build and run

You need Git, Rust 1.92 or later, a C compiler, pkg-config, and libadwaita 1.8 or later with the GTK 4 that it needs.
On Linux you also need ALSA.

```sh
git clone https://github.com/ostropunk/digistiph
cd digistiph
cargo run --release
```

## Install on Arch

These steps make a package of Digistiph and put it in a pacman repository on your own computer. You need `base-devel`
and `git`, and the code from "Build and run". Set up the repository once:

```sh
sudo install -d -o "$USER" /srv/pacman/digistiph
printf '\n[digistiph]\nSigLevel = Optional TrustAll\nServer = file:///srv/pacman/digistiph\n' | sudo tee -a /etc/pacman.conf
```

Then, now and for each new version, run this in the folder with the code:

```sh
git pull
packaging/arch/local-repo.sh
sudo pacman -Syu digistiph
```

## On a Mac

Digistiph works on Macs with Apple's own chip (M1 or later). You need [Homebrew](https://brew.sh), Rust, and the code
from "Build and run". In the folder with the code:

```sh
brew install gtk4 libadwaita adwaita-icon-theme pkgconf dylibbundler
packaging/mac/app.sh
```

This makes `target/mac/Digistiph.app`, and beside it a zip file of the app for other Macs. The app runs on the version
of macOS that Homebrew's libraries were made for, usually your own, and on later ones. The script says which.

In shortcuts, press Cmd where these pages say Ctrl. Two are the same on a Mac: Ctrl+M, for a new machine, and Ctrl+C in
the terminal.

Digistiph isn't registered with Apple. If you got the app from the internet, the Mac stops it the first time you open
it. Then open **System Settings**, go to **Privacy & Security**, and choose **Open Anyway** near the bottom.

## Send to the Digitakt II

1. Install [Elektroid](https://github.com/dagargo/elektroid), a program that moves files to and from Elektron devices.
   If Digistiph is open, close it and start it again.
2. Connect the Digitakt II by USB.
3. Open a kit or pack in Digistiph, and choose **Digitakt II** at **For**, below its sounds.
4. Press **Send to Digitakt II…**.

Without Elektroid you can export the kit or pack, and move the files to the Digitakt another way.

## Kits for the MPC Sample

1. Open a kit in Digistiph, and choose **MPC Sample** at **For**, below its slots.
2. Press **Export…**.
3. The first time, give Digistiph an empty project that you have saved on your MPC Sample. [How to do
   that](docs/design.md#kits-for-the-mpc-sample).

Without the empty project, Digistiph exports only the sounds.

## Licence

MIT. The libraries it uses are listed with their licences in [docs/specs.md](docs/specs.md).
