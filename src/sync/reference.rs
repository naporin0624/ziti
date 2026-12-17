use crate::output;
use crate::sync::features::{features, Features, BANDS, SR};
use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::io::Read;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const RETRY_AFTER: Duration = Duration::from_secs(60);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

pub enum RefState {
    Loading,
    Ready(Arc<Features>),
    Failed { at: Instant },
}

/// What the sync loop can do with a deck's reference right now.
pub enum RefLookup {
    Pending,
    Failed,
    Ready(Arc<Features>),
}

type Fetcher = dyn Fn(&str) -> Result<Features> + Send + Sync;
type Clock = dyn Fn() -> Instant + Send + Sync;

pub struct RefStore {
    states: Arc<Mutex<HashMap<String, RefState>>>,
    fetcher: Arc<Fetcher>,
    clock: Arc<Clock>,
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("ziti")
        .join("refs")
}

pub fn validate_video_id(video_id: &str) -> Result<()> {
    let valid = video_id.len() == 11
        && video_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !valid {
        bail!("invalid video id: {video_id:?}");
    }
    Ok(())
}

fn cache_path(dir: &Path, video_id: &str) -> PathBuf {
    dir.join(format!("{video_id}.v1.f32"))
}

pub fn write_cache(dir: &Path, video_id: &str, features: &Features) -> Result<()> {
    validate_video_id(video_id)?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let bytes: Vec<u8> = features.data.iter().flat_map(|v| v.to_le_bytes()).collect();
    let path = cache_path(dir, video_id);
    let tmp = dir.join(format!("{video_id}.v1.f32.{}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes).with_context(|| format!("write {}", tmp.display()))?;
    let renamed = std::fs::rename(&tmp, &path);
    if renamed.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    renamed.with_context(|| format!("rename to {}", path.display()))
}

pub fn read_cache(dir: &Path, video_id: &str) -> Result<Option<Features>> {
    validate_video_id(video_id)?;
    let path = cache_path(dir, video_id);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    if bytes.is_empty() || bytes.len() % (4 * BANDS) != 0 {
        return Ok(None);
    }
    let data: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    Ok(Some(Features {
        frames: data.len() / BANDS,
        data,
    }))
}

fn drain<R: Read + Send + 'static>(mut reader: R) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        buf
    })
}

fn run_with_timeout(command: &mut Command, timeout: Duration) -> Result<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("timed out after {}s", timeout.as_secs());
        }
        std::thread::sleep(POLL_INTERVAL);
    };
    let collect = |h: Option<std::thread::JoinHandle<Vec<u8>>>| {
        h.and_then(|h| h.join().ok()).unwrap_or_default()
    };
    Ok(Output {
        status,
        stdout: collect(stdout),
        stderr: collect(stderr),
    })
}

