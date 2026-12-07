# YTDL GUI

The same downloader as the terminal app, in a desktop window. It is built with
[Slint](https://slint.dev) so the whole thing stays Rust: no Node, no web view,
no JS.

```sh
cd gui
cargo run
```

## What it shares with the terminal app

The window is the only new part. Everything it does comes from the library that
the TUI binary also uses:

| Shared code | Used for |
| --- | --- |
| `engine` | finding yt-dlp, FFmpeg and the JS runtime, downloading them when missing, the cookie flags, and reading yt-dlp's progress and log output |
| `queue` | the worker pool, cancel, retry and the per-job log |
| `formats` | turning "1080p" / "audio only" into the same yt-dlp arguments the wizard produces |
| `history` | writing finished jobs to the same history file |
| `prefs` | the saved download folder and worker count |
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

## Limits

- Only the common choices are offered (best, 1080p, 720p, 480p, MP3). The
  terminal app still has the full format table.
- No playlist mode, watch list or history browser yet; the window handles single
  links.
- The queue list is read-only apart from Cancel and Retry, which act on the
  selected row (or the first running / finished job when nothing is selected).
