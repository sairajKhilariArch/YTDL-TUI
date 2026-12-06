# YTDL-TUI

A terminal user interface (TUI) for downloading YouTube videos and playlists, built in Rust. Shared under a source-available, non-modifiable license for educational use.

## Features

- Interactive TUI built with Ratatui and Crossterm
- Paste a **single video URL**, a **playlist URL**, several URLs at once (comma separated), or a plain search term
- Batch select individual videos or download entire playlists (`Space` toggle, `A` all, `N` none)
- **Download queue**: several videos can be queued at once, up to six download in parallel, and any job can be paused, resumed, canceled, retried or moved up and down the queue
- **History** (`h`): every finished job is recorded in `~/.local/share/ytdl-tui/history.json`, with a search filter, a downloaded/failed filter, re-download (one entry or every failed one at once), opening the download folder, and removing a record without deleting the file
- Customizable folder structures (by playlist/channel, uploader, upload year, or a custom name)
- Filename prefix options (batch track numbers, upload dates)
- Subtitle and chapter embedding options
- Seven output formats: **MP4, MKV and WebM** video plus **MP3, M4A, FLAC and Opus** audio, with resolution, video codec and audio codec choices, and an estimated file size before anything is downloaded
- **Preferences** (`p`): default download folder, preferred format, quality, codecs and extras, five colour themes, remappable keyboard shortcuts and named download profiles
- **Watch list** (`m`): favourite channels and playlists checked for new uploads; the new videos are downloaded only when you ask, and files already on disk are skipped instead of fetched twice
- **Download statistics** (`s`): live speed, transferred and total size, time left, and both session and lifetime success/failure totals
- Themed, keyboard-first interface: a step bar, scrollable lists with item counters, option screens that explain each choice, and both a per-file and a batch progress bar with a live session log
- **Mouse control**: click a row to highlight it and click it again to open or confirm, click the buttons at the bottom right, click the `s stats`, `p prefs` and `m watch` chips in the top bar, scroll lists and the log with the wheel, hover to see what is clickable, and right-click to go back
- **Locates `yt-dlp` automatically** — next to the app, in the working folder, or on `PATH` — and downloads it on first run when it is missing
- Clear error messages when a link cannot be read or a download fails, instead of an empty screen
- Automatic retries: when YouTube rejects a download (the `HTTP Error 403` it now returns for the default client), the item is retried through other player clients and finally as a bare download, so one rejected request does not end the batch

## Requirements

- **FFmpeg** on your `PATH` (required for merging video/audio, thumbnail embedding, MP3 conversion, subtitles and chapters)
- **yt-dlp** — handled for you: the app keeps its own copy next to the executable and refreshes it once a day, because YouTube rejects downloads from outdated builds (`HTTP 403`). A copy on your `PATH` is only used when the app cannot fetch one.
- Python 3 is only needed if you use the script build of `yt-dlp` that the app downloads on Linux/macOS.
- **A JavaScript runtime** for YouTube's player challenges: `deno`, `node` or `bun` on your `PATH`, detected and passed to `yt-dlp` automatically. Without one, some formats are unavailable.
- Optional: when YouTube answers with *Sign in to confirm you're not a bot* or `HTTP Error 429`, press `c` in the app (or click the `cookies: …` chip) and pick the browser you are signed in to YouTube with; `YTDL_COOKIES_FROM_BROWSER=firefox` / `YTDL_COOKIES=/path/cookies.txt` do the same without the UI.

Detailed setup, step-by-step usage and troubleshooting: **[How to Use & Prerequisites](USAGE.md)**.

## Build and run

```bash
cargo build --release
./target/release/YTDL-TUI
```

## Automated releases

Every push to `main` runs [`.github/workflows/release.yml`](.github/workflows/release.yml), which:

1. takes the version from `Cargo.toml` (bumping the patch number when that version is already tagged),
2. builds the Linux and Windows binaries and their SHA-256 checksums,
3. publishes a GitHub release `vX.Y.Z` with those assets and generated release notes,
4. writes the new version into `index.html` and deploys the page.

Commits made by the workflow carry `[skip ci]`, so they never trigger another release.

One-time setup: enable **Settings → Pages → Source: GitHub Actions** in the repository so the page deployment can run. Until it is enabled the workflow still publishes the release and commits the updated page, and skips the deployment with a notice.

## Quick troubleshooting

| Symptom | Fix |
| --- | --- |
| Videos never appear after Enter | Read the red status line on the input screen; it shows the exact `yt-dlp` error. Usually a wrong/private link, an outdated `yt-dlp`, or a missing network connection. |
| "Could not start yt-dlp" | The app's own copy is missing or not executable. Let it download one at startup, or install `yt-dlp` on your `PATH` and it will fall back to that. |
| Downloads fail at merging / MP3 conversion | Install FFmpeg and make sure `ffmpeg -version` works. |
| 403 / "Sign in to confirm you're not a bot" | YTDL-TUI already retries the item through other YouTube clients. If it still fails, update `yt-dlp` (`yt-dlp -U`) — YouTube changes often, and an outdated binary is the usual cause. |

## Releases

Pre-compiled binaries for **Windows** and **Linux Ubuntu** are available on the repository's [Releases page](https://github.com/sairajKhilariArch/YTDL-TUI/releases).

## License

Shared under a source-available, non-modifiable educational license. See [LICENSE](LICENSE) for details.
