# Digistiph

Digistiph finds, sorts and plays samples on Linux, and builds kits and packs for the Elektron Digitakt II.

- **Listen:** choose a sound with the arrow keys, and it plays at once.
- **Play:** a kit from the computer's keyboard, or any sound from a MIDI keyboard.
- **Group:** the notes of an instrument, and copies with 16 and 24 bits, show as one sound.
- **Browse:** a list, or tiles of folders, kits and packs, with filters for both.
- **Unpack:** packs in zip files that come into your folders, if you say yes.
- **Sort:** by instrument, genre, type of sound, and by machine: the drum machines and synths you name yourself.
- **Build:** put sounds in a kit's 16 slots, or in a pack of any size.
- **Export:** a new folder of WAV files with 16 bits and 48 kHz, ready to send to the Digitakt II.

Digistiph never moves or changes your sound files. What it does and how to use it is in
[docs/design.md](docs/design.md); how it is built is in [docs/specs.md](docs/specs.md).

## Build and run

You need Rust 1.92 or later, GTK 4.14, libadwaita 1.8 and ALSA.

```sh
cargo run --release
```

## Install on Arch

Digistiph installs from a pacman repository on your own computer. Set it up once:

```sh
sudo install -d -o "$USER" /srv/pacman/digistiph
printf '\n[digistiph]\nSigLevel = Optional TrustAll\nServer = file:///srv/pacman/digistiph\n' | sudo tee -a /etc/pacman.conf
```

Then, for each new version:

```sh
packaging/arch/local-repo.sh
sudo pacman -Syu digistiph
```

## Send to the Digitakt II

Install [Elektroid](https://github.com/dagargo/elektroid) and connect the Digitakt II by USB. An open kit or pack then
has the button **Send to Digitakt…**. Without Elektroid you can still export, and send the files another way.

## Licence

MIT. The libraries it uses are listed with their licences in [docs/specs.md](docs/specs.md).
