use anyhow::Result;
use clap::Parser;
use std::io::IsTerminal;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Instant;
use ziti::cli::Cli;
use ziti::settings::{Mode, Settings};
use ziti::song::{RecentSender, Song};
use ziti::sync::run::{run_sync, SyncSettings};
use ziti::{config, format, interactive, osc, output, songrec};

fn handle_song(settings: &Settings, song: &Song) -> Result<()> {
    let text = format::render(&settings.format, song);
    output::print_recognized(song);
    if !settings.dry_run {
        osc::send(
            &settings.osc_host,
            settings.osc_port,
            &settings.osc_address,
            &text,
        )?;
    }
    output::print_sent(
        &settings.osc_host,
        settings.osc_port,
        &settings.osc_address,
        settings.dry_run,
    );
    if let Some(offset) = song.offset.filter(|_| settings.osc_offset_enabled) {
        if !settings.dry_run {
            osc::send_float(
                &settings.osc_host,
                settings.osc_port,
                &settings.osc_offset_address,
                offset as f32,
            )?;
        }
        output::print_sent_float(
            &settings.osc_host,
            settings.osc_port,
            &settings.osc_offset_address,
            offset,
            settings.dry_run,
        );
    }
    Ok(())
}

fn watch(settings: &Settings) -> Result<()> {
    let mut sender = RecentSender::new();
    let mut on_song = |song: Song| -> Result<()> {
        let key = format::render(&settings.format, &song);
        if sender.should_send(&key, Instant::now()) {
            if let Err(err) = handle_song(settings, &song) {
                output::print_error(&format!("{err:#}"));
            }
        }
        Ok(())
    };
    songrec::stream_listen(settings.device.as_deref(), settings.interval, &mut on_song)
}

fn recognize_once(settings: &Settings) -> Result<()> {
    match songrec::recognize_once(settings.device.as_deref(), settings.interval)? {
        Some(song) => handle_song(settings, &song),
        None => anyhow::bail!("no song recognized"),
    }
}

fn run_search(settings: &Settings) -> Result<()> {
    match settings.mode {
        Mode::Watch => watch(settings),
        Mode::Once => recognize_once(settings),
    }
}

fn spawn_reporting(
    tx: std::sync::mpsc::Sender<Result<()>>,
    task: impl FnOnce() -> Result<()> + Send + 'static,
) {
    std::thread::spawn(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("worker thread panicked")));
        let _ = tx.send(outcome);
    });
}

fn first_failure(results: impl Iterator<Item = Result<()>>) -> Result<()> {
    results.collect::<Result<Vec<()>>>().map(|_| ())
}

fn run_search_and_sync(settings: &Settings, sync: &SyncSettings) -> Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (search_settings, sync_settings) = (settings.clone(), sync.clone());
    spawn_reporting(tx.clone(), move || run_search(&search_settings));
    spawn_reporting(tx, move || run_sync(&sync_settings));
    first_failure(rx.iter())
}

fn dispatch(settings: &Settings) -> Result<()> {
    if !settings.sync_enabled {
        return run_search(settings);
    }
    let sync = settings.sync_settings()?;
    if settings.runs_watch() {
        run_search_and_sync(settings, &sync)
    } else {
        run_sync(&sync)
    }
}

fn should_use_interactive(arg_count: usize, stdin_is_tty: bool) -> bool {
    arg_count <= 1 && stdin_is_tty
}

fn run() -> Result<()> {
    if should_use_interactive(std::env::args().count(), std::io::stdin().is_terminal()) {
        let initial = config::load();
        return match interactive::run(initial)? {
            Some(settings) => {
                if let Err(err) = config::save(&settings) {
                    output::print_error(&format!("Could not save config: {err:#}"));
                }
                dispatch(&settings)
            }
            None => Ok(()),
        };
    }

    let cli = Cli::parse();
    if cli.list {
        return songrec::list_devices();
    }
    dispatch(&Settings::from(&cli))
}

/// The signal that ended ziti, so the exit status says so even when the main
/// thread returns first after its `songrec` was killed.
static EXIT_SIGNAL: AtomicI32 = AtomicI32::new(0);

fn exit_on_signal() {
    let signal = EXIT_SIGNAL.load(Ordering::SeqCst);
    if signal != 0 {
        std::process::exit(128 + signal);
    }
}

/// Ends ziti on SIGINT/SIGTERM without leaving `songrec` recording the mic.
#[cfg(unix)]
fn stop_songrec_on_signals() -> Result<()> {
    use signal_hook::consts::{SIGINT, SIGTERM};
    let mut signals = signal_hook::iterator::Signals::new([SIGINT, SIGTERM])?;
    std::thread::spawn(move || {
        if let Some(signal) = signals.forever().next() {
            EXIT_SIGNAL.store(signal, Ordering::SeqCst);
            songrec::SONGREC.shutdown();
            exit_on_signal();
        }
    });
    Ok(())
}

fn main() {
    #[cfg(unix)]
    if let Err(err) = stop_songrec_on_signals() {
        output::print_error(&format!("could not install signal handlers: {err:#}"));
    }
    let result = run();
    songrec::SONGREC.shutdown();
    exit_on_signal();
    if let Err(err) = result {
        output::print_error(&format!("{err:#}"));
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_failure_returns_the_first_error_and_stops_at_it() {
        let results = vec![Ok(()), Err(anyhow::anyhow!("boom")), Ok(())];
        assert_eq!(
            first_failure(results.into_iter()).unwrap_err().to_string(),
            "boom"
        );
        assert!(first_failure(vec![Ok(()), Ok(())].into_iter()).is_ok());
    }

    #[test]
    fn a_panicking_task_is_reported_as_an_error() {
        let (tx, rx) = std::sync::mpsc::channel();
        spawn_reporting(tx, || panic!("x"));
        assert!(rx.recv().unwrap().is_err());
    }

    #[test]
    fn interactive_only_with_no_args_and_tty() {
        assert!(should_use_interactive(1, true));
        assert!(!should_use_interactive(1, false));
        assert!(!should_use_interactive(2, true));
        assert!(!should_use_interactive(3, false));
    }
}
