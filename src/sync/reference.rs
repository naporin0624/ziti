use crate::output;
use crate::sync::features::{features, Features, BANDS, SR};
use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RETRY_AFTER: Duration = Duration::from_secs(60);

pub enum RefState {
    Loading,
    Ready(Arc<Features>),
    Failed { at: Instant },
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
    dir.join(format!("{video_id}.f32"))
}

pub fn write_cache(dir: &Path, video_id: &str, features: &Features) -> Result<()> {
    validate_video_id(video_id)?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let bytes: Vec<u8> = features.data.iter().flat_map(|v| v.to_le_bytes()).collect();
    let path = cache_path(dir, video_id);
    let tmp = dir.join(format!("{video_id}.f32.tmp"));
    std::fs::write(&tmp, bytes).with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("rename to {}", path.display()))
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

pub fn decode_pcm(path: &Path) -> Result<Vec<f32>> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-ac", "1", "-ar"])
        .arg(SR.to_string())
        .args(["-f", "f32le", "-"])
        .output()
        .context("failed to run ffmpeg (is it installed?)")?;
    if !output.status.success() {
        bail!(
            "ffmpeg failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output
        .stdout
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

fn download_audio(video_id: &str, dir: &Path) -> Result<PathBuf> {
    let template = dir.join(format!("{video_id}.%(ext)s"));
    let output = Command::new("yt-dlp")
        .args(["-q", "--no-warnings", "-x", "-f", "bestaudio", "-o"])
        .arg(&template)
        .arg(format!("https://www.youtube.com/watch?v={video_id}"))
        .output()
        .context("failed to run yt-dlp (is it installed?)")?;
    if !output.status.success() {
        bail!(
            "yt-dlp failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    find_downloaded(dir, video_id)
}

fn find_downloaded(dir: &Path, video_id: &str) -> Result<PathBuf> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let is_audio = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(video_id));
        if is_audio {
            return Ok(path);
        }
    }
    bail!("yt-dlp produced no file for {video_id}")
}

fn fetch_features(video_id: &str) -> Result<Features> {
    let dir = std::env::temp_dir().join(format!("ziti-ref-{video_id}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let result = download_audio(video_id, &dir).and_then(|file| decode_pcm(&file));
    let _ = std::fs::remove_dir_all(&dir);
    Ok(features(&result?))
}

pub fn load_or_fetch(video_id: &str) -> Result<Features> {
    validate_video_id(video_id)?;
    let dir = cache_dir();
    if let Some(cached) = read_cache(&dir, video_id)? {
        return Ok(cached);
    }
    let fetched = fetch_features(video_id)?;
    write_cache(&dir, video_id, &fetched)?;
    Ok(fetched)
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
        let Ok(mut states) = self.states.lock() else {
            return;
        };
        if !retryable(states.get(video_id), (self.clock)()) {
            return;
        }
        states.insert(video_id.to_string(), RefState::Loading);
        drop(states);
        self.spawn_fetch(video_id.to_string());
    }

    pub fn get(&self, video_id: &str) -> Option<Arc<Features>> {
        match self.states.lock().ok()?.get(video_id)? {
            RefState::Ready(features) => Some(Arc::clone(features)),
            RefState::Loading | RefState::Failed { .. } => None,
        }
    }

    fn spawn_fetch(&self, video_id: String) {
        let states = Arc::clone(&self.states);
        let fetcher = Arc::clone(&self.fetcher);
        let clock = Arc::clone(&self.clock);
        std::thread::spawn(move || {
            let next = match fetcher(&video_id) {
                Ok(features) => RefState::Ready(Arc::new(features)),
                Err(e) => {
                    output::print_error(&format!(
                        "sync: could not load audio for {video_id}: {e:#}"
                    ));
                    RefState::Failed { at: clock() }
                }
            };
            if let Ok(mut states) = states.lock() {
                states.insert(video_id, next);
            }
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
        assert!(!dir.join(format!("{ID}.f32.tmp")).exists());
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
        std::fs::write(dir.join(format!("{ID}.f32")), [0u8; 7]).unwrap();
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
        wait_until(|| {
            matches!(
                store.states.lock().unwrap().get(ID),
                Some(RefState::Failed { .. })
            )
        });

        *offset.lock().unwrap() = Duration::from_secs(59);
        store.request(ID);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        *offset.lock().unwrap() = Duration::from_secs(61);
        store.request(ID);
        assert!(wait_until(|| calls.load(Ordering::SeqCst) == 2));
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
