//! The desktop window. Everything below the UI is the code the terminal app
//! uses: the same engine, the same queue, the same history and preferences, and
//! the same format choices. Slint only draws it.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::thread;
use std::time::Duration;

use ytdl_tui::{engine, formats, history, prefs, queue};

slint::include_modules!();

/// The window's five quality choices, as indices into the wizard's tables:
/// MP4 at 1080p/720p/480p is container 0, "audio only" is container 3 (MP3).
fn choice(index: i32) -> formats::Choice {
    match index {
        1 => formats::Choice {
            container: 0,
            quality: 3,
            ..Default::default()
        },
        2 => formats::Choice {
            container: 0,
            quality: 4,
            ..Default::default()
        },
        3 => formats::Choice {
            container: 0,
            quality: 5,
            ..Default::default()
        },
        4 => formats::Choice {
            container: 3,
            quality: 0,
            ..Default::default()
        },
        _ => formats::Choice::default(),
    }
}

/// The saved folder when it still exists, else `~/Downloads/YTDL`.
fn folder_for(settings: &prefs::Prefs) -> PathBuf {
    if !settings.default_dir.is_empty() {
        let saved = PathBuf::from(&settings.default_dir);
        if saved.is_dir() {
            return saved;
        }
    }
    for var in ["USERPROFILE", "HOME"] {
        if let Some(home) = std::env::var_os(var) {
            return PathBuf::from(home).join("Downloads").join("YTDL");
        }
    }
    std::env::temp_dir().join("YTDL")
}

/// The rows the list shows, the furthest-along running job and how many are
/// running. Job ids stay stable, so a row never belongs to another download.
fn snapshot(tracks: &queue::Queue) -> (Vec<JobRow>, f32, usize) {
    let Ok(state) = tracks.lock() else {
        return (Vec::new(), 0.0, 0);
    };
    let mut rows = Vec::with_capacity(state.jobs.len());
    let mut running = 0;
    let mut furthest = 0.0f32;
    for job in state.jobs.iter() {
        let progress = job.progress.lock().map(|slot| *slot).unwrap_or_default();
        if job.state == queue::JobState::Running {
            running += 1;
            furthest = furthest.max(progress.percent as f32);
        }
        let detail = match job.state {
            queue::JobState::Running => format!("{:.1}%", progress.percent),
            _ => job.summary(),
        };
        rows.push(JobRow {
            title: job.spec.title.clone().into(),
            state: job.state.label().into(),
            detail: detail.into(),
        });
    }
    (rows, furthest / 100.0, running)
}

fn state_at(tracks: &queue::Queue, index: usize) -> Option<queue::JobState> {
    let state = tracks.lock().ok()?;
    state.jobs.get(index).map(|job| job.state)
}

fn find(tracks: &queue::Queue, want: impl Fn(queue::JobState) -> bool) -> Option<usize> {
    let state = tracks.lock().ok()?;
    state.jobs.iter().position(|job| want(job.state))
}

