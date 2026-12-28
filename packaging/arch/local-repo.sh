#!/bin/sh
# Builds Digistiph's package from the committed main branch of this checkout (DIGISTIPH_REPO for another)
# and puts it in a local pacman repository, so `sudo pacman -Syu` (or yay) installs and
# updates Digistiph like any other package. The repository (DIGISTIPH_PACMAN_REPO, default
# /srv/pacman/digistiph) is set up once, see the README. Builds in ~/.cache/digistiph-pkg, so the next
# build only compiles what changed.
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
