# YTDL-TUI Usage Guide & Prerequisites

This guide covers everything required to run **YTDL-TUI**, from system dependencies to a full download, plus fixes for the most common failure cases.

---

## 1. Prerequisites

Before running **YTDL-TUI**, make sure you have the following system dependencies installed.

### 1.1 FFmpeg (required for merging & post-processing)

`yt-dlp` and this application require **FFmpeg** to merge separate video/audio streams, convert to MP3, and embed chapters, subtitles and thumbnails.

- **Linux (Ubuntu/Debian):**
  ```bash
  sudo apt update && sudo apt install -y ffmpeg
  ```
- **Linux (Fedora):**
  ```bash
  sudo dnf install -y ffmpeg
  ```
- **macOS (Homebrew):**
  ```bash
  brew install ffmpeg
  ```
- **Windows:** download a build from <https://ffmpeg.org/download.html>, extract it, and add its `bin` folder to your `PATH`.

Verify the install:

```bash
ffmpeg -version
```

### 1.2 yt-dlp (managed for you)

You do **not** have to install `yt-dlp`, and you should not have to keep one updated. On every start YTDL-TUI uses its own copy, `yt-dlp` (`yt-dlp.exe` on Windows) next to the `YTDL-TUI` executable:

1. If that copy is missing, un-runnable, or more than a day old, the app downloads the latest release over it, marks it executable and verifies it runs.
2. If the download fails (offline, blocked network), the existing copy is used.
3. Only when the app has no usable copy at all does it fall back to `yt-dlp` on your `PATH`.

The app never modifies a system-installed `yt-dlp`. The exact binary in use is printed at startup (`Using yt-dlp: …`) and again in the download log.

Why it matters: YouTube regularly rejects downloads from outdated `yt-dlp` builds with `HTTP Error 403: Forbidden`. Running an apt/distro build that is a few months old is the most common reason a download starts and then fails.

Manual install (optional, recommended for long-term use):

```bash
# Linux / macOS
sudo curl -L https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp -o /usr/local/bin/yt-dlp
sudo chmod a+rx /usr/local/bin/yt-dlp

# Windows (PowerShell)
winget install yt-dlp
```

Keep `yt-dlp` up to date — YouTube changes frequently and an outdated binary fails with errors such as *"Sign in to confirm you're not a bot"*:

```bash
yt-dlp -U
```

### 1.3 Python 3 (Linux/macOS only, conditional)

The `yt-dlp` binary that YTDL-TUI downloads on Linux and macOS is a Python zipapp. If `python3` is missing, that binary will not run — install it (`sudo apt install -y python3`) or install `yt-dlp` through your package manager instead. On Windows the downloaded `yt-dlp.exe` needs nothing extra.

---

## 2. Build and start

```bash
# from the project folder
cargo build --release
./target/release/YTDL-TUI        # YTDL-TUI.exe on Windows
```