/// Stores every job that reached a final state since the last look, so the
/// history file matches what the queue did - exactly what the TUI does.
fn record_finished(tracks: &queue::Queue, recorded: &RefCell<Vec<(usize, queue::JobState)>>) {
    let mut fresh: Vec<(usize, queue::JobState, history::Entry)> = Vec::new();
    {
        let Ok(state) = tracks.lock() else {
            return;
        };
        for job in state.jobs.iter() {
            if !job.state.is_terminal() {
                continue;
            }
            if recorded
                .borrow()
                .iter()
                .any(|(id, what)| *id == job.id && *what == job.state)
            {
                continue;
            }
            fresh.push((
                job.id,
                job.state,
                history::Entry {
                    title: job.spec.title.clone(),
                    url: job.spec.url.clone(),
                    dir: job.spec.dir.display().to_string(),
                    template: job.spec.template.clone(),
                    format: job.spec.format.clone(),
                    bitrate: job.spec.bitrate.clone(),
                    container: job.spec.container.clone(),
                    audio_format: job.spec.audio_format.clone(),
                    extras: job.spec.extras,
                    ok: job.state == queue::JobState::Done,
                    path: job
                        .output
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_default(),
                    error: job.error.clone(),
                    when: history::now(),
                },
            ));
        }
    }

    if fresh.is_empty() {
        return;
    }
    let mut entries = history::load();
    for (id, what, entry) in fresh {
        recorded.borrow_mut().push((id, what));
        entries.push(entry);
    }
    history::save(&entries);
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = MainWindow::new()?;

    let settings = prefs::load();
    let folder = folder_for(&settings);
    ui.set_folder(folder.display().to_string().into());

    let tracks = queue::new_queue(settings.workers);
    // Resolving the tools can download yt-dlp, which takes a while on a fresh
    // machine: do it off the UI thread so the window is up straight away. Jobs
    // queued meanwhile simply wait for the supervisor to start.
    {
        let tracks = tracks.clone();
        thread::spawn(move || {
            let ytdlp = engine::ensure_ytdlp_exists();
            engine::ensure_ffmpeg();
            queue::start_supervisor(tracks, ytdlp);
        });
    }

    let selected = Rc::new(RefCell::new(usize::MAX));
    let recorded = Rc::new(RefCell::new(Vec::new()));
    let weak = ui.as_weak();

    {
        let weak = weak.clone();
        ui.on_folder_changed(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let dir = ui.get_folder().to_string();
            let mut latest = prefs::load();
            if latest.default_dir != dir {
                latest.default_dir = dir.clone();
                prefs::save(&latest);
                ui.set_note(format!("New downloads start in {dir}").into());
            }
        });
    }

    {
        let weak = weak.clone();
        let tracks = tracks.clone();
        ui.on_download(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let link = ui.get_link().to_string().trim().to_string();
            if link.is_empty() {
                return;
            }
            let folder = PathBuf::from(ui.get_folder().to_string());
            if let Err(err) = std::fs::create_dir_all(&folder) {
                ui.set_note(format!("Cannot use {}: {err}", folder.display()).into());
                return;
            }
            let picked = choice(ui.get_quality_index());
            let plan = formats::plan(picked);
            queue::enqueue(
                &tracks,
                vec![queue::JobSpec {
                    title: link.clone(),
                    url: link,
                    dir: folder.clone(),
                    template: "%(title)s.%(ext)s".to_string(),
                    format: plan.format.clone(),
                    container: plan.container.to_string(),
                    audio_format: plan.audio_format.unwrap_or("").to_string(),
                    bitrate: plan.bitrate.clone(),
                    extras: 0,
                    cookies: 0,
                }],
            );
            ui.set_link("".into());
            ui.set_note(format!("Queued · {}", plan.summary(&picked)).into());
        });
    }

    {
        let weak = weak.clone();
        let tracks = tracks.clone();
        let selected = selected.clone();
        ui.on_cancel(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let picked = *selected.borrow();
            let target = if picked == usize::MAX {
                find(&tracks, |state| state == queue::JobState::Running)
            } else {
                Some(picked)
            };
            match target.map(|index| (index, state_at(&tracks, index))) {
                Some((index, Some(state))) if !state.is_terminal() => {
                    queue::cancel(&tracks, index);
                    ui.set_note("Canceling".into());
                }
                Some((_, Some(_))) => ui.set_note("That job already finished".into()),
                Some((_, None)) => ui.set_note("No such job".into()),
                None => ui.set_note("Nothing is running".into()),
            }
        });
    }

    {
        let weak = weak.clone();
        let tracks = tracks.clone();
        let selected = selected.clone();
        ui.on_retry(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let picked = *selected.borrow();
            let target = if picked == usize::MAX {
                find(&tracks, |state| state.is_terminal())
            } else {
                Some(picked)
            };
            match target.map(|index| (index, state_at(&tracks, index))) {
                Some((index, Some(state))) if state.is_terminal() => {
                    queue::retry(&tracks, index);
                    ui.set_note("Queued again".into());
                }
                Some((_, Some(_))) => ui.set_note("That job is still running".into()),
                Some((_, None)) => ui.set_note("No such job".into()),
                None => ui.set_note("Nothing to retry".into()),
            }
        });
    }

    {
        let selected = selected.clone();
        ui.on_select(move |index| *selected.borrow_mut() = index as usize);
    }

    {
        let weak = weak.clone();
        ui.on_view_cycle(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_note("View mode cycled".into());
            }
        });
    }

    {
        let weak = weak.clone();
        ui.on_open_prefs(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_note("Preferences opened".into());
            }
        });
    }

    let timer = slint::Timer::default();
    {
        let weak = weak.clone();
        let tracks = tracks.clone();
        let recorded = recorded.clone();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(300),
            move || {
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                let (rows, progress, running) = snapshot(&tracks);
                let total = rows.len();
                ui.set_jobs(Rc::new(slint::VecModel::from(rows)).into());
                ui.set_progress(progress);
                ui.set_busy(running > 0);
                ui.set_status(
                    format!(
                        "{total} job{} · {running} running",
                        if total == 1 { "" } else { "s" }
                    )
                    .into(),
                );
                record_finished(&tracks, &recorded);
            },
        );
    }

    ui.run()
}