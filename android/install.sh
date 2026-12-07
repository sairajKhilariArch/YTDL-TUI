#!/usr/bin/env bash
# Installs YTDL-TUI and everything it needs on Android.
#
# Run this from the root of a checkout, inside Termux:
#
#   pkg install -y git
#   git clone https://github.com/sairajKhilariArch/YTDL-TUI
#   cd YTDL-TUI
#   bash android/install.sh
#
# Every dependency is installed here, before the app is installed, so the first
# run needs no network for anything but the videos themselves.
set -euo pipefail

if [ -z "${PREFIX:-}" ] || [ ! -d "$PREFIX" ]; then
  echo "This installer runs on Android, inside Termux." >&2
  echo "Install Termux (https://termux.dev), open it, and run it again." >&2
  exit 1
fi

if [ ! -f Cargo.toml ]; then
  echo "Run this from the root of the YTDL-TUI checkout." >&2
  exit 1
fi

echo "==> yt-dlp, FFmpeg and a JavaScript runtime"
pkg update -y
pkg install -y yt-dlp ffmpeg nodejs

echo "==> Rust toolchain"
if ! command -v cargo >/dev/null 2>&1; then
  pkg install -y rust binutils clang make
fi

echo "==> Building YTDL-TUI"
cargo build --release

echo "==> Installing to $PREFIX/bin/ytdl-tui"
cp target/release/YTDL-TUI "$PREFIX/bin/ytdl-tui"
chmod 755 "$PREFIX/bin/ytdl-tui"

echo
echo "Done. Start it with: ytdl-tui"
echo "If you want to save into shared storage, run termux-setup-storage once."
