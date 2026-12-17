use super::align::{Located, MatcherCache};
use super::capture::{lock_ring, mono_now, open_input, Ring, RING_SECS};
use super::decks::{spawn_deck_listener, Decks};
use super::features::{features, Features};
use super::reference::{RefLookup, RefStore};
use super::status::{describe, DeckStatus, StatusLine, Tick};
use super::tracker::{Observation, Tracker, Verdict};
use crate::{osc, output};
use anyhow::{bail, Result};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct SyncSettings {
    pub device: Option<String>,
    pub deck_port: u16,
    pub deck_host: String,
    pub window: f64,
    pub interval: f64,
    pub osc_host: String,
    pub osc_port: u16,
    pub dry_run: bool,
}

impl SyncSettings {
    pub fn validate(&self) -> Result<()> {
        if !(self.interval.is_finite() && self.interval > 0.0) {
            bail!("--sync-interval must be a positive number of seconds");
        }
        if !(self.window > 0.0 && self.window <= RING_SECS as f64) {
            bail!("--sync-window must be greater than 0 and at most {RING_SECS} seconds");
        }
        Ok(())
    }
}

pub fn capture_is_stale(now: f64, end_time: f64, interval: f64) -> bool {
    now - end_time > interval
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleChange {
    Unchanged,
    Entered,
    Resumed,
}

#[derive(Default)]
pub struct StaleWatch {
    stale: bool,
}

impl StaleWatch {
    pub fn observe(&mut self, stale: bool) -> StaleChange {
        let previous = std::mem::replace(&mut self.stale, stale);
        match (previous, stale) {
            (false, true) => StaleChange::Entered,
            (true, false) => StaleChange::Resumed,
            _ => StaleChange::Unchanged,
        }
    }
}

fn report_stale_change(change: StaleChange) {
    match change {
        StaleChange::Entered => output::print_error("sync: no audio from the input; paused"),
        StaleChange::Resumed => output::print_notice("sync: audio resumed"),
        StaleChange::Unchanged => {}
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncSend {
    pub preset: String,
    pub located: Located,
    pub query_start: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeckLine {
    pub preset: String,
    pub video_id: String,
    pub line: StatusLine,
}

#[derive(Debug, Default, PartialEq)]
pub struct TickOutcome {
    pub sends: Vec<SyncSend>,
    pub lines: Vec<DeckLine>,
}

#[derive(Default)]
pub struct DeckEntry {
    video_id: String,
    tracker: Tracker,
    status: DeckStatus,
}

#[derive(Default)]
pub struct DeckTrackers {
    entries: BTreeMap<String, DeckEntry>,
}

pub fn corrected_pos(located: &Located, query_start: f64, now: f64) -> f64 {
    located.pos + (now - query_start) * located.rate
}

impl SyncSend {
    pub fn pos_at(&self, now: f64) -> f64 {
        corrected_pos(&self.located, self.query_start, now)
    }
}

impl DeckTrackers {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn retain_loaded(&mut self, decks: &[(String, String)]) {
        self.entries
            .retain(|preset, _| decks.iter().any(|(loaded, _)| loaded == preset));
    }

    pub fn entry(&mut self, preset: &str, video_id: &str) -> &mut DeckEntry {
        let entry = self.entries.entry(preset.to_string()).or_default();
        if entry.video_id != video_id {
            *entry = DeckEntry {
                video_id: video_id.to_string(),
                ..DeckEntry::default()
            };
        }
        entry
    }

    pub fn tracker(&mut self, preset: &str, video_id: &str) -> &mut Tracker {
        &mut self.entry(preset, video_id).tracker
    }
}

fn tick_of(verdict: Verdict) -> Tick {
    match verdict {
        Verdict::Accept(located) => Tick::Accepted { rate: located.rate },
        Verdict::Lock(located) => Tick::Locked { rate: located.rate },
        Verdict::Reject => Tick::Rejected,
    }
}

pub fn sync_tick(
    decks: &[(String, String)],
    refs_lookup: impl Fn(&str) -> RefLookup,
    query: &Features,
    query_start: f64,
    trackers: &mut DeckTrackers,
    mut locate: impl FnMut(&Arc<Features>, &Features) -> Option<Located>,
) -> TickOutcome {
    trackers.retain_loaded(decks);
    let mut outcome = TickOutcome::default();
    for (preset, video_id) in decks {
        let entry = trackers.entry(preset, video_id);
        let verdict = match refs_lookup(video_id) {
            RefLookup::Ready(reference) => Ok(entry.tracker.observe(Observation {
                located: locate(&reference, query),
                query_start,
            })),
            RefLookup::Pending => Err(Tick::NoReference),
            RefLookup::Failed => Err(Tick::ReferenceFailed),
        };
        let tick = verdict.map_or_else(|tick| tick, tick_of);
        outcome
            .lines
            .extend(entry.status.observe(tick).into_iter().map(|line| DeckLine {
                preset: preset.clone(),
                video_id: video_id.clone(),
                line,
            }));
        if let Some(located) = verdict.ok().and_then(Verdict::located) {
            outcome.sends.push(SyncSend {
                preset: preset.clone(),
                located,
                query_start,
            });
        }
    }
    outcome
}

fn next_deadline(previous: f64, interval: f64, now: f64) -> f64 {
    let missed = ((now - previous) / interval).floor().max(0.0);
    previous + (missed + 1.0) * interval
}

fn deliver(cfg: &SyncSettings, send: &SyncSend) {
    let pos = send.pos_at(mono_now());
    let SyncSend {
        preset, located, ..
    } = send;
    if !cfg.dry_run {
        let sent = osc::send_sync(
            &cfg.osc_host,
            cfg.osc_port,
            preset,
            pos as f32,
            located.rate as f32,
            located.score as f32,
        );
        if let Err(err) = sent {
            output::print_error(&format!("sync: send failed: {err:#}"));
            return;
        }
    }
    output::print_sync(
        &cfg.osc_host,
        cfg.osc_port,
        preset,
        pos,
        located.rate,
        located.score,
        cfg.dry_run,
    );
}

fn report_deck_line(line: &DeckLine) {
    output::print_deck_status(&line.preset, &describe(line.line, &line.video_id));
}

struct TickState {
    trackers: DeckTrackers,
    matchers: MatcherCache,
    stale_watch: StaleWatch,
}

/// Retries failed fetches every RETRY_AFTER even if the deck is never announced again.
fn request_references(refs: &RefStore, loaded: &[(String, String)]) {
    for (_, video_id) in loaded {
        refs.request(video_id);
    }
}

fn run_tick(
    cfg: &SyncSettings,
    decks: &Decks,
    refs: &RefStore,
    ring: &Mutex<Ring>,
    state: &mut TickState,
) {
    let loaded = decks.loaded();
    request_references(refs, &loaded);
    let (snapshot, end_time) = {
        let guard = lock_ring(ring);
        (guard.last(cfg.window), guard.end_time())
    };
    let stale = capture_is_stale(mono_now(), end_time, cfg.interval);
    report_stale_change(state.stale_watch.observe(stale));
    let Some((samples, query_start)) = snapshot.filter(|_| !stale) else {
        return;
    };
    let query = features(&samples);
    let references: Vec<_> = loaded.iter().filter_map(|(_, id)| refs.get(id)).collect();
    state.matchers.retain(&references);
    let matchers = &mut state.matchers;
    let outcome = sync_tick(
        &loaded,
        |id| refs.lookup(id),
        &query,
        query_start,
        &mut state.trackers,
        |reference, query| matchers.locate(reference, query),
    );
    for line in &outcome.lines {
        report_deck_line(line);
    }
    for send in &outcome.sends {
        deliver(cfg, send);
    }
}

pub fn run_sync(cfg: &SyncSettings) -> Result<()> {
    run_sync_while(cfg, || true)
}

pub fn run_sync_while(cfg: &SyncSettings, mut keep_running: impl FnMut() -> bool) -> Result<()> {
    cfg.validate()?;
    let decks = Arc::new(Decks::new());
    let refs = Arc::new(RefStore::new());
    spawn_deck_listener(
        &cfg.deck_host,
        cfg.deck_port,
        Arc::clone(&decks),
        Arc::clone(&refs),
    )?;
    let (_stream, ring) = open_input(cfg.device.as_deref())?;
    let mut state = TickState {
        trackers: DeckTrackers::new(),
        matchers: MatcherCache::new(),
        stale_watch: StaleWatch::default(),
    };
    let mut deadline = mono_now() + cfg.interval;
    while keep_running() {
        std::thread::sleep(Duration::from_secs_f64((deadline - mono_now()).max(0.0)));
        run_tick(cfg, &decks, &refs, &ring, &mut state);
        deadline = next_deadline(deadline, cfg.interval, mono_now());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    fn located(pos: f64) -> Located {
        Located {
            pos,
            rate: 1.0,
            score: 0.6,
            margin: 0.2,
        }
    }

    fn reference(frames: usize) -> Arc<Features> {
        Arc::new(Features {
            frames,
            data: Vec::new(),
        })
    }

    fn query() -> Features {
        Features {
            frames: 1,
            data: Vec::new(),
        }
    }

    fn deck(preset: &str, video: &str) -> (String, String) {
        (preset.to_string(), video.to_string())
    }

    fn ready(frames: usize) -> RefLookup {
        RefLookup::Ready(reference(frames))
    }

    #[test]
    fn each_tick_retries_a_failed_reference_without_a_new_announcement() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let offset = Arc::new(Mutex::new(Duration::ZERO));
        let base = Instant::now();
        let clock_offset = Arc::clone(&offset);
        let refs = RefStore::with_fetcher_and_clock(
            Arc::new(move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
                anyhow::bail!("boom")
            }),
            Arc::new(move || base + *clock_offset.lock().unwrap()),
        );
        let decks = [deck("P1", "NDCTFWmI1Bw")];
        let failed = || matches!(refs.lookup("NDCTFWmI1Bw"), RefLookup::Failed);
        request_references(&refs, &decks);
        for _ in 0..100 {
            if failed() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(failed());
        request_references(&refs, &decks);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        *offset.lock().unwrap() = Duration::from_secs(61);
        request_references(&refs, &decks);
        for _ in 0..100 {
            if calls.load(Ordering::SeqCst) == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn tick_reports_a_failed_reference() {
        let decks = [deck("P1", "aaa")];
        let mut trackers = DeckTrackers::new();
        let outcome = sync_tick(
            &decks,
            |_| RefLookup::Failed,
            &query(),
            0.0,
            &mut trackers,
            |_, _| Some(located(30.0)),
        );
        assert_eq!(lines_of(&outcome), [("P1", StatusLine::ReferenceFailed)]);
        assert!(outcome.sends.is_empty());
    }

    #[test]
    fn corrected_pos_advances_by_elapsed_times_rate() {
        let found = Located {
            pos: 50.0,
            rate: 1.06,
            score: 0.5,
            margin: 0.1,
        };
        let pos = corrected_pos(&found, 10.0, 16.5);
        assert!((pos - (50.0 + 6.5 * 1.06)).abs() < 1e-9, "pos {pos}");
    }

    #[test]
    fn tick_skips_decks_without_reference_and_locates_the_rest() {
        let decks = [deck("P1", "aaa"), deck("P2", "bbb")];
        let refs = |id: &str| {
            if id == "bbb" {
                ready(7)
            } else {
                RefLookup::Pending
            }
        };
        let seen = RefCell::new(Vec::new());
        let locate = |r: &Arc<Features>, _q: &Features| {
            seen.borrow_mut().push(r.frames);
            Some(located(30.0))
        };
        let mut trackers = DeckTrackers::new();
        sync_tick(&decks, refs, &query(), 0.0, &mut trackers, locate);
        assert_eq!(*seen.borrow(), vec![7]);
    }

    #[test]
    fn tick_sends_only_on_accept() {
        let decks = [deck("P1", "aaa")];
        let refs = |_: &str| ready(7);
        let mut trackers = DeckTrackers::new();
        let first = sync_tick(&decks, refs, &query(), 10.0, &mut trackers, |_, _| {
            Some(located(30.0))
        });
        assert!(first.sends.is_empty());
        let second = sync_tick(&decks, refs, &query(), 12.0, &mut trackers, |_, _| {
            Some(located(32.0))
        });
        assert_eq!(
            second.sends,
            vec![SyncSend {
                preset: "P1".into(),
                located: located(32.0),
                query_start: 12.0,
            }]
        );
        let unmatched = sync_tick(&decks, refs, &query(), 14.0, &mut trackers, |_, _| None);
        assert!(unmatched.sends.is_empty());
    }

    fn lines_of(outcome: &TickOutcome) -> Vec<(&str, StatusLine)> {
        outcome
            .lines
            .iter()
            .map(|l| (l.preset.as_str(), l.line))
            .collect()
    }

    #[test]
    fn tick_reports_status_changes_per_deck() {
        let decks = [deck("P1", "aaa"), deck("P2", "bbb")];
        let refs = |id: &str| {
            if id == "bbb" {
                ready(7)
            } else {
                RefLookup::Pending
            }
        };
        let mut trackers = DeckTrackers::new();
        let mut tick = |at: f64, pos: f64| {
            sync_tick(&decks, refs, &query(), at, &mut trackers, |_, _| {
                Some(located(pos))
            })
        };
        let first = tick(10.0, 30.0);
        assert_eq!(
            lines_of(&first),
            [
                ("P1", StatusLine::Fetching),
                ("P2", StatusLine::ReferenceReady),
                ("P2", StatusLine::Searching),
            ]
        );
        assert_eq!(first.lines[0].video_id, "aaa");
        let second = tick(12.0, 32.0);
        assert_eq!(
            lines_of(&second),
            [("P2", StatusLine::Locked { rate: 1.0 })]
        );
        assert!(tick(14.0, 34.0).lines.is_empty());
    }

    #[test]
    fn a_new_video_restarts_the_deck_status() {
        let mut trackers = DeckTrackers::new();
        let refs = |_: &str| ready(7);
        sync_tick(
            &[deck("P1", "aaa")],
            refs,
            &query(),
            0.0,
            &mut trackers,
            |_, _| None,
        );
        let changed = sync_tick(
            &[deck("P1", "bbb")],
            refs,
            &query(),
            2.0,
            &mut trackers,
            |_, _| None,
        );
        assert_eq!(
            lines_of(&changed),
            [
                ("P1", StatusLine::ReferenceReady),
                ("P1", StatusLine::Searching)
            ]
        );
    }

    fn lock_on(tracker: &mut Tracker) {
        for (pos, at) in [(30.0, 10.0), (32.0, 12.0)] {
            tracker.observe(Observation {
                located: Some(located(pos)),
                query_start: at,
            });
        }
    }

    fn follow_up(tracker: &mut Tracker) -> Verdict {
        tracker.observe(Observation {
            located: Some(located(34.0)),
            query_start: 14.0,
        })
    }

    #[test]
    fn tracker_resets_when_the_video_changes() {
        let mut trackers = DeckTrackers::new();
        lock_on(trackers.tracker("P1", "aaa"));
        assert_eq!(follow_up(trackers.tracker("P1", "bbb")), Verdict::Reject);
    }

    #[test]
    fn tracker_survives_while_the_video_stays() {
        let mut trackers = DeckTrackers::new();
        lock_on(trackers.tracker("P1", "aaa"));
        assert!(matches!(
            follow_up(trackers.tracker("P1", "aaa")),
            Verdict::Accept(_)
        ));
    }

    #[test]
    fn unloaded_decks_lose_their_tracker() {
        let mut trackers = DeckTrackers::new();
        lock_on(trackers.tracker("P1", "aaa"));
        trackers.retain_loaded(&[deck("P2", "bbb")]);
        assert_eq!(follow_up(trackers.tracker("P1", "aaa")), Verdict::Reject);
    }

    fn settings(window: f64, interval: f64) -> SyncSettings {
        SyncSettings {
            device: None,
            deck_port: 9101,
            deck_host: "127.0.0.1".to_string(),
            window,
            interval,
            osc_host: "127.0.0.1".into(),
            osc_port: 9100,
            dry_run: true,
        }
    }

    #[test]
    fn validate_accepts_the_defaults_and_the_ring_limit() {
        assert!(settings(6.0, 2.0).validate().is_ok());
        assert!(settings(RING_SECS as f64, 0.5).validate().is_ok());
    }

    #[test]
    fn validate_rejects_bad_interval_and_window() {
        for (window, interval) in [
            (6.0, 0.0),
            (6.0, -1.0),
            (6.0, f64::NAN),
            (6.0, f64::INFINITY),
            (0.0, 2.0),
            (-1.0, 2.0),
            (RING_SECS as f64 + 1.0, 2.0),
            (f64::NAN, 2.0),
        ] {
            assert!(
                settings(window, interval).validate().is_err(),
                "{window} {interval}"
            );
        }
    }

    #[test]
    fn capture_is_stale_only_beyond_one_interval() {
        assert!(!capture_is_stale(10.0, 9.0, 2.0));
        assert!(!capture_is_stale(11.0, 9.0, 2.0));
        assert!(capture_is_stale(11.1, 9.0, 2.0));
    }

    #[test]
    fn stale_watch_reports_each_transition_once() {
        let mut watch = StaleWatch::default();
        let seen: Vec<_> = [false, true, true, true, false, false, true]
            .into_iter()
            .map(|stale| watch.observe(stale))
            .collect();
        use StaleChange::{Entered, Resumed, Unchanged};
        assert_eq!(
            seen,
            [Unchanged, Entered, Unchanged, Unchanged, Resumed, Unchanged, Entered]
        );
    }

    #[test]
    fn next_deadline_follows_the_grid_and_skips_overrun_periods() {
        assert_eq!(next_deadline(10.0, 2.0, 10.5), 12.0);
        assert_eq!(next_deadline(10.0, 2.0, 12.3), 14.0);
        assert_eq!(next_deadline(10.0, 2.0, 15.9), 16.0);
        assert_eq!(next_deadline(10.0, 2.0, 9.0), 12.0);
    }
}
