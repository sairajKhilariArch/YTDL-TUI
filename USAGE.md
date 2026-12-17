# YTDL-TUI — Setup and Usage Guide

Everything from prerequisites to a finished download, plus fixes for the usual failures. For a one-screen overview of the features, see [README.md](README.md).

## Contents

- [Before you start](#before-you-start)
- [Install and run](#install-and-run)
- [The window](#the-window)
- [The eleven steps](#the-eleven-steps)
- [Queue](#queue)
- [History](#history)
- [Preferences, profiles and shortcuts](#preferences-profiles-and-shortcuts)
- [Watch list](#watch-list)
- [Statistics](#statistics)
- [Mouse](#mouse)
- [Files and settings](#files-and-settings)
- [Troubleshooting](#troubleshooting)
- [Notes](#notes)

## Before you start

### FFmpeg (installed for you)

`yt-dlp` needs FFmpeg to merge separate video and audio streams, convert to MP3, and embed subtitles, chapters and thumbnails.

You do not have to install it. At startup the app looks next to itself, in a `bin` folder beside it, and then on `PATH`. When it finds none it downloads a managed copy next to the executable, with a progress line for the download, and uses that. The startup output names the one in use: `FFmpeg: C:\…\ffmpeg.exe`.

Installing your own build is optional; it takes precedence over nothing but is used just the same:

| System | Install |
| --- | --- |
| Ubuntu / Debian | `sudo apt update && sudo apt install -y ffmpeg` |
| Fedora | `sudo dnf install -y ffmpeg` |
| macOS | `brew install ffmpeg` |
| Windows | `winget install Gyan.FFmpeg`, or download from <https://ffmpeg.org/download.html> and add its `bin` folder to `PATH` |

macOS has no static build the app can fetch, so there it stays a manual install. On Android nothing is downloaded either: the app installs Termux's package with `pkg install -y ffmpeg`. Check any copy with `ffmpeg -version`.

If the download fails (offline, a blocked host, no room on disk) the app still starts and shows a **dependencies** panel listing what is missing and the command that installs it; `Enter` dismisses it and the rest of the interface works as usual.

### yt-dlp (managed for you)

You do not have to install `yt-dlp`, and you should not have to keep it updated. On every start the app uses its own copy, `yt-dlp` (`yt-dlp.exe` on Windows), next to the `YTDL-TUI` executable:

1. If that copy is missing, not runnable, or more than a day old, the app downloads the latest release over it, marks it executable and checks that it runs.
2. If that download fails (offline, blocked network), the existing copy is used.
3. Only when there is no usable copy at all does the app fall back to `yt-dlp` on your `PATH`.

A system-installed `yt-dlp` is never modified. The binary in use is printed at startup (`Using yt-dlp: …`) and again in the download log.

Why this matters: YouTube regularly rejects downloads from outdated `yt-dlp` builds with `HTTP Error 403: Forbidden`. A distro build a few months old is the most common reason a download starts and then fails.

Installing it yourself is optional:

```bash
# Linux / macOS
sudo curl -L https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp -o /usr/local/bin/yt-dlp
sudo chmod a+rx /usr/local/bin/yt-dlp

# Windows (PowerShell)
winget install yt-dlp
```

If you keep your own copy, update it with `yt-dlp -U`; YouTube changes often.

### A JavaScript runtime

Newer `yt-dlp` builds use a JavaScript runtime to solve YouTube's player challenges. Without one some formats are missing and downloads can fail. The app looks for `deno`, `node` or `bun` on `PATH` and passes the first one it finds to `yt-dlp`; startup prints `JS runtime: deno (/usr/bin/deno)`. Install [Deno](https://deno.com) if that line says none was found.

### Python 3 (Linux and macOS only)

The `yt-dlp` that the app downloads on Linux and macOS is a Python zipapp, so `python3` has to exist (`sudo apt install -y python3`). The Windows `yt-dlp.exe` needs nothing extra.

### Android (Termux)

The app is a full-screen terminal program, so on Android it runs in [Termux](https://termux.dev). Android links against bionic rather than glibc, so the Linux binary on the releases page will not start there; build it inside Termux.

```bash
pkg install -y git
git clone https://github.com/sairajKhilariArch/YTDL-TUI
cd YTDL-TUI
bash android/install.sh
ytdl-tui
```

`android/install.sh` does the whole setup before the app is installed: `pkg install -y yt-dlp ffmpeg nodejs` covers everything the downloads need, the Rust toolchain is added if it is missing, and the finished binary is copied to `$PREFIX/bin/ytdl-tui`.

On Android the app never downloads a `yt-dlp` or FFmpeg build, because the published ones need glibc. It uses the Termux packages and, if either is missing at startup, installs it for itself with `pkg install -y`. The dependencies panel then only appears when `pkg` itself fails. Update both with `pkg upgrade`.

`termux-setup-storage` is needed once if you want to save into shared folders such as `/sdcard/Download`.

### Cookies (optional)

Private, age-restricted and rate-limited videos need the cookies of a browser you are signed in to YouTube with. Press `c` in the app and pick the browser — the choice is used for both the metadata lookup and the download, and the log shows it as `Cookies: browser chrome`.

Without the UI:

```bash
YTDL_COOKIES_FROM_BROWSER=chrome ./target/release/YTDL-TUI   # chrome, chromium, firefox, brave, edge
YTDL_COOKIES=/path/to/cookies.txt ./target/release/YTDL-TUI  # an exported cookies file
```

With neither variable set, no cookies are read and your browser profile is never touched.

## Install and run

```bash
# from the project folder
cargo build --release
./target/release/YTDL-TUI        # YTDL-TUI.exe on Windows
```

`cargo run` works the same way during development. Pre-built Windows and Linux binaries are on the [Releases page](https://github.com/sairajKhilariArch/YTDL-TUI/releases).

On first start the app downloads its `yt-dlp` copy, so allow a moment and a network connection.

## The window

- **Top bar** — the eleven step chips on the left (the current step highlighted), and the `s stats`, `p prefs` and `m watch` chips on the right. The chips show the keys currently bound to them and are clickable.
- **Body** — the current step or panel.
- **Footer** — key hints for the current screen on the left; on the right the `cookies: …` chip and the clickable buttons for that screen (`back`, `fetch`, `all`, `none`, `continue`, `use folder`, `quit`, `exit`).
- **Status lines** — a note under the list for things that just happened, and a red line when `yt-dlp` returned an error.

`Esc` goes back one step, `Ctrl+C` quits. `h`, `c`, `p`, `s` and `m` open their panels from any screen that is not a text field.

## The eleven steps

| Step | Asks for |
| --- | --- |
| 1 Destination | where the files are saved |
| 2 Input | a link, several links, or a search term |
| 3 Select videos | which of the fetched items to download |
| 4 Folder layout | subfolders inside the destination |
| 5 Filename | an optional prefix for each file |
| 6 Extras | subtitles and chapters |
| 7 Container | MP4, MKV, WebM, or audio only |
| 8 Quality | resolution for video, bitrate for audio |
| 9 Codecs | video and audio codec (video containers only) |
| 10 Size | estimated size before committing |
| 11 Download | the queue, where the jobs run |

### 1 — Destination

| Key | Action |
| --- | --- |
| `↑` / `↓` | move through the subfolders |
| `→` | open the highlighted folder |
| `←` | go up one folder |
| `Enter` | use the folder shown in the title and continue |

`Enter` confirms the folder you are *in*, not the highlighted subfolder.

### 2 — Input

Type or paste one of:

- a video link — `https://www.youtube.com/watch?v=XXXXXXXXXXX`
- a playlist link — `https://www.youtube.com/playlist?list=XXXXXXXX`
- a channel link (the app expands it into the latest entries it can list)
- several links at once, separated by commas
- a plain search term such as `lofi hip hop` — the top results are listed for selection

`Enter` fetches the list. If the link cannot be read, a red line under the box shows the reason reported by `yt-dlp`; fix the link or update `yt-dlp` and press `Enter` again.

### 3 — Select videos

| Key | Action |
| --- | --- |
| `↑` / `↓` | move the cursor |
| `Space` | toggle the highlighted item |
| `v` | play the highlighted preview |
| `A` | select all |
| `N` | select none |
| `Enter` | continue with the selected items |
| `Esc` | back to input |

The preview panel beside the list shows a thumbnail for the highlighted item. Press `v` or click the panel to play the video in the built-in player, which runs mpv beside the terminal. mpv is found on `PATH` or next to the app; when it is missing the app downloads a managed copy on Windows. Playback never downloads a file. The player has volume (+/-), speed (+/-), quality selection, a progress bar you can click to seek, and previous/next buttons.

Every fetched item starts selected.

### 4 — Folder layout

- No subfolder (flat destination)
- By playlist title / channel name
- By uploader name
- By upload year
- A custom named subfolder — you type the name on the next screen, `Enter` continues

A single video has no playlist title, so that option falls back to the channel name.

### 5 — Filename

- Title only
- Batch number, `01 - Title`, counted in the order you selected the videos
- Upload date, `20240815_Title`

### 6 — Extras

- None
- Embed auto-generated English subtitles
- Embed chapters
- Both

Extras only appear when the file is finalised, so they need FFmpeg.

### 7 — Container

- **MP4, MKV, WebM** — video with audio, merged into one file
- **MP3, M4A, FLAC, OPUS** — audio only

MP4 holds H.264, H.265 or AV1 with AAC or MP3 audio; WebM holds VP9 or AV1 with Opus or Vorbis; MKV accepts every codec. Audio containers are converted at the bitrate chosen on the next step, and FLAC stays lossless.

### 8 — Quality

Video: the best available, or capped at 2160p (4K), 1440p (2K), 1080p (Full HD), 720p (HD), 480p or 360p.
Audio: the best rate, or 320, 256, 192 or 128 kbps.

### 9 — Codecs

Video containers ask for a video codec (any, H.264, H.265, VP9, AV1) and then an audio codec (any, AAC, Opus, MP3, Vorbis). Only codecs the chosen container can hold are listed. If nothing matches a filter, the next fallback in the format string is used instead of failing the download. Audio-only containers skip this step.

### 10 — Size

Each selected video is measured with `yt-dlp --simulate`, so one line per video appears with its approximate size and a running total while the rest are still being measured. `Enter` queues the batch from here — this is the last chance to step back and change the format.

### 11 — Download

Confirming on the size step queues every selected video and opens the queue (below).

## Queue

The header reads `Queue · 4 jobs · 2 running (max 3)`: jobs run in parallel up to that limit.

| Key | Action |
| --- | --- |
| `↑` / `↓` | move the cursor |
| `Enter` | pause a queued or running job, resume a paused one, retry a finished one |
| `v` | play the highlighted job: its file when it is done, otherwise the video link |
| `x` | cancel the highlighted job |
| `r` | retry it: it goes back into the queue where it sits |
| `k` / `j` | move it up / down the queue |
| `+` / `-` | one more / one fewer simultaneous download (1–6), kept for the next run |
| `Esc` | back to the quality step, to queue more videos |

Pausing or cancelling stops that job's `yt-dlp` process and keeps its partial `.part` file; resuming continues from it where the server honours range requests (YouTube does). The lower panel shows the highlighted job's own log, and every row carries its last progress line, its error, or the file it wrote.

The footer buttons do the same with the mouse: `pause`, `play`, `cancel`, `retry`, `up`, `down`, `-`, `+`, `back`.

Finished jobs are written to the history as they complete, so nothing is lost when the app closes. The queue itself lives only for the session.

## History

Press `h` (or click the `history` chip) to see everything the queue has finished, newest last. Each row shows `✓` for a file that was written or `✗` for a failed job, the title, the path (or the error) and how long ago it happened.

| Key | Action |
| --- | --- |
| type anything | filter by title, file path or folder |
| `↑` / `↓` | move the cursor |
| `Enter` | open the record's folder in your file manager |
| `Ctrl+P` | play the highlighted video: the downloaded file when it is still on disk, otherwise the original link |
| `Ctrl+R` | queue that download again with the settings it used |
| `Tab` | cycle the list between `all`, `downloaded` and `failed` |
| `Ctrl+T` | queue every failed download again |
| `Delete` | remove the record; the downloaded file is **not** touched |
| `Esc` | close |

The same actions are on the footer buttons. The title says what is being listed, for example `Search history · showing failed`. A record whose file has since been deleted says `file no longer on disk` but stays, so you can download it again.

History keeps the 500 most recent records in `history.json`; deleting that file only clears the list.

## Preferences, profiles and shortcuts

Press `p`. Everything here is saved to `prefs.json` beside the history file and survives restarts.

| Key | Action |
| --- | --- |
| `↑` / `↓` | move between settings |
| `←` / `→` | change the highlighted setting |
| `Enter` | open the row (folder picker, shortcuts, save profile) or apply the highlighted profile |
| `Delete` | remove the highlighted profile |
| `Esc` | close |

What it holds:

- **Download folder** — where every run starts. `Enter` opens the picker; `Esc` there cancels without changing it.
- **Format, resolution or bitrate, video codec, audio codec, extras** — the defaults the wizard starts with, so a frequent setup is not rebuilt each time.
- **Theme** — `Crimson`, `Ocean`, `Forest`, `Amber`, `Mono` or `Light`; panels, chips, hints and highlights all change colour.
- **Keyboard shortcuts** — opens the key editor described below.
- **Save as profile** — stores the current format, layout and extras under a name you type.

A profile keeps the container, quality, both codecs, extras, folder layout and filename prefix. Applying one sets all of those picks and makes them the preferred setup; saving under an existing name replaces that profile.

### Keyboard shortcuts

The editor lists the five panels that open from any screen: History, Cookies picker, Preferences, Download statistics and Watch list.

| Key | Action |
| --- | --- |
| `↑` / `↓` | move |
| `Enter` | start rebinding, then press the new key |
| `Delete` | put the highlighted action back on its default key |
| `Esc` | cancel a rebind, or go back |

A key only opens its panel where nothing is being typed, so letters still belong to text fields. A key another panel already uses is refused, with a note naming that panel.

## Watch list

Press `m` to see the channels and playlists you follow, and the uploads found since the last check.

| Key | Action |
| --- | --- |
| `↑` / `↓` | move through the list |
| `Enter` | check the highlighted feed, or tick the highlighted upload |
| `Space` | tick or untick an upload |
| `Tab` | switch between the feeds and the uploads of the highlighted feed |
| `a` | add a feed: type or paste a link, `Enter` saves it |
| `d` | download the ticked uploads |
| `x` / `Delete` | stop watching a feed, or forget a listed upload |
| `Esc` | close |

A check asks `yt-dlp` for the newest 20 entries of the feed, records their ids in `feeds.json` and reports only the ones it has not seen before. An upload stays listed until it is downloaded or forgotten, so a check while you were away never hides a video.

Checking only lists. Nothing downloads until you press `d`, and the batch uses the format, folder layout, prefix and extras currently chosen in the wizard. Uploads already in the history with their file on disk, or already in the queue, are marked `already downloaded` and skipped when the batch is queued.

## Statistics

Press `s`.

- **This session** — finished, failed and cancelled downloads, how many are running, the combined speed, the bytes transferred out of the total, and the time left for the slowest job.
- **Lifetime** — successful and failed totals plus bytes written, kept in `stats.json` and dated from the first recorded download.
- **Running now** — one line per job with its percentage, speed, transferred size, total size and remaining time.

Speed, transferred size and the remaining time come from `yt-dlp`'s own progress line, so they are as exact as the download reports.

## Mouse

Everything is clickable:

| Mouse | Action |
| --- | --- |
| Click a list row | highlight it |
| Click the highlighted row again | open it (folders) or confirm it (options) |
| Click a video row | toggle its checkbox and move the cursor there |
| Click a button at the bottom right | `back`, `fetch`, `all`, `none`, `continue`, `use folder`, `quit`, `exit` |
| Click a chip in the top bar | open statistics, preferences or the watch list (the letter shown is its current key) |
| Scroll wheel | move through the list, or scroll the log while downloading |
| Scroll bar | click or drag it to move through a long list |
| Right-click | go back one step (never while downloading) |

Hovering highlights a row or button, so you can see what a click will do.

## Files and settings

Downloads are written as:

```
<destination>/<optional subfolder>/<optional prefix><video title>.<mp4|mkv|webm|mp3|m4a|flac|opus>
```

Existing files are never overwritten; a batch skips what is already there.

| File | Contents |
| --- | --- |
| `history.json` | finished jobs, 500 most recent |
| `prefs.json` | defaults, theme, key bindings, profiles, parallel limit |
| `feeds.json` | watch list and the uploads already seen |
| `stats.json` | lifetime counters |

They all live in `~/.local/share/ytdl-tui` on Linux and macOS (`$XDG_DATA_HOME` is honoured), and in `%APPDATA%\YTDL-TUI` on Windows.

## Troubleshooting

### Nothing appears after pressing Enter on a link

The input screen shows the exact reason in red instead of an empty list. Common causes:

- **Private, age-restricted or removed video** — needs cookies: press `c` and pick the browser you are signed in with.
- **Wrong link** — `youtu.be/…`, `watch?v=…` and `playlist?list=…` all work; a truncated link does not.
- **Outdated `yt-dlp`** — run `yt-dlp -U` and retry.
- **No network** — check that `yt-dlp -F "<your link>"` works by itself.

### "Could not start yt-dlp"

The app had no runnable `yt-dlp` and its own download failed:

1. Check the network and restart — the app fetches the latest release next to the executable.
2. If that stays blocked, install `yt-dlp` on `PATH`; the app uses it as a fallback.
3. Delete a broken copy next to the app so it is fetched again on the next start.

### Downloads finish instantly with no files

Read the log panel: `yt-dlp` writes the real error there. The usual ones are a missing FFmpeg, an unwritable destination folder, or a format that does not exist for that video (try the best available quality).

### "HTTP Error 403: Forbidden" while downloading

YouTube periodically rejects the default player client and the download stops part-way. The app already handles it: a failed item is retried up to three times, first through other YouTube clients (`android_vr`, `tv`, `web_safari`), then as a bare download: the best single file it can get, with nothing merged, converted or embedded. A `429` or bot check waits a few seconds before the next attempt, because those blocks are transient. Watch the log for `retry 1/3` … `retry 3/3` and the final `Done:` or `Failed:` line.

### "Sign in to confirm you're not a bot" or "HTTP Error 429"

This comes from YouTube, not from a broken install: the IP address is rate limited, so YouTube answers with its bot check instead of the video.

1. **Wait.** A `429` usually clears within minutes to an hour.
2. **Use the cookies of a signed-in browser.** Press `c` in the app and pick that browser, or set `YTDL_COOKIES_FROM_BROWSER=chrome` / `YTDL_COOKIES=/path/cookies.txt` before starting. See [Cookies](#cookies-optional).

### "No supported JavaScript runtime could be found"

Install [Deno](https://deno.com) (or Node/Bun) so the app can pass it to `yt-dlp`; without one, some formats are missing.

### A "dependencies" panel appears at startup

One or more of `yt-dlp`, FFmpeg and a JavaScript runtime could not be found or downloaded. The panel names each one, what it is for, and the command that installs it; on Windows that is `winget install yt-dlp`, `winget install Gyan.FFmpeg` and `winget install DenoLand.Deno`. Install what you need, restart the app, and the panel stays away.

### It exits at once saying it "needs a real terminal"

The interface needs a console it can draw on and read keys from. A pipe, a redirect (`YTDL-TUI > log.txt`) or a wrapper that captures output makes it exit with that message and status 1 instead of waiting for input that can never arrive. Run it directly in Windows Terminal, PowerShell, cmd or any other console.

### "FFmpeg is not installed" while downloading

The job stops at once and names the problem rather than retrying: separate video and audio streams cannot be merged without FFmpeg. Install it (see [Before you start](#before-you-start)), open a new terminal so the new `PATH` is used, then press `r` on the job. What was already downloaded is kept, and `--continue` resumes it.

### MP3 conversion, subtitles or chapters fail

FFmpeg must be on `PATH` and be a full build: `ffmpeg -version` and `ffmpeg -encoders | grep mp3`.

### The log shows WARN lines

Those are `yt-dlp` warnings (an outdated `yt-dlp`, no JavaScript runtime, a missing subtitle track). They do not stop the download; only `ERR:` lines are real failures.

### A whole playlist downloads although one video was chosen

Paste the plain video link (`watch?v=…` without `&list=…`). The app always downloads item by item and passes `--no-playlist`, so the result matches what you confirmed on step 3.

### Characters look garbled in filenames

Filenames come from the video titles. Use a custom subfolder to keep things tidy, or rename files afterwards; the app intentionally keeps the original titles.

## Notes

- Downloads never overwrite existing files; re-running a batch skips what already exists.
- `yt-dlp` does the actual downloading, so keeping it current fixes most failures — the app refreshes its own copy daily.
- Only download content you have the right to download, and respect the terms of service of the sites you use.
