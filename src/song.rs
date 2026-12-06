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

/// Passes a song once it has been observed twice in a row, then stays quiet
/// until a different key intervenes. Keyed on the rendered string so that two
/// distinct tracks collapsing to the same text under `--format` count as one.
pub struct Confirmer {
    last: Option<String>,
    confirmed: bool,
}

impl Confirmer {
    pub fn new() -> Self {
        Confirmer {
            last: None,
            confirmed: false,
        }
    }

    pub fn is_confirmed(&mut self, key: &str) -> bool {
        if self.last.as_deref() != Some(key) {
            self.last = Some(key.to_string());
            self.confirmed = false;
            return false;
        }
        let first_confirmation = !self.confirmed;
        self.confirmed = true;
        first_confirmation
    }
}

impl Default for Confirmer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(keys: &[&str]) -> Vec<bool> {
        let mut c = Confirmer::new();
        keys.iter().map(|k| c.is_confirmed(k)).collect()
    }

    #[test]
    fn confirms_on_the_second_consecutive_observation_only_once() {
        assert_eq!(
            run(&["A", "A", "A", "B", "A", "A"]),
            vec![false, true, false, false, false, true]
        );
    }

    #[test]
    fn a_single_observation_is_never_confirmed() {
        assert_eq!(run(&["A", "B", "C"]), vec![false, false, false]);
    }

    #[test]
    fn a_confirmed_song_stays_quiet_while_it_continues() {
        assert_eq!(run(&["A", "A", "A", "A"]), vec![false, true, false, false]);
    }
}
