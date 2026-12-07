# YTDL for Android

The downloader from YTDL-TUI as a native Android app: a Rust `cdylib` with an
egui window. No Java or Kotlin source, no Gradle, no Termux.

## Why this is a separate crate

Android apps have no terminal, so Ratatui cannot be shown there. This crate
replaces the interface with Android screens and keeps the same `yt-dlp`
download engine underneath. It shares no code with the TUI yet.

## What ships inside the APK

Android only lets an app execute a file that arrived as a native library, so
everything that has to run lives in `libs/arm64-v8a/` as `lib<name>bin.so`.
`cargo-apk` copies that folder into the APK's `lib/arm64-v8a/`, and
`extract_native_libs = true` in `Cargo.toml` makes the installer unpack it —
without that the files stay compressed inside the APK and nothing can run.

| File | What it is | Size |
| --- | --- | --- |
| `libffmpegbin.so` | FFmpeg for Android arm64, NDK build | 46 MB |
| `libpython3bin.so` | the CPython interpreter | 4.6 KB |
| `libpythonbundle.so` | zip: stdlib, `libpython3.14.so`, OpenSSL, zlib, sqlite, FFI, certificates, `yt-dlp` | 15 MB |

yt-dlp is a Python program and **no published yt-dlp binary runs on Android**:
they are linked against glibc or musl, and Android has neither. So the app
carries a Python for Android instead — Termux's `python` package and its
dependencies, resolved from the Termux package index by `bundle-python.sh`.

At startup the app finds the library folder through `LD_LIBRARY_PATH` (Android
always sets it to that folder), unpacks the Python zip into its own private
folder once, and runs:

```
libpython3bin.so <prefix>/yt-dlp --ffmpeg-location <library folder> …
```

with `PYTHONHOME`, `LD_LIBRARY_PATH` and `SSL_CERT_FILE` pointing at the
unpacked prefix.

## Build

```bash
rustup target add aarch64-linux-android
cargo install cargo-apk2          # or cargo-apk
bash android-app/bundle-deps.sh   # FFmpeg      -> libs/arm64-v8a/
bash android-app/bundle-python.sh # Python+ytdlp -> libs/arm64-v8a/
cd android-app
cargo apk2 build --release
```

The build machine needs the Android SDK, the NDK and a JDK (`apksigner`, `d8`
and `keytool` are Java programs) with `ANDROID_HOME` / `ANDROID_NDK_ROOT` set.
The app itself contains no Java.

`bundle-python.sh` needs `curl`, `tar` and either `ar` or `7z`; it works on
Windows, macOS and Linux.

The same UI runs on the desktop, which is how it is being developed. There it
uses whatever `yt-dlp` is on `PATH` instead of the Android bundle:

```bash
cd android-app
cargo run --bin ytdl-droid-desktop
```

## State of the work

Checked on this machine:

- `cargo check --all-targets` — clean.
- `cargo check --lib --target aarch64-linux-android` — clean, so the Android
  entry point and the whole app compile for aarch64.
- `cargo test` — 5 tests: argument lists, progress parsing, and one that
  unpacks the real Python bundle and checks that `yt-dlp`, the standard library
  and the shared libraries come out where the app expects them.
- `bundle-deps.sh` — FFmpeg is a real Android binary (`ELF 64-bit LSB pie
  executable, ARM aarch64 … for Android 28, built by NDK r27d`).
- `bundle-python.sh` — resolves 16 Termux packages, unpacks them, and produces
  the interpreter plus the 15 MB zip with the stdlib, `libpython3.14.so`,
  OpenSSL and the certificates.

Not verified, and why no APK is attached:

- **The APK has never been built.** `cargo-apk2`, the SDK, the NDK and a JDK
  are not installed here, so the packaging step itself is untested.
- **Nothing has run on a device.** The Python bundle is ARM and cannot execute
  on the machine it was assembled on, so the first real test is launching the
  APK on a phone. If it fails there, the first thing to read is `adb logcat -s
  ytdl`, which logs the library folder and startup errors.

## Licences

FFmpeg from `Tyrrrz/FFmpegBin` is a GPL build; it ships as a separate
executable, but distributing the APK still means honouring the GPL for that
binary. The Python runtime comes from Termux packages (PSF licence for CPython,
plus OpenSSL/zlib/sqlite and friends). yt-dlp is Unlicense.
