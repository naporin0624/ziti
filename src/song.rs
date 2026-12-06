use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub struct Song {
    pub artist: String,
    pub title: String,
    /// Position (seconds) within the track where the recognized snippet sits.
    pub offset: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

pub const RESEND_AFTER: Duration = Duration::from_secs(60);

/// Sends every newly recognized song at once, but never the same rendered text
/// twice within `RESEND_AFTER`, so a false match in between (A, X, A) does not
/// re-send A. Keyed on the rendered string, as that is what reaches the receiver.
#[derive(Default)]
pub struct RecentSender {
    sent: Vec<(String, Instant)>,
}

impl RecentSender {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn should_send(&mut self, key: &str, now: Instant) -> bool {
        self.sent
            .retain(|(_, at)| now.saturating_duration_since(*at) < RESEND_AFTER);
        if self.sent.iter().any(|(sent, _)| sent == key) {
            return false;
        }
        self.sent.push((key.to_string(), now));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(keys: &[(&str, u64)]) -> Vec<bool> {
        let base = Instant::now();
        let mut sender = RecentSender::new();
        keys.iter()
            .map(|(k, secs)| sender.should_send(k, base + Duration::from_secs(*secs)))
            .collect()
    }

    #[test]
    fn the_first_recognition_is_sent_immediately() {
        assert_eq!(run(&[("A", 0)]), vec![true]);
    }

    #[test]
    fn a_song_returning_within_a_minute_is_not_resent() {
        assert_eq!(
            run(&[("A", 0), ("X", 10), ("A", 20)]),
            vec![true, true, false]
        );
    }

    #[test]
    fn a_song_is_sent_again_after_a_minute() {
        assert_eq!(run(&[("A", 0), ("A", 61)]), vec![true, true]);
    }

    #[test]
    fn different_songs_are_each_sent() {
        assert_eq!(run(&[("A", 0), ("B", 10)]), vec![true, true]);
    }

    #[test]
    fn a_suppressed_sighting_does_not_extend_the_window() {
        assert_eq!(
            run(&[("A", 0), ("X", 10), ("A", 50), ("A", 61)]),
            vec![true, true, false, true]
        );
    }
}
