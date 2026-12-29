#!/bin/sh
# Makes a package of Digistiph and puts it in a pacman repository on this computer. After that,
# `sudo pacman -Syu digistiph` installs it, and later updates it like any other package.
#
# Set up the repository once first: README, "Install on Arch".
# The package is made from the committed main branch, not from changes that aren't committed.
# It is built in ~/.cache/digistiph-pkg, so that the next build only compiles what changed.
#
# To use other folders, set DIGISTIPH_REPO (the code; default: this checkout) or
# DIGISTIPH_PACMAN_REPO (the repository; default: /srv/pacman/digistiph).
set -e
REPO=${DIGISTIPH_PACMAN_REPO:-/srv/pacman/digistiph}
NAME=$(basename "$REPO")
HERE=$(dirname "$(readlink -f "$0")")
export DIGISTIPH_REPO=${DIGISTIPH_REPO:-$(cd "$HERE/../.." && pwd)}
BUILD=${XDG_CACHE_HOME:-$HOME/.cache}/digistiph-pkg
[ -d "$REPO" ] && [ -w "$REPO" ] || {
    echo "$REPO is missing or not yours: set it up once (README, \"Install on Arch\")" >&2
    exit 1
}
mkdir -p "$BUILD"
cp "$HERE/PKGBUILD" "$BUILD/"
cd "$BUILD"
PKGDEST="$REPO" makepkg -f --noconfirm
pkg=$(ls -t "$REPO"/digistiph-*.pkg.tar.zst | head -1)
repo-add -q -R "$REPO/$NAME.db.tar.zst" "$pkg"
echo "In the repository: $(basename "$pkg"). Install or update: sudo pacman -Syu digistiph"
