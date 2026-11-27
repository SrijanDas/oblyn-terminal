#!/usr/bin/env bash
# Builds the Linux release and packages it into release/linux:
#   oblyn-terminal_<version>-1_amd64.deb      Debian, Ubuntu, Pop!_OS, Mint
#   oblyn-terminal-<version>-1.x86_64.rpm     Fedora, openSUSE
#   oblyn-terminal-<version>-x86_64.tar.gz    anything else: bin/ and share/, unpack into ~/.local or /usr/local
# Needs cargo-deb and cargo-generate-rpm (cargo install cargo-deb cargo-generate-rpm).
set -euo pipefail
cd "$(dirname "$0")/../../.."
ID=io.github.srijandas.OblynTerminal
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' apps/linux/Cargo.toml | head -1)
OUT=release/linux
rm -rf "$OUT" && mkdir -p "$OUT"

cargo build --release -p oblyn-terminal-linux
# The packagers read target/ relative to the crate; the workspace builds into the repo's target/.
ln -sfn ../../target apps/linux/target
trap 'rm -f apps/linux/target' EXIT

cargo deb -p oblyn-terminal-linux --no-build --output "$OUT/"
cargo generate-rpm -p apps/linux --output "$OUT/"

stage=$(mktemp -d)
root="$stage/oblyn-terminal-$VERSION"
install -Dm755 target/release/oblyn-terminal "$root/bin/oblyn-terminal"
install -Dm644 apps/linux/packaging/$ID.desktop "$root/share/applications/$ID.desktop"
install -Dm644 apps/linux/packaging/$ID.metainfo.xml "$root/share/metainfo/$ID.metainfo.xml"
install -Dm644 apps/linux/packaging/$ID.png "$root/share/icons/hicolor/512x512/apps/$ID.png"
install -Dm644 fonts/OFL.txt "$root/share/doc/oblyn-terminal/OFL-JetBrainsMono.txt"
tar -C "$stage" -czf "$OUT/oblyn-terminal-$VERSION-x86_64.tar.gz" "oblyn-terminal-$VERSION"
rm -rf "$stage"

(cd "$OUT" && sha256sum -- * > SHA256SUMS)
ls -lh "$OUT"