pub fn decode_pcm(path: &Path) -> Result<Vec<f32>> {
    let output = run_with_timeout(
        Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-ac", "1", "-ar"])
            .arg(SR.to_string())
            .args(["-f", "f32le", "-"]),
        COMMAND_TIMEOUT,
    )
    .context("ffmpeg")?;
    if !output.status.success() {
        bail!(
            "ffmpeg failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let pcm: Vec<f32> = output
        .stdout
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    if pcm.is_empty() {
        bail!("ffmpeg decoded no audio from {}", path.display());
    }
    Ok(pcm)
}

fn download_audio(video_id: &str, dir: &Path) -> Result<PathBuf> {
    let template = dir.join(format!("{video_id}.%(ext)s"));
    let output = run_with_timeout(
        Command::new("yt-dlp")
            .args([
                "-q",
                "--no-warnings",
                "--no-simulate",
                "--print",
                "after_move:filepath",
                "-x",
                "-f",
                "bestaudio/best",
                "-o",
            ])
            .arg(&template)
            .arg(format!("https://www.youtube.com/watch?v={video_id}")),
        COMMAND_TIMEOUT,
    )
    .context("yt-dlp")?;
    if !output.status.success() {
        bail!(
            "yt-dlp failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    printed_path_inside(&output.stdout, dir)
}

fn printed_path_inside(stdout: &[u8], dir: &Path) -> Result<PathBuf> {
    let text = String::from_utf8_lossy(stdout);
    let line = text
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .context("yt-dlp printed no file path")?;
    let path = PathBuf::from(line);
    let escapes = path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir));
    if escapes || !path.starts_with(dir) {
        bail!("yt-dlp output path is outside the temp dir: {line}");
    }
    Ok(path)
}

fn fetch_features(video_id: &str) -> Result<Features> {
    let dir = tempfile::Builder::new()
        .prefix("ziti-ref-")
        .tempdir()
        .context("create temp dir")?;
    let pcm = download_audio(video_id, dir.path()).and_then(|file| decode_pcm(&file))?;
    Ok(features(&pcm))
}

pub fn load_or_fetch(video_id: &str) -> Result<Features> {
    load_or_fetch_in(&cache_dir(), video_id, fetch_features)
}

fn one_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn cached_or_none(dir: &Path, video_id: &str) -> Option<Features> {
    read_cache(dir, video_id).unwrap_or_else(|e| {
        output::print_error(&one_line(&format!(
            "sync: ignoring the cache for {video_id}: {e:#}"
        )));
        None
    })
}

fn load_or_fetch_in(
    dir: &Path,
    video_id: &str,
    fetch: impl FnOnce(&str) -> Result<Features>,
) -> Result<Features> {
    validate_video_id(video_id)?;
    if let Some(cached) = cached_or_none(dir, video_id) {
        return Ok(cached);
    }
    let fetched = fetch(video_id)?;
    if let Err(e) = write_cache(dir, video_id, &fetched) {
        output::print_error(&one_line(&format!(
            "sync: could not cache audio for {video_id}: {e:#}"
        )));
    }
    Ok(fetched)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn retryable(state: Option<&RefState>, now: Instant) -> bool {
    match state {
        None => true,
        Some(RefState::Loading | RefState::Ready(_)) => false,
        Some(RefState::Failed { at }) => now.saturating_duration_since(*at) >= RETRY_AFTER,
    }
}

impl RefStore {
    pub fn new() -> Self {
        Self::with_fetcher(Arc::new(load_or_fetch))
    }

    pub fn with_fetcher(fetcher: Arc<Fetcher>) -> Self {
        Self::with_fetcher_and_clock(fetcher, Arc::new(Instant::now))
    }

    pub fn with_fetcher_and_clock(fetcher: Arc<Fetcher>, clock: Arc<Clock>) -> Self {
        Self {
            states: Arc::new(Mutex::new(HashMap::new())),
            fetcher,
            clock,
        }
    }

    pub fn request(&self, video_id: &str) {
        if validate_video_id(video_id).is_err() {
            return;
        }
        let mut states = lock(&self.states);
        if !retryable(states.get(video_id), (self.clock)()) {
            return;
        }
        states.insert(video_id.to_string(), RefState::Loading);
        drop(states);
        self.spawn_fetch(video_id.to_string());
    }

    pub fn lookup(&self, video_id: &str) -> RefLookup {
        match lock(&self.states).get(video_id) {
            Some(RefState::Ready(features)) => RefLookup::Ready(Arc::clone(features)),
            Some(RefState::Failed { .. }) => RefLookup::Failed,
            Some(RefState::Loading) | None => RefLookup::Pending,
        }
    }

    pub fn get(&self, video_id: &str) -> Option<Arc<Features>> {
        match self.lookup(video_id) {
            RefLookup::Ready(features) => Some(features),
            RefLookup::Pending | RefLookup::Failed => None,
        }
    }

    fn spawn_fetch(&self, video_id: String) {
        let states = Arc::clone(&self.states);
        let fetcher = Arc::clone(&self.fetcher);
        let clock = Arc::clone(&self.clock);
        std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| fetcher(&video_id)))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("fetcher panicked")));
            let next = match outcome {
                Ok(features) => RefState::Ready(Arc::new(features)),
                Err(e) => {
                    output::print_error(&one_line(&format!(
                        "sync: could not load audio for {video_id}: {e:#}"
                    )));
                    RefState::Failed { at: clock() }
                }
            };
            lock(&states).insert(video_id, next);
        });
    }
}

