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
| `libpythonbundle.so` | zip of the stdlib, `libpython3.14.so`, OpenSSL, zlib, sqlite, FFI, certificates and `yt-dlp`, appended to a copy of the interpreter | 15 MB |

yt-dlp is a Python program and **no published yt-dlp binary runs on Android**:
they are linked against glibc or musl, and Android has neither. So the app
carries a Python for Android instead — Termux's `python` package and its
dependencies, resolved from the Termux package index by `bundle-python.sh`.

The archive is appended to a copy of the interpreter rather than shipped on its
own: packaging runs `readelf` over every file in `runtime_libs` and stops at the
first one that is not an ELF, and a zip reader still finds an archive that
follows a prefix (the self-extracting layout).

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

# The release profile refuses to build without a signing key, and never invents
# one: generate it once and keep it, or every release gets a new identity and
# installing over the previous version stops working.
keytool -genkeypair -keystore ~/ytdl-release.jks -alias ytdl -keyalg RSA \
  -keysize 2048 -validity 10000 -dname "CN=YTDL-TUI, O=YTDL-TUI, C=US"
export CARGO_APK_RELEASE_KEYSTORE=~/ytdl-release.jks
export CARGO_APK_RELEASE_KEYSTORE_PASSWORD=…

cd android-app
# --lib: the package also carries the desktop runner as an example, and without
# it the packaging step looks for a cdylib built from the example target.
cargo apk2 build --release --lib  # -> target/release/apk/YTDL-TUI-Android-arm64.apk
```

The build machine needs the Android SDK (build-tools 35, platform 35), the NDK
(`ndk;27.2.12479018`, the same r27 that built the FFmpeg binary) and a JDK
(`apksigner`, `d8` and `keytool` are Java programs) with `ANDROID_HOME` and
`ANDROID_NDK_HOME` set. The app itself contains no Java.

The release workflow builds this APK on every release and attaches it beside
the Windows and Linux binaries. It signs with `ANDROID_KEYSTORE_BASE64` and
`ANDROID_KEYSTORE_PASSWORD` repository secrets when they are set; without them
it generates a throwaway key for that run, which is installable but not
upgradeable in place.

`bundle-python.sh` needs `curl`, `tar` and either `ar` or `7z`; it works on
Windows, macOS and Linux.

The same UI runs on the desktop, which is how it is being developed. There it
uses whatever `yt-dlp` is on `PATH` instead of the Android bundle:

```bash
cd android-app
cargo run --example desktop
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
  the interpreter plus the 15 MB archive with the stdlib, `libpython3.14.so`,
  OpenSSL and the certificates.
- **The APK builds and signs** with `cargo apk2 build --release --lib` (SDK
  build-tools 35, platform 35, NDK r27), producing a 39 MB
  `target/release/apk/YTDL-TUI-Android-arm64.apk`. `aapt2 dump badging` reports
  the launcher activity `android.app.NativeActivity` and `native-code:
  'arm64-v8a'` at minSdk 26 / targetSdk 35, and the packaging step reports
  `Verification successful` for the zipalign of every entry, including the
  bundled FFmpeg and the Python archive.

Not verified:

- **Nothing has run on a device.** The app is ARM code and the Python bundle
  cannot execute on the x86-64 machine it was assembled on, so the first real
  test is installing the APK on a phone. If it fails there, the first thing to
  read is `adb logcat -s ytdl`, which logs the library folder and startup
  errors.
- **No download has been made through the bundled engine.** That needs the same
  device run.

## Licences

FFmpeg from `Tyrrrz/FFmpegBin` is a GPL build; it ships as a separate
executable, but distributing the APK still means honouring the GPL for that
binary. The Python runtime comes from Termux packages (PSF licence for CPython,
plus OpenSSL/zlib/sqlite and friends). yt-dlp is Unlicense.
