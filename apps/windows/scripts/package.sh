#!/usr/bin/env bash
# Builds the Windows release and packages it into release/windows, from an MSYS2 UCRT64 shell (see the README):
#   oblyn-terminal-<version>-x64.zip          unpack anywhere and run bin/oblyn-terminal.exe
#   OblynTerminal-<version>-Setup.exe        the installer (when Inno Setup's ISCC is installed): Start menu, PATH, uninstall
set -euo pipefail
cd "$(dirname "$0")/../../.."
[[ "${MSYSTEM:-}" == UCRT64 ]] || { echo "package.sh: run this from an MSYS2 UCRT64 shell (the GTK the app links is there)" >&2; exit 1; }
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' apps/windows/Cargo.toml | head -1)
OUT=release/windows
PREFIX=$(cygpath -u "$(pkg-config --variable=prefix gtk4)")   # /ucrt64
rm -rf "$OUT" && mkdir -p "$OUT"

cargo build --release -p oblyn-terminal-windows

stage="$OUT/oblyn-terminal-$VERSION"
mkdir -p "$stage/bin" "$stage/lib" "$stage/share"
cp target/release/oblyn-terminal.exe "$stage/bin/"
cp fonts/OFL.txt "$stage/OFL-JetBrainsMono.txt"

# The DLLs the program loads, found by following each one's imports from oblyn-terminal.exe (ntldd lists them with their
# paths); only MSYS2's, never Windows' own. The pixbuf loaders are followed the same way, as nothing imports them.
copy_dlls() {
  ntldd -R "$@" | sed -n 's/.*=> \(.*\) (0x.*/\1/p' | sort -u | while read -r dll; do
    dll=$(cygpath -u "$dll")
    case "$dll" in "$PREFIX"/*) cp -n "$dll" "$stage/bin/" ;; esac
  done
}
copy_dlls "$stage/bin/oblyn-terminal.exe"
# GIO's session bus on Windows is a gdbus.exe it starts beside the DLLs; without it a second `oblyn-terminal` can't reach
# the running window and opens its own.
cp "$PREFIX/bin/gdbus.exe" "$stage/bin/"
copy_dlls "$stage/bin/gdbus.exe"

# GTK finds its data by the folder its DLL is in: share/ beside bin/.
#  - the settings schemas GTK's dialogs read (compiled, as GLib loads them)
#  - the icons the app shows that aren't built into it: the Adwaita icon theme's symbolic ones
#  - the pixbuf loaders, for PNG and SVG images and icons
mkdir -p "$stage/share/glib-2.0/schemas"
cp "$PREFIX"/share/glib-2.0/schemas/org.gtk.gtk4.Settings.*.xml "$stage/share/glib-2.0/schemas/"
glib-compile-schemas "$stage/share/glib-2.0/schemas"
mkdir -p "$stage/share/icons/hicolor" "$stage/share/icons/Adwaita"
cp "$PREFIX/share/icons/hicolor/index.theme" "$stage/share/icons/hicolor/"
cp "$PREFIX/share/icons/Adwaita/index.theme" "$stage/share/icons/Adwaita/"
# Only the symbolic icons: the app's own are symbolic too, and the full-colour ones are for other apps' windows.
cp -r "$PREFIX/share/icons/Adwaita/symbolic" "$stage/share/icons/Adwaita/"
loaders=lib/gdk-pixbuf-2.0/2.10.0
if [[ -d "$PREFIX/$loaders/loaders" ]]; then
  mkdir -p "$stage/$loaders/loaders"
  # Only the formats icons, themes and extension READMEs come in: a machine with more loaders installed (HEIF,
  # WMF) would otherwise bring their codecs, tens of megabytes, along.
  for format in png svg jpeg gif bmp ico webp; do
    cp "$PREFIX/$loaders/loaders/"*[-_]"$format.dll" "$stage/$loaders/loaders/" 2>/dev/null || true
  done
  copy_dlls "$stage/$loaders/loaders/"*.dll
  # The cache names each loader by a path; written here so they're relative to the package, not to /ucrt64.
  (cd "$stage" && GDK_PIXBUF_MODULEDIR="$loaders/loaders" gdk-pixbuf-query-loaders > "$loaders/loaders.cache")
fi
# Printing which GPU is drawn on and the like goes to the terminal the app was started from; GTK's own messages
# need nothing more.

(cd "$OUT" && zip -qr "oblyn-terminal-$VERSION-x64.zip" "oblyn-terminal-$VERSION")

iscc=
# Program Files for a machine-wide install; winget installs it for the user alone, under Local AppData (asked of
# Windows, folder 28: a login shell doesn't always pass LOCALAPPDATA on).
local_programs="$(cygpath -u -F 28 2>/dev/null || true)/Programs/Inno Setup 6/ISCC.exe"
for candidate in "/c/Program Files (x86)/Inno Setup 6/ISCC.exe" "/c/Program Files/Inno Setup 6/ISCC.exe" "$local_programs" "$(command -v ISCC.exe || true)"; do
  [[ -n "$candidate" && -f "$candidate" ]] && { iscc=$candidate; break; }
done
if [[ -n "$iscc" ]]; then
  "$iscc" -Q "-DVersion=$VERSION" "-DStage=$(cygpath -w "$PWD/$stage")" "-DOut=$(cygpath -w "$PWD/$OUT")" apps/windows/packaging/oblyn-terminal.iss
else
  echo "package.sh: Inno Setup (ISCC.exe) isn't installed, so only the zip was made; winget install JRSoftware.InnoSetup" >&2
fi

(cd "$OUT" && sha256sum -- $(ls -- *.zip *.exe 2>/dev/null) > SHA256SUMS)
ls -lh "$OUT"
