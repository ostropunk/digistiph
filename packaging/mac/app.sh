#!/bin/bash
# Makes target/mac/Digistiph.app, with everything that it needs inside, and a zip file of it. Run on a Mac with Homebrew and
# Rust:
#   brew install gtk4 libadwaita adwaita-icon-theme pkgconf dylibbundler
#   packaging/mac/app.sh
# The app isn't registered with Apple, so a Mac that got it from the internet stops it the first time. What to do then is in
# README.md, "On a Mac".
set -euo pipefail
cd "$(dirname "$0")/../.."

app=target/mac/Digistiph.app
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
from=$(brew --prefix)/share

cargo build --release --locked
rm -rf target/mac
mkdir -p $app/Contents/{MacOS,Frameworks,Resources/share/glib-2.0/schemas,Resources/share/icons}
cp target/release/digistiph $app/Contents/MacOS/digistiph
cp LICENSE $app/Contents/Resources/

# The settings and pictures that GTK looks for.
cp "$from"/glib-2.0/schemas/*.xml $app/Contents/Resources/share/glib-2.0/schemas/
glib-compile-schemas $app/Contents/Resources/share/glib-2.0/schemas
cp packaging/mac/fonts.conf $app/Contents/Resources/share/
cp -RL "$from"/icons/{Adwaita,hicolor} $app/Contents/Resources/share/icons/

# The app's icon: for the Dock and Finder, and for its About window. (GTK's list of the icons there is Homebrew's, and
# doesn't have this one. Without the list, GTK looks in the folders.)
cp packaging/mac/Digistiph.icns $app/Contents/Resources/
icons=$app/Contents/Resources/share/icons/hicolor
mkdir -p $icons/256x256/apps
sips -s format png -z 256 256 packaging/mac/Digistiph.icns --out $icons/256x256/apps/io.github.ostropunk.Digistiph.png
rm -f $icons/icon-theme.cache

# The libraries, with their paths changed to those in the app.
dylibbundler -of -b -x $app/Contents/MacOS/digistiph -d $app/Contents/Frameworks -p @executable_path/../Frameworks/

# The oldest macOS that the app runs on. Each file says which one it needs, and the newest of those counts. Homebrew's
# libraries are made for the macOS of this Mac.
oldest=$(for f in $app/Contents/MacOS/* $app/Contents/Frameworks/*; do
  otool -l "$f" | awk '/minos/ { print $2 }'
done | sort -V | tail -1)

cat > $app/Contents/Info.plist <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>io.github.ostropunk.Digistiph</string>
<key>CFBundleName</key><string>Digistiph</string>
<key>CFBundleExecutable</key><string>digistiph</string>
<key>CFBundleIconFile</key><string>Digistiph</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>$oldest</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST

# Anything still outside the app would be missing on another Mac.
if otool -L $app/Contents/MacOS/* $app/Contents/Frameworks/* | grep -E '^\s+(/opt/|/usr/local/|@rpath/)'; then
  echo "These are outside the app." >&2
  exit 1
fi
# Sign the app without a developer's name ("-"): a Mac with Apple's own chip doesn't start unsigned programs.
codesign --force --deep --sign - $app
codesign --verify --deep --strict $app
ditto -c -k --keepParent $app target/mac/Digistiph-$version-mac-arm64.zip
echo "Made target/mac/Digistiph-$version-mac-arm64.zip, for macOS $oldest and later."