For development, `cargo run` works the same way. Pre-built binaries are on the [Releases page](https://github.com/sairajKhilariArch/YTDL-TUI/releases).

---

## 3. Step-by-step usage

The TUI has eleven steps, shown as tabs across the top. `Esc` goes back one step, `Ctrl+C` quits at any time. `c`, `p`, `s` and `m` open the cookies picker, preferences, download statistics and watch list from any screen that is not a text field (the `cookies: …` chip in the footer shows the current choice and opens it too). All four keys can be changed on the preferences screen.

Everything is clickable with the mouse as well:

| Mouse | Action |
| --- | --- |
| Click a list row | Highlight it |
| Click the highlighted row again | Open it (folders) or confirm it (options) |
| Click a video row | Toggle its checkbox and move the cursor there |
| Click a button at the bottom right | `back`, `fetch`, `all`, `none`, `continue`, `use folder`, `quit`, `exit` |
| Click a chip in the top bar | Open download statistics, preferences or the watch list (the letter shown is its current key) |
| Scroll wheel | Move through the list, or scroll the session log while downloading |
| Right-click | Go back one step (never while downloading) |

Hovering over a row or button highlights it, so you can see what a click will do.

### Step 1 — Destination

Browse folders, then confirm where files are saved.

| Key | Action |
| --- | --- |
| `↑` / `↓` | Move through subfolders |
| `→` | Open the highlighted subfolder |
| `←` | Go up one folder |
| `Enter` | Use the **currently shown folder** as the destination and continue |

The current folder is printed in the panel title. Enter confirms it — it does not open the highlighted subfolder (that is `→`).

### Step 2 — Input

Type or paste one of:

- a **video URL** — `https://www.youtube.com/watch?v=XXXXXXXXXXX`
- a **playlist URL** — `https://www.youtube.com/playlist?list=XXXXXXXX`
- a **channel URL** (the app expands it into the latest entries it can list)
- **several URLs at once**, separated by commas
- a plain **search term** (e.g. `lofi hip hop`) — the top 15 results are listed for selection

Press `Enter` to fetch the list. A red status line appears under the input box if the link cannot be read, with the reason reported by `yt-dlp`; fix the link or update `yt-dlp`, then press `Enter` again.

### Step 3 — Select videos

| Key | Action |
| --- | --- |
| `↑` / `↓` | Move the cursor |
| `Space` | Toggle the highlighted item |
| `A` | Select all |
| `N` | Select none |
| `Enter` | Continue with the selected items |
| `Esc` | Back to the input screen |

Every fetched item starts selected.

### Step 4 — Folder structure

- No subfolder (flat destination)
- Organize by playlist title / channel name
- Organize by uploader name
- Organize by upload year
- Create a custom named subfolder (you type the name on the next screen)

Each item is downloaded individually, so for a single video "playlist title / channel name" falls back to the channel name.

### Step 5 — File prefix

- None (title only)
- Batch track number (`01 - Title`) — numbered in the order of your selection
- Upload date (`20240815_Title`)

### Step 6 — Extras

- None
- Embed auto-generated English subtitles
- Embed video chapters
- Both of the above

### Step 7 — Format

- `MP4`, `MKV` or `WebM` — video with audio, merged into one file
- `MP3`, `M4A`, `FLAC` or `OPUS` — audio only

MP4 holds H.264, H.265 and AV1 with AAC or MP3 audio, WebM holds VP9 or AV1 with Opus or Vorbis, and MKV accepts every codec. Audio formats are converted at the bitrate chosen on the next step; FLAC stays lossless.

### Step 8 — Quality

For video: `Best available` up to 8K, or cap it at `2160p (4K)`, `1440p (2K)`, `1080p (Full HD)`, `720p (HD)`, `480p` or `360p`.
For audio: `Best available` (VBR) or `320 / 256 / 192 / 128 kbps`.

### Step 9 — Codecs

Pick the video codec (`Any codec`, H.264, H.265, VP9, AV1) and then the audio codec (`Any codec`, AAC, Opus, MP3, Vorbis). Only the codecs the chosen container can actually hold are listed. If no stream matches a filter, the next fallback is used instead of failing the download.

### Step 10 — Estimated size

Every selected video is measured with `yt-dlp --simulate`, so the screen shows one line per video with its approximate size and a running total while the rest are still being measured. `Enter` queues the batch from here — this is the last chance to go back and change the format.

### Step 11 — Queue

Confirming on the size step queues every selected video and opens the queue. The panel header reads `Queue · 4 jobs · 2 running (max 3)`: jobs run in parallel up to that limit.

| Key | Action |
| --- | --- |
| `↑` / `↓` | Move the cursor |
| `Enter` | Pause a queued or running job, resume a paused one, retry a finished one |
| `x` | Cancel the highlighted job |
| `r` | Retry it, which puts it back at the end of the queue |
| `k` / `j` | Move it up / down the queue |
| `+` / `-` | One more / one fewer simultaneous download (1–6) |
| `Esc` | Back to the quality step, to queue more videos |

Pausing or canceling stops that job's `yt-dlp` process and keeps its partial `.part` file; resuming continues from it when the server honours range requests (YouTube does). The lower panel shows the highlighted job's own log, and every job row shows its last progress line, its error, or the file it wrote.

The footer buttons do the same with the mouse: `pause`, `cancel`, `retry`, `up`, `down`, `-`, `+`, `back`.

### History and library

Press `h` from any screen (or click the `history` chip) to see everything the queue has finished, newest last. Each row shows `✓` for a file that was written or `✗` for a failed job, the title, the path (or the error), and how long ago it happened.

| Key | Action |
| --- | --- |
| Type anything | Filter by title, file path or folder |
| `↑` / `↓` | Move the cursor |
| `Enter` | Open the record's download folder in your file manager |
| `Ctrl+R` | Queue that download again, with the settings it used |
| `Tab` | Cycle the list between `all`, `downloaded` and `failed` records |
| `Ctrl+T` | Queue every failed download in the history again |
| `Delete` | Remove the record; the downloaded file is **not** touched |
| `Esc` | Close |

The same actions are on the footer buttons (`open folder`, `re-download`, `retry failed`, `filter`, `remove`, `close`). The panel title shows which records are being listed, for example `Search history · showing failed`. If a recorded file has since been deleted, its row says `file no longer on disk` while the record stays, so you can re-download it.

History is stored in `~/.local/share/ytdl-tui/history.json` (`%APPDATA%\YTDL-TUI` on Windows, `$XDG_DATA_HOME` when set) and keeps the most recent 500 records. Deleting that file only clears the list.

### Preferences, profiles and shortcuts

Press `p` to open the preferences screen. Everything on it is saved to `prefs.json` beside the history file, so it survives restarts.

| Key | Action |
| --- | --- |
| `↑` / `↓` | Move between settings |
| `←` / `→` | Change the highlighted setting |
| `Enter` | Open the row (folder picker, shortcuts, save profile) or apply the highlighted profile |
| `Delete` | Remove the highlighted profile |
| `Esc` | Close |

What it holds:

- **Download folder** — the folder every run starts in. `Enter` opens the folder picker; `Esc` there cancels without changing it.
- **Format, resolution, video codec, audio codec, extras** — the defaults the wizard starts with, so a frequent setup is not rebuilt each time.
- **Theme** — `Crimson`, `Ocean`, `Forest`, `Amber` or `Mono`. Panels, chips, hints and highlights all change colour.
- **Keyboard shortcuts** — opens the key editor (below).
- **Save as profile** — stores the current format, layout and extras under a name you type.

A profile keeps the container, quality, both codecs, extras, folder layout and filename prefix. Applying one sets all of those picks and makes them the preferred setup; saving under an existing name replaces that profile.

### Keyboard shortcuts

`p` → **Keyboard shortcuts** lists the five panels that open from any screen: History, Cookies picker, Preferences, Download statistics and Watch list.

| Key | Action |
| --- | --- |
| `↑` / `↓` | Move |
| `Enter` | Start rebinding, then press the new key |
| `Delete` | Put the highlighted action back on its default key |
| `Esc` | Cancel a rebind, or go back |

A key only opens its panel where nothing is being typed, so letters still belong to text fields. A key that another panel already uses is refused, with a note naming that panel.

### Watch list

Press `m` to see the channels and playlists you follow and the uploads found since the last check.

| Key | Action |
| --- | --- |
| `↑` / `↓` | Move through the list |
| `Enter` | Check the highlighted feed, or tick the highlighted upload |
| `Space` | Tick or untick an upload |
| `Tab` | Switch between the feeds and the uploads of the highlighted feed |
| `a` | Add a feed: type or paste a link, then `Enter` saves it |
| `d` | Download the ticked uploads |
| `x` / `Delete` | Stop watching a feed, or forget a listed upload |
| `Esc` | Close |

A check asks `yt-dlp` for the newest 20 entries of the feed, records their ids in `feeds.json` and reports only the ones it has not seen before. An upload stays listed until it is downloaded or forgotten, so a check that runs while you are away never hides a video.

Checking only lists; nothing downloads until you press `d`. Uploads that are already in the history with their file on disk, or already in the queue, are marked `already downloaded` and skipped when the batch is queued. Downloads use the format, folder layout, prefix and extras currently chosen in the wizard.

### Download statistics

Press `s` for the statistics panel.

- **This session** — finished, failed and canceled downloads, how many are running, the combined speed, the bytes transferred out of the total, and the time left for the slowest job.
- **Lifetime** — successful and failed totals plus the bytes written, kept in `stats.json` and dated from the first recorded download.
- **Running now** — one line per job with its percentage, speed, transferred size, total size and remaining time.

Speed, transferred size and the estimate come from `yt-dlp`'s own progress line, so they are as precise as the download reports.

### Output naming

Files are written as:

```
<destination>/<optional subfolder>/<optional prefix><video title>.<mp4|mkv|webm|mp3|m4a|flac|opus>
```

---

## 4. Troubleshooting

### Nothing appears after pressing Enter on a link

The input screen now shows the exact reason in red instead of an empty list. Common causes:

- **Private, age-restricted or removed video** — `yt-dlp` needs cookies for these. Export your browser cookies and run the app after setting `YTDLP_COOKIES`, or download the file in a browser instead.
- **Wrong URL** — a `youtu.be` link, a `watch?v=` link or a full `playlist?list=` link all work; a truncated link does not.
- **Outdated `yt-dlp`** — run `yt-dlp -U` and retry.
- **No network / blocked network** — check that `yt-dlp` itself works: `yt-dlp -F "<your URL>"`.

### "Could not start yt-dlp"

The app had no runnable `yt-dlp` and its own download failed:

1. Check your network, then restart YTDL-TUI — it downloads the latest release next to the executable on start.
2. If the automatic download stays blocked, install `yt-dlp` on your `PATH` (see 1.2); the app uses that as a fallback.
3. Delete a broken copy next to the app so it is downloaded again on the next start.

### Downloads finish instantly with no files

Check the console panel: `yt-dlp` writes the real error there. The usual ones are a missing FFmpeg (`ffmpeg not found`), an unwritable destination folder, or a format that does not exist for that video (try `Best Available`).

### "HTTP Error 403: Forbidden" while downloading

YouTube periodically rejects the default player client, and the download stops part-way through. YTDL-TUI already handles this: a failed item is retried up to three times — first through other YouTube clients (`android_vr`, `tv`, `web_safari`), then as a bare download with no thumbnail, subtitle or chapter embedding. A `429` or bot-check answer waits a few seconds before the next attempt, because those blocks are transient. Watch the log for `retry 1/3` … `retry 3/3` and the final `Done:` or `Failed:` line.

### "Sign in to confirm you're not a bot" / "HTTP Error 429: Too Many Requests"

This one comes from YouTube, not from a broken install: the IP address is being rate limited, so YouTube answers with its bot check instead of the video. No setting in the TUI can get around it on its own. Two things do help:

1. **Wait.** A `429` usually clears within minutes to an hour; videos that downloaded earlier will download again.
2. **Use the cookies from your browser**, where you are already signed in to YouTube. The easiest way is inside the app: press `c` (or click the `cookies: none` chip in the footer) and pick that browser. The session log then shows `Cookies: browser chrome`, and the choice is used for both the metadata lookup and the download. Without the UI:
```bash
YTDL_COOKIES_FROM_BROWSER=chrome ./target/release/YTDL-TUI   # or firefox, brave, edge
YTDL_COOKIES=/path/to/cookies.txt ./target/release/YTDL-TUI  # an exported cookies file
```

The app passes that straight to `yt-dlp` as `--cookies-from-browser` or `--cookies`, for the metadata lookup and for the download. With neither variable set, no cookies are read and your browser profile is never touched; the choice appears in the session log as `Cookies: browser chrome`.

### "No supported JavaScript runtime could be found"

Newer `yt-dlp` builds need a JavaScript runtime to solve YouTube's player challenges. Without one, some formats are missing and downloads can fail. YTDL-TUI looks for `deno`, `node` or `bun` on your `PATH` and passes the first one it finds to `yt-dlp`; the startup output shows it as `JS runtime: deno (/usr/bin/deno)`. Install [Deno](https://deno.com) if that line says none was found.

If every attempt still fails, the local `yt-dlp` is almost certainly too old — run `yt-dlp -U` (or reinstall the latest release binary) and try again.

### MP3 or subtitle/chapter embedding fails

FFmpeg must be on `PATH` and must be a full build. Verify with `ffmpeg -version` and `ffmpeg -encoders | grep mp3`.

### The log shows yellow WARN lines

They are `yt-dlp` warnings (an outdated `yt-dlp`, no JavaScript runtime, a missing subtitle track). They do not stop the download; only `ERR:` lines are real failures.

### A video downloads its whole playlist

Paste the plain video URL (`watch?v=…` without `&list=…`). YTDL-TUI always downloads items individually and passes `--no-playlist`, so selection stays exactly what you confirmed on step 3.

### Characters look garbled in filenames

Filenames come straight from the video titles. Use a custom subfolder to keep things tidy, or rename files afterwards — the app intentionally keeps the original titles.

---

## 5. Notes

- Downloads never overwrite existing files; re-running a batch skips files that already exist.
- `yt-dlp` is the component that actually downloads: keeping it current fixes most failures.
- Only download content you have the right to download, and respect the terms of service of the site you use.
