#!/usr/bin/env bash
# Puts FFmpeg inside the APK.
#
# Android only lets an app execute a binary that arrived as a native library, so
# it is stored as libffmpegbin.so under libs/arm64-v8a/ and cargo-apk copies it
# into the APK's lib/arm64-v8a/ folder. yt-dlp itself comes from
# bundle-python.sh, which brings its own Python.
#
#   bash android-app/bundle-deps.sh
set -euo pipefail

cd "$(dirname "$0")"
ABI="arm64-v8a"
OUT="libs/$ABI"
mkdir -p "$OUT"

FFMPEG_URL="${FFMPEG_URL:-https://github.com/Tyrrrz/FFmpegBin/releases/latest/download/ffmpeg-android-arm64.zip}"

echo "==> FFmpeg (arm64-v8a, Android NDK build)"
if [ -s "$OUT/libffmpegbin.so" ]; then
  echo "    already there"
else
  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  archive="$work/ffmpeg-download"
  curl -fL --retry 3 "$FFMPEG_URL" -o "$archive"
  if command -v unzip >/dev/null 2>&1; then
    unzip -oq "$archive" -d "$work"
  else
    tar -xf "$archive" -C "$work"
  fi
  ffmpeg_bin="$(find "$work" -type f -name ffmpeg | head -n 1)"
  if [ -z "$ffmpeg_bin" ]; then
    echo "no ffmpeg binary inside $FFMPEG_URL" >&2
    exit 1
  fi
  cp "$ffmpeg_bin" "$OUT/libffmpegbin.so"
  ffprobe_bin="$(find "$work" -type f -name ffprobe | head -n 1 || true)"
  if [ -n "$ffprobe_bin" ]; then
    cp "$ffprobe_bin" "$OUT/libffprobebin.so"
  fi
fi

chmod 755 "$OUT"/*.so
echo
ls -lh "$OUT"
