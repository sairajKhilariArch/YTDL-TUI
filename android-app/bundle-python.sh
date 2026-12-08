#!/usr/bin/env bash
# Puts a Python and yt-dlp inside the APK.
#
# yt-dlp is a Python program and no published yt-dlp binary runs on Android
# (they are built against glibc or musl, neither of which Android has), so the
# app ships Termux's Python packages instead: the interpreter as a native
# library, everything else in one archive unpacked on first start.
#
#   bash android-app/bundle-python.sh
set -euo pipefail

cd "$(dirname "$0")"

INDEX_URL="https://packages.termux.dev/apt/termux-main/dists/stable/main/binary-aarch64/Packages"
POOL="https://packages.termux.dev/apt/termux-main/"
ABI="arm64-v8a"
OUT="libs/$ABI"
WORK="build/python"
STAGE="$WORK/root"
PREFIX="$STAGE/data/data/com.termux/files/usr"

mkdir -p "$WORK" "$OUT"
rm -rf "$STAGE"
mkdir -p "$STAGE"

[ -s "$WORK/Packages" ] || curl -fsSL --retry 3 "$INDEX_URL" -o "$WORK/Packages"

# One field of one stanza of the package index.
field() {
  awk -v pkg="$1" -v key="$2" '
    BEGIN { RS = ""; FS = "\n" }
    {
      name = ""
      value = ""
      for (i = 1; i <= NF; i++) {
        if ($i ~ /^Package: /) name = substr($i, 10)
        else if (index($i, key ": ") == 1) value = substr($i, length(key) + 3)
      }
      if (name == pkg) { print value; exit }
    }' "$WORK/Packages"
}

unpack_deb() {
  # Both absolute: the archive is unpacked from inside a temporary folder.
  # A relative path here works only on a host without 'ar', where 7z is run
  # from the current directory; with 'ar' the cd below breaks it.
  deb="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
  dest="$(cd "$2" && pwd)"
  tmp="$dest/.deb"
  rm -rf "$tmp"
  mkdir -p "$tmp"
  if command -v ar >/dev/null 2>&1; then
    (cd "$tmp" && ar x "$deb")
  elif command -v 7z >/dev/null 2>&1; then
    7z e -y "$deb" "data.tar.*" -o"$tmp" >/dev/null
  else
    echo "unpacking a .deb needs 'ar' (binutils) or 7z" >&2
    exit 1
  fi
  data="$(ls "$tmp"/data.tar.* | head -n 1)"
  if [ "${OS:-}" = "Windows_NT" ] && command -v 7z >/dev/null 2>&1; then
    # 7z also reads the tarball, and writes symlinks as plain files, which is
    # what a Windows checkout needs: only the real interpreter file is used.
    (cd "$tmp" && 7z x -y "$(basename "$data")" >/dev/null && 7z x -y data.tar -o"$dest" >/dev/null)
  else
    # tar everywhere else: 7z refuses to create a link that points outside the
    # archive, and ca-certificates ships one, which makes it exit non-zero.
    tar -xf "$data" -C "$dest"
  fi
  rm -rf "$tmp"
}

echo "==> Resolving Python and its libraries from the Termux index"
queue=(python ca-certificates)
seen=" "
while [ ${#queue[@]} -gt 0 ]; do
  pkg="${queue[0]}"
  queue=("${queue[@]:1}")
  case "$seen" in *" $pkg "*) continue ;; esac
  seen="$seen$pkg "

  file="$(field "$pkg" Filename)"
  if [ -z "$file" ]; then
    echo "  $pkg is not in the index, skipping" >&2
    continue
  fi
  echo "  $pkg"
  # Named after the package: a Debian filename can contain a version epoch such
  # as `1:2026.12.03`, and a colon is not a usable character in a Windows path.
  deb="$WORK/$pkg.deb"
  [ -s "$deb" ] || curl -fsSL --retry 3 "$POOL$file" -o "$deb"
  unpack_deb "$deb" "$STAGE"

  for dep in $(field "$pkg" Depends | tr ',' '\n' | sed -E 's/\(.*\)//; s/:any//; s/ //g' | grep -v '^$' || true); do
    queue+=("$dep")
  done
done

if [ ! -d "$PREFIX/lib" ]; then
  echo "no Python prefix was unpacked into $PREFIX" >&2
  exit 1
fi

echo "==> Dropping what a download never needs"
# Some links point into packages this app does not ship (ca-certificates' own
# copyright does), and zip gives up on a link it cannot follow.
find "$PREFIX" -xtype l -delete 2>/dev/null || true
rm -rf "$PREFIX/lib/python"*/test "$PREFIX/lib/python"*/idlelib "$PREFIX/lib/python"*/tkinter \
  "$PREFIX/lib/python"*/ensurepip "$PREFIX/share/man" "$PREFIX/include" 2>/dev/null || true
find "$PREFIX" -type d -name __pycache__ -prune -exec rm -rf {} + 2>/dev/null || true

echo "==> yt-dlp"
if [ ! -s "$WORK/yt-dlp" ]; then
  curl -fsSL --retry 3 https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp -o "$WORK/yt-dlp"
fi
cp "$WORK/yt-dlp" "$PREFIX/yt-dlp"

echo "==> Interpreter as a native library"
interp="$(ls "$PREFIX"/bin/python3.* 2>/dev/null | grep -v -- -config | head -n 1)"
if [ -z "$interp" ]; then
  interp="$(ls "$PREFIX"/bin/python3 | head -n 1)"
fi
if [ -z "$interp" ]; then
  echo "no python3 in $PREFIX/bin" >&2
  exit 1
fi
cp "$interp" "$OUT/libpython3bin.so"
chmod 755 "$OUT/libpython3bin.so"
echo "    $(basename "$interp") -> $OUT/libpython3bin.so"

echo "==> Packing the Python tree"
zipped="$PWD/$WORK/python.zip"
rm -f "$zipped"
if command -v zip >/dev/null 2>&1; then
  (cd "$STAGE" && zip -r -q -9 "$zipped" data)
else
  (cd "$STAGE" && 7z a -tzip -mx=9 "$zipped" data >/dev/null)
fi

# cargo-apk2 runs readelf over every *.so in runtime_libs and stops at the first
# file that is not an ELF, so the archive is appended to a copy of the
# interpreter instead of shipped on its own. The result is still a valid ELF
# (readelf and the loader only read what comes before the trailing data) and a
# zip reader finds the archive at its shifted offset, like a self-extracting
# archive.
archive="$PWD/$OUT/libpythonbundle.so"
cp "$PWD/$OUT/libpython3bin.so" "$archive"
cat "$zipped" >> "$archive"
rm -f "$zipped"

echo
du -sh "$OUT"/* 2>/dev/null || ls -lh "$OUT"
