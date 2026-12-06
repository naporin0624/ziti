use crate::osc::decode_deck_message;
use crate::output;
use crate::sync::reference::{validate_video_id, RefStore};
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::UdpSocket;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

const PRESETS: [&str; 4] = ["P1", "P2", "P3", "P4"];
const READ_TIMEOUT: Duration = Duration::from_millis(500);
const RECV_ERROR_BACKOFF: Duration = Duration::from_millis(200);
const MAX_DATAGRAM: usize = 2048;

#[derive(Default)]
pub struct Decks {
    videos: Mutex<BTreeMap<String, String>>,
}

impl Decks {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&self, preset: &str, video_id: &str) -> bool {
        if !is_deck_preset(preset) {
            return false;
        }
        let mut videos = self.lock();
        let current = videos.get(preset).map_or("", String::as_str);
        if current == video_id {
            return false;
        }
        if video_id.is_empty() {
            videos.remove(preset);
        } else {
            videos.insert(preset.to_string(), video_id.to_string());
        }
        true
    }

    pub fn loaded(&self) -> Vec<(String, String)> {
        self.lock()
            .iter()
            .map(|(preset, id)| (preset.clone(), id.clone()))
            .collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        self.videos.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub fn spawn_deck_listener(
    host: &str,
    port: u16,
    decks: Arc<Decks>,
    refs: Arc<RefStore>,
) -> Result<JoinHandle<()>> {
    let socket = UdpSocket::bind((host, port))
        .with_context(|| format!("listen for decks on {host}:{port}"))?;
    socket.set_read_timeout(Some(READ_TIMEOUT))?;
    Ok(std::thread::spawn(move || listen(&socket, &decks, &refs)))
}

fn is_deck_preset(preset: &str) -> bool {
    PRESETS.contains(&preset)
}

fn listen(socket: &UdpSocket, decks: &Decks, refs: &RefStore) {
    let mut buf = [0u8; MAX_DATAGRAM];
    loop {
        match socket.recv_from(&mut buf) {
            Ok((len, _src)) => handle_datagram(&buf[..len], decks, refs),
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(err) => {
                output::print_error(&format!("deck listener: {err}"));
                std::thread::sleep(RECV_ERROR_BACKOFF);
            }
        }
    }
}

fn handle_datagram(buf: &[u8], decks: &Decks, refs: &RefStore) {
    let Some((preset, video_id)) = decode_deck_message(buf) else {
        return;
    };
    if !is_deck_preset(&preset) {
        return;
    }
    if !video_id.is_empty() && validate_video_id(&video_id).is_err() {
        return;
    }
    decks.apply(&preset, &video_id);
    if !video_id.is_empty() {
        refs.request(&video_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osc::encode_deck_message;
    use crate::sync::features::Features;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const ID: &str = "NDCTFWmI1Bw";

    #[test]
    fn apply_is_idempotent_and_reports_changes() {
        let decks = Decks::new();
        assert!(decks.apply("P1", ID));
        assert!(!decks.apply("P1", ID));
        assert!(decks.apply("P1", "aaaaaaaaaaa"));
    }

    #[test]
    fn empty_video_id_unloads_the_deck() {
        let decks = Decks::new();
        decks.apply("P2", ID);
        assert!(decks.apply("P2", ""));
        assert!(decks.loaded().is_empty());
        assert!(!decks.apply("P2", ""));
    }

    #[test]
    fn unknown_preset_is_ignored() {
        let decks = Decks::new();
        assert!(!decks.apply("P5", ID));
        assert!(!decks.apply("", ID));
        assert!(decks.loaded().is_empty());
    }

    #[test]
    fn loaded_lists_only_filled_decks_in_preset_order() {
        let decks = Decks::new();
        decks.apply("P3", "ccccccccccc");
        decks.apply("P1", ID);
        decks.apply("P2", "");
        assert_eq!(
            decks.loaded(),
            vec![
                ("P1".into(), ID.into()),
                ("P3".into(), "ccccccccccc".into())
            ]
        );
    }

    fn free_port() -> u16 {
        UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn spawn_on_a_free_port(decks: &Arc<Decks>, refs: &Arc<RefStore>) -> u16 {
        (0..20)
            .map(|_| free_port())
            .find(|&port| {
                spawn_deck_listener("127.0.0.1", port, Arc::clone(decks), Arc::clone(refs)).is_ok()
            })
            .expect("no free UDP port")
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
    fn listener_applies_datagrams_and_requests_references() {
        let fetched = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&fetched);
        let refs = Arc::new(RefStore::with_fetcher(Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(Features {
                frames: 0,
                data: vec![],
            })
        })));
        let decks = Arc::new(Decks::new());
        let port = spawn_on_a_free_port(&decks, &refs);

        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let buf = encode_deck_message("P1", ID).unwrap();
        sender.send_to(&buf, ("127.0.0.1", port)).unwrap();

        assert!(wait_until(
            || decks.loaded() == vec![("P1".into(), ID.into())]
        ));
        assert!(wait_until(|| fetched.load(Ordering::SeqCst) == 1));
    }

    #[test]
    fn unknown_preset_datagram_triggers_no_fetch() {
        let fetched = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&fetched);
        let refs = RefStore::with_fetcher(Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(Features {
                frames: 0,
                data: vec![],
            })
        }));
        let decks = Decks::new();
        let buf = encode_deck_message("P5", ID).unwrap();
        handle_datagram(&buf, &decks, &refs);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(fetched.load(Ordering::SeqCst), 0);
        assert!(decks.loaded().is_empty());
    }

    #[test]
    fn invalid_video_id_datagram_is_dropped() {
        let fetched = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&fetched);
        let refs = RefStore::with_fetcher(Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(Features {
                frames: 0,
                data: vec![],
            })
        }));
        let decks = Decks::new();
        for bad in ["\x1b[2Jabc", "\x1b[2Jabcdef", "../../etc/x"] {
            let buf = encode_deck_message("P1", bad).unwrap();
            handle_datagram(&buf, &decks, &refs);
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(fetched.load(Ordering::SeqCst), 0);
        assert!(decks.loaded().is_empty());
    }

    #[test]
    fn an_empty_video_id_still_unloads_the_deck() {
        let refs = RefStore::with_fetcher(Arc::new(|_| bail_fetch()));
        let decks = Decks::new();
        decks.apply("P1", ID);
        handle_datagram(&encode_deck_message("P1", "").unwrap(), &decks, &refs);
        assert!(decks.loaded().is_empty());
    }

    fn bail_fetch() -> anyhow::Result<Features> {
        anyhow::bail!("must not fetch")
    }

    #[test]
    fn spawn_fails_when_the_port_is_taken() {
        let taken = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let result = spawn_deck_listener(
            "127.0.0.1",
            port,
            Arc::new(Decks::new()),
            Arc::new(RefStore::new()),
        );
        assert!(result.is_err());
    }

    #[test]
    fn spawn_fails_for_an_unparsable_host() {
        let result = spawn_deck_listener(
            "not a host",
            0,
            Arc::new(Decks::new()),
            Arc::new(RefStore::new()),
        );
        assert!(result.is_err());
    }
}