impl Default for RefStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    const ID: &str = "NDCTFWmI1Bw";

    fn unique_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ziti-ref-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_features() -> Features {
        Features {
            frames: 3,
            data: (0..3 * BANDS).map(|i| i as f32 * 0.5 - 7.0).collect(),
        }
    }

    fn wait_until(cond: impl Fn() -> bool) -> bool {
        for _ in 0..100 {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        cond()
    }

    fn is_failed(store: &RefStore) -> bool {
        matches!(lock(&store.states).get(ID), Some(RefState::Failed { .. }))
    }

    #[test]
    fn panicking_fetcher_becomes_failed_and_is_retried_later() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let offset = Arc::new(Mutex::new(Duration::ZERO));
        let base = Instant::now();
        let clock_offset = Arc::clone(&offset);
        let store = RefStore::with_fetcher_and_clock(
            Arc::new(move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
                panic!("fetcher bug")
            }),
            Arc::new(move || base + *clock_offset.lock().unwrap()),
        );
        store.request(ID);
        assert!(wait_until(|| is_failed(&store)));
        assert!(store.get(ID).is_none());

        *offset.lock().unwrap() = Duration::from_secs(61);
        store.request(ID);
        assert!(wait_until(|| calls.load(Ordering::SeqCst) == 2));
    }

    #[test]
    fn an_unwritable_cache_still_returns_the_fetched_features() {
        let dir = unique_dir("unwritable");
        let file = dir.join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        let cache = file.join("refs");
        let result = load_or_fetch_in(&cache, ID, |_| Ok(sample_features()));
        assert_eq!(result.unwrap().data, sample_features().data);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cached_reference_skips_the_fetch() {
        let dir = unique_dir("hit");
        write_cache(&dir, ID, &sample_features()).unwrap();
        let result = load_or_fetch_in(&dir, ID, |_| bail!("must not fetch"));
        assert_eq!(result.unwrap().frames, 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cache_file_name_is_versioned() {
        assert_eq!(
            cache_path(Path::new("/c"), ID),
            Path::new("/c").join(format!("{ID}.v1.f32"))
        );
    }

    #[test]
    fn one_line_joins_an_error_chain() {
        assert_eq!(one_line("a\nb\n\nc\n"), "a | b | c");
        assert_eq!(one_line("single"), "single");
    }

    #[test]
    fn printed_path_must_stay_inside_the_dir() {
        let dir = Path::new("/tmp/ziti-ref-abc");
        let ok = printed_path_inside(b"/tmp/ziti-ref-abc/x.webm\n", dir).unwrap();
        assert_eq!(ok, Path::new("/tmp/ziti-ref-abc/x.webm"));
        assert!(printed_path_inside(b"/etc/passwd\n", dir).is_err());
        assert!(printed_path_inside(b"/tmp/ziti-ref-abc/../x\n", dir).is_err());
        assert!(printed_path_inside(b"\n", dir).is_err());
    }

    #[test]
    fn command_exceeding_timeout_is_killed() {
        let started = Instant::now();
        let result = run_with_timeout(Command::new("sleep").arg("30"), Duration::from_millis(200));
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn rejects_malformed_video_ids() {
        for bad in ["../x", "a b", "", "short", "toolongvideoid1", "abc/defghij"] {
            assert!(validate_video_id(bad).is_err(), "{bad:?}");
        }
        assert!(validate_video_id(ID).is_ok());
        assert!(validate_video_id("a-_B0123456").is_ok());
    }

    #[test]
    fn cache_round_trips() {
        let dir = unique_dir("roundtrip");
        write_cache(&dir, ID, &sample_features()).unwrap();
        let back = read_cache(&dir, ID).unwrap().unwrap();
        assert_eq!(back.frames, 3);
        assert_eq!(back.data, sample_features().data);
        assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cache_miss_is_none() {
        let dir = unique_dir("miss");
        assert!(read_cache(&dir, ID).unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn truncated_cache_is_a_miss() {
        let dir = unique_dir("trunc");
        std::fs::write(cache_path(&dir, ID), [0u8; 7]).unwrap();
        assert!(read_cache(&dir, ID).unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn get_is_none_while_loading() {
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let store = RefStore::with_fetcher(Arc::new(move |_| {
            gate.lock().unwrap().recv().ok();
            Ok(sample_features())
        }));
        store.request(ID);
        assert!(store.get(ID).is_none());
        release.send(()).unwrap();
        assert!(wait_until(|| store.get(ID).is_some()));
        assert_eq!(store.get(ID).unwrap().frames, 3);
    }

    #[test]
    fn ready_and_loading_requests_do_not_refetch() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let store = RefStore::with_fetcher(Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(sample_features())
        }));
        store.request(ID);
        store.request(ID);
        assert!(wait_until(|| store.get(ID).is_some()));
        store.request(ID);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn failed_fetch_is_not_retried_within_a_minute_then_is() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let offset = Arc::new(Mutex::new(Duration::ZERO));
        let base = Instant::now();
        let clock_offset = Arc::clone(&offset);
        let store = RefStore::with_fetcher_and_clock(
            Arc::new(move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
                bail!("boom")
            }),
            Arc::new(move || base + *clock_offset.lock().unwrap()),
        );
        store.request(ID);
        assert!(wait_until(|| calls.load(Ordering::SeqCst) == 1));
        assert!(wait_until(|| is_failed(&store)));

        *offset.lock().unwrap() = Duration::from_secs(59);
        store.request(ID);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        *offset.lock().unwrap() = Duration::from_secs(61);
        store.request(ID);
        assert!(wait_until(|| calls.load(Ordering::SeqCst) == 2));
    }

    #[test]
    fn lookup_tells_a_failed_fetch_from_one_in_flight() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let offset = Arc::new(Mutex::new(Duration::ZERO));
        let base = Instant::now();
        let clock_offset = Arc::clone(&offset);
        let store = RefStore::with_fetcher_and_clock(
            Arc::new(move |_| match counter.fetch_add(1, Ordering::SeqCst) {
                0 => bail!("boom"),
                _ => Ok(sample_features()),
            }),
            Arc::new(move || base + *clock_offset.lock().unwrap()),
        );
        assert!(matches!(store.lookup(ID), RefLookup::Pending));
        store.request(ID);
        assert!(wait_until(|| matches!(store.lookup(ID), RefLookup::Failed)));
        *offset.lock().unwrap() = RETRY_AFTER;
        store.request(ID);
        assert!(wait_until(|| matches!(
            store.lookup(ID),
            RefLookup::Ready(_)
        )));
    }

    #[test]
    fn invalid_ids_never_reach_the_fetcher() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let store = RefStore::with_fetcher(Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(sample_features())
        }));
        store.request("../x");
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(store.get("../x").is_none());
    }

    #[test]
    #[ignore = "requires ffmpeg"]
    fn decode_pcm_length_matches_duration() {
        let dir = unique_dir("sine");
        let wav = dir.join("sine.wav");
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=2",
            ])
            .arg(&wav)
            .status()
            .unwrap();
        assert!(status.success());
        let pcm = decode_pcm(&wav).unwrap();
        let expected = f64::from(SR) * 2.0;
        assert!(
            (pcm.len() as f64 - expected).abs() <= expected * 0.01,
            "{}",
            pcm.len()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[ignore = "requires network, yt-dlp and ffmpeg"]
    fn load_or_fetch_real_video() {
        let f = load_or_fetch(ID).unwrap();
        assert!(f.frames > 0);
    }
}
