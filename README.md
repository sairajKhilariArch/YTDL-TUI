# YTDL-TUI

A terminal app for downloading YouTube videos, playlists and channels, built in Rust with [Ratatui](https://ratatui.rs). Paste a link, choose a format and a quality, and let the queue run — history, favourite channels, themes and live statistics live in the same window.

**v14.3.7** · [Setup and usage guide](USAGE.md) · [Releases](https://github.com/sairajKhilariArch/YTDL-TUI/releases)

---

## Quick start

```bash
cargo build --release
./target/release/YTDL-TUI       # YTDL-TUI.exe on Windows
```

The app keeps its own copies of `yt-dlp` and FFmpeg next to the executable: it downloads whichever is missing (and refreshes `yt-dlp` once a day), so a fresh machine needs nothing installed. If something cannot be fetched, a panel at startup names it and the command that installs it.

## What it does

| Screen | What you get | Open with |
| --- | --- | --- |
| **Wizard** | eleven steps from destination folder to queued download | starts with the app |
| **Queue** | several downloads at once; each job can be paused, resumed, cancelled, retried and moved | after confirming, or `Tab` to it |
| **History** | everything downloaded before, searchable, filterable and re-downloadable | `h` |
| **Preferences** | your defaults, named profiles, theme and key bindings | `p` |
| **Watch list** | favourite channels and playlists checked for new uploads | `m` |
| **Statistics** | speed, sizes, time left, session and lifetime totals | `s` |

## Features

### Getting videos

- One video, a playlist, a channel, several comma-separated links, or a plain search term.
- Everything fetched starts selected; `Space` toggles an item, `A` selects all, `N` selects none.
- The preview panel shows a thumbnail of the highlighted item; press `v` or click it to play the video in mpv, VLC or ffplay, or in the browser when no player is found.
- Items are always downloaded one by one (`--no-playlist`), so a batch is exactly what you confirmed.

### Format and filenames

- Video containers **MP4, MKV, WebM**; audio **MP3, M4A, FLAC, OPUS**.
- Quality up to the best available, or capped at 2160p, 1440p, 1080p, 720p, 480p or 360p. Audio at the best rate, 320, 256, 192 or 128 kbps.
- Codecs are limited to what the container can hold: MP4 takes H.264, H.265 or AV1 with AAC or MP3 audio, WebM takes VP9 or AV1 with Opus or Vorbis, and MKV takes anything. Audio-only containers skip the codec steps and go straight to the bitrate.
- **Estimated size** for every selected video before anything is queued, measured with `yt-dlp --simulate`.
- Subfolder layouts (playlist/channel, uploader, upload year, custom name) and filename prefixes (none, `01 - `, `20240815_`).
- Optional embedded auto-generated English subtitles and chapters.

### Queue

- Queue as many videos as you like; **1–6 run at once**, set with `+` / `-` and remembered for the next run.
- `Enter` pauses or resumes a job, `x` cancels it, `r` retries a finished one, `k` / `j` move it up or down the queue.
- A paused or cancelled job keeps its partial `.part` file, so resuming continues from where it stopped.
- Every row shows its latest progress line; the panel below shows the highlighted job's own log.
- `v` plays the highlighted job in mpv, VLC or ffplay: the finished file, or the video link while it waits.

### History (`h`)

- Every finished job is recorded with the file it wrote or the error it hit.
- Type to search titles, paths and folders; `Tab` cycles all / downloaded / failed.
- `Enter` opens the download folder, `Ctrl+P` plays the downloaded file (or the link when the file is gone), `Ctrl+R` queues the entry again with its original settings, `Ctrl+T` re-queues every failed entry, `Delete` forgets the record without touching the file.

### Watch list (`m`)

- Save favourite channels and playlists; `Enter` checks the newest 20 entries for uploads you have not seen yet.
- New uploads stay listed until downloaded or forgotten: `Space` ticks, `d` queues the ticked ones, `a` adds a link, `x` forgets one.
- Nothing downloads by itself, and anything already on disk or already in the queue is skipped.

### Statistics (`s`)

- **Session**: finished, failed and cancelled counts, jobs running, combined speed, transferred and total size, time left for the slowest job.
- **Lifetime**: successful and failed totals and bytes written, kept across runs.
- One line per running job with its percentage, speed, sizes and ETA, parsed from `yt-dlp`'s own progress output.

### Preferences and appearance (`p`)

- Default download folder, preferred format, resolution or bitrate, codecs and extras — the wizard starts with them.
- Six themes: **Crimson, Ocean, Forest, Amber, Mono, Light**.
- Named **profiles** bundling format, quality, codecs, extras, folder layout and filename prefix.
- **Remappable keys** for the five panels (`h`, `c`, `p`, `s`, `m` by default).

### Reliability

- `yt-dlp` is managed for you: fetched next to the executable, refreshed daily, with a `PATH` copy only as a fallback.
- On YouTube's `HTTP 403`, an item is retried through other player clients, then as a bare download — the best single file, nothing merged, converted or embedded — so one rejected request does not end the batch.
- A cookies picker (`c`) handles *Sign in to confirm you're not a bot* and `429` errors.
- Failures are explained in the app — the actual `yt-dlp` message, never a blank screen.

### Interface

- Step bar, one-line explanations on every option screen, item counters, a per-file and a batch progress bar, and a live log.
- Mouse support: click a row to highlight it and again to open it, click or drag scrollbars to move through long lists, click the footer buttons or the `s stats` / `p prefs` / `m watch` chips in the top bar, scroll lists, right-click to go back.

## Requirements

| Need | Why |
| --- | --- |
| **FFmpeg** on `PATH`, or next to the app | merging video and audio, MP3 conversion, subtitles, chapters, preview playback (ffplay) |
| `yt-dlp` | handled by the app; a copy on `PATH` is only the fallback |
| A JavaScript runtime (`deno`, `node` or `bun`) | YouTube's player challenges; without one some formats are unavailable |
| Python 3 | only needed for the `yt-dlp` zipapp the app downloads on Linux and macOS |
| Cookies (optional) | private, age-restricted or rate-limited videos: press `c` and pick your browser |

### On Android

Android runs this in [Termux](https://termux.dev), the terminal emulator with its own package manager. Android is not glibc-based, so the Linux builds on the releases page do not start there — build it in Termux instead:

```bash
pkg install -y git
git clone https://github.com/sairajKhilariArch/YTDL-TUI
cd YTDL-TUI
bash android/install.sh
```

`android/install.sh` finishes the setup before the app is installed: it installs `yt-dlp`, FFmpeg and Node with `pkg`, adds the Rust toolchain if it is missing, builds the app and puts it at `$PREFIX/bin/ytdl-tui`. Nothing is left to install later, and `pkg upgrade` keeps those packages current. If one disappears, the next start installs it again with `pkg` — no download of a desktop build is attempted.

```bash
ytdl-tui
```

Step-by-step setup and fixes: **[USAGE.md](USAGE.md)**.

## Keys at a glance

| Key | Opens |
| --- | --- |
| `h` | download history |
| `c` | cookies picker |
| `p` | preferences |
| `s` | statistics |
| `m` | watch list |

These five can be rebound in preferences; `Enter`, `Esc`, `Space` and the wizard keys stay fixed. Every screen lists its own keys in the footer, and [USAGE.md](USAGE.md) has the full tables.

## Where your data lives

| Path | Contents |
| --- | --- |
| `~/.local/share/ytdl-tui/history.json` | finished jobs, capped at the 500 most recent |
| `~/.local/share/ytdl-tui/prefs.json` | defaults, theme, key bindings, profiles, parallel limit |
| `~/.local/share/ytdl-tui/feeds.json` | watch list and the uploads already seen |
| `~/.local/share/ytdl-tui/stats.json` | lifetime download counters |

On Windows that is `%APPDATA%\YTDL-TUI`; `$XDG_DATA_HOME` is honoured when set. The queue itself lives in memory for the session.

## Build, test and release

```bash
cargo build --release     # binary in target/release
cargo test                # unit tests
```

Every push to `main` runs [`.github/workflows/release.yml`](.github/workflows/release.yml), which takes the version from `Cargo.toml` (bumping the patch number if that version is already tagged), builds the Linux and Windows binaries with their SHA-256 checksums, publishes the `vX.Y.Z` GitHub release, then writes the version into `index.html` and deploys the page. Those commits carry `[skip ci]`, so they never start another release.

One-time setup: enable **Settings → Pages → Source: GitHub Actions** so the page deployment can run. Until it is enabled the workflow still publishes the release and commits the page, and skips the deployment with a notice.

Pre-compiled binaries for **Windows** and **Linux** are on the [Releases page](https://github.com/sairajKhilariArch/YTDL-TUI/releases).

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| No videos after `Enter` | read the red status line: it shows the `yt-dlp` error. Usually a private or wrong link, an outdated `yt-dlp`, or no network |
| "Could not start yt-dlp" | let the app fetch its own copy at startup, or install `yt-dlp` on `PATH` as a fallback |
| Merging or MP3 conversion fails | install FFmpeg and check that `ffmpeg -version` works |
| `403` or a bot check | the app retries other clients; if it still fails, update `yt-dlp` and try cookies with `c` |

The [usage guide](USAGE.md#troubleshooting) covers each of these in detail.

## License

Source-available, non-modifiable educational license — see [LICENSE](LICENSE).
