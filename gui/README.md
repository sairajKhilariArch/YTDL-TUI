# YTDL GUI

The same downloader as the terminal app, in a desktop window. It is built with
[Slint](https://slint.dev) so the whole thing stays Rust: no Node, no web view,
no JS.

```sh
cd gui
cargo run
```

The window opens at once; finding (or fetching) `yt-dlp` and FFmpeg happens on a
background thread, and anything queued meanwhile waits for it.

## What it shares with the terminal app

The window is the only new part. Everything it does comes from the library that
the TUI binary also uses:

| Shared code | Used for |
| --- | --- |
| `engine` | finding yt-dlp, FFmpeg and the JS runtime, downloading them when missing, the cookie flags, and reading yt-dlp's progress and log output |
| `queue` | the worker pool, cancel, retry and the per-job log |
| `formats` | turning "1080p" / "audio only" into the same yt-dlp arguments the wizard produces |
| `history` | writing finished jobs to the same history file |
| `prefs` | the download folder (edited in the window and saved back) and the worker count |
| `stats` | the byte/speed/ETA numbers behind the progress bar |

A download started in the window therefore behaves exactly like one started in
the terminal, and shows up in the same history.

## Layout

```
gui/
├── build.rs        compiles ui/app.slint at build time
├── ui/app.slint    the window: link, quality, folder, progress, queue
└── src/main.rs     wires the callbacks to the shared engine and polls the queue
```

The folder field is the same `prefs.default_dir` the terminal app writes, so
changing it in one front end changes it for the other.

## Shipping

Every push to the `gui` branch runs the same release workflow as `main`, side by
side and in its own concurrency group. Branch builds are tagged
`gui-v<version>-<short sha>`, so each commit gets its own pre-release and never
collides with a version published from `main`; the version bump of `Cargo.toml`
and the site deployment stay `main`'s business.

Each of those releases carries the same assets as a `main` release, including
`YTDL-GUI-Windows-x86_64.exe` (built on `windows-latest`) and its checksum. The
website lists stable releases in the main grid and the last few branch builds
under "GUI branch builds", labelling the GUI binary "Desktop window (Slint)".

## Limits

- Only the common choices are offered (best, 1080p, 720p, 480p, MP3). The
  terminal app still has the full format table.
- No playlist mode, watch list or history browser yet; the window handles single
  links.
- The queue list is read-only apart from Cancel and Retry, which act on the
  selected row (or the first running / finished job when nothing is selected).
- Rows show the link until yt-dlp reports the real title.
