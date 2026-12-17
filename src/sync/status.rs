pub const LOST_AFTER_MISSES: u8 = 3;

/// What one tick saw for a deck.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tick {
    NoReference,
    ReferenceFailed,
    Rejected,
    Accepted { rate: f64 },
    Locked { rate: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StatusLine {
    Fetching,
    ReferenceFailed,
    ReferenceReady,
    Searching,
    NoMatch,
    Locked { rate: f64 },
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Phase {
    #[default]
    New,
    Fetching,
    Failed,
    Ready,
    FirstMiss,
    Searching,
    Locked {
        misses: u8,
    },
    Lost,
}

/// Per-deck progress shown in the terminal, one line per change of state.
#[derive(Debug, Default)]
pub struct DeckStatus {
    phase: Phase,
}

fn step_without_reference(phase: Phase, tick: Tick) -> (Phase, Vec<StatusLine>) {
    match (phase, tick) {
        (Phase::New, Tick::NoReference) => (Phase::Fetching, vec![StatusLine::Fetching]),
        (Phase::New | Phase::Fetching, Tick::ReferenceFailed) => {
            (Phase::Failed, vec![StatusLine::ReferenceFailed])
        }
        // A failed reference stays reported as failed while its retries run.
        (Phase::Fetching | Phase::Failed, Tick::NoReference | Tick::ReferenceFailed) => {
            (phase, Vec::new())
        }
        _ => {
            let (next, lines) = step(Phase::Ready, tick);
            (next, [vec![StatusLine::ReferenceReady], lines].concat())
        }
    }
}

fn step_locked(misses: u8, tick: Tick) -> (Phase, Vec<StatusLine>) {
    match tick {
        Tick::Rejected if misses + 1 >= LOST_AFTER_MISSES => (Phase::Lost, vec![StatusLine::Lost]),
        Tick::Rejected => (Phase::Locked { misses: misses + 1 }, Vec::new()),
        Tick::Accepted { .. } => (Phase::Locked { misses: 0 }, Vec::new()),
        Tick::Locked { rate } => (
            Phase::Locked { misses: 0 },
            vec![StatusLine::Locked { rate }],
        ),
        Tick::NoReference | Tick::ReferenceFailed => (Phase::Locked { misses }, Vec::new()),
    }
}

fn step_rejected_unlocked(phase: Phase) -> (Phase, Vec<StatusLine>) {
    match phase {
        Phase::Ready => (Phase::FirstMiss, vec![StatusLine::Searching]),
        Phase::FirstMiss | Phase::Lost => (Phase::Searching, vec![StatusLine::NoMatch]),
        _ => (phase, Vec::new()),
    }
}

fn step_unlocked(phase: Phase, tick: Tick) -> (Phase, Vec<StatusLine>) {
    match tick {
        Tick::Accepted { rate } | Tick::Locked { rate } => (
            Phase::Locked { misses: 0 },
            vec![StatusLine::Locked { rate }],
        ),
        Tick::Rejected => step_rejected_unlocked(phase),
        Tick::NoReference | Tick::ReferenceFailed => (phase, Vec::new()),
    }
}

fn step(phase: Phase, tick: Tick) -> (Phase, Vec<StatusLine>) {
    match phase {
        Phase::New | Phase::Fetching | Phase::Failed => step_without_reference(phase, tick),
        Phase::Locked { misses } => step_locked(misses, tick),
        Phase::Ready | Phase::FirstMiss | Phase::Searching | Phase::Lost => {
            step_unlocked(phase, tick)
        }
    }
}

impl DeckStatus {
    pub fn observe(&mut self, tick: Tick) -> Vec<StatusLine> {
        let (next, lines) = step(self.phase, tick);
        self.phase = next;
        lines
    }
}

pub fn describe(line: StatusLine, video_id: &str) -> String {
    match line {
        StatusLine::Fetching => format!("fetching {video_id:?}"),
        StatusLine::ReferenceFailed => "reference failed (retrying)".to_string(),
        StatusLine::ReferenceReady => "reference ready".to_string(),
        StatusLine::Searching => "searching".to_string(),
        StatusLine::NoMatch => "searching (no match)".to_string(),
        StatusLine::Locked { rate } => format!("locked \u{00d7}{rate:.2}"),
        StatusLine::Lost => "lost".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use StatusLine as L;
    use Tick as T;

    fn run(ticks: &[Tick]) -> Vec<Vec<StatusLine>> {
        let mut status = DeckStatus::default();
        ticks.iter().map(|&tick| status.observe(tick)).collect()
    }

    const NONE: Vec<StatusLine> = Vec::new();

    type Case = (&'static str, Vec<Tick>, Vec<Vec<StatusLine>>);

    #[test]
    fn prints_only_when_the_state_changes() {
        let cases: Vec<Case> = vec![
            (
                "fetch, then search, no match, then lock",
                vec![
                    T::NoReference,
                    T::NoReference,
                    T::Rejected,
                    T::Rejected,
                    T::Rejected,
                    T::Locked { rate: 1.25 },
                    T::Accepted { rate: 1.26 },
                ],
                vec![
                    vec![L::Fetching],
                    NONE,
                    vec![L::ReferenceReady, L::Searching],
                    vec![L::NoMatch],
                    NONE,
                    vec![L::Locked { rate: 1.25 }],
                    NONE,
                ],
            ),
            (
                "a cached reference locks without fetching",
                vec![T::Rejected, T::Locked { rate: 1.0 }],
                vec![
                    vec![L::ReferenceReady, L::Searching],
                    vec![L::Locked { rate: 1.0 }],
                ],
            ),
            (
                "a reference ready on the locking tick",
                vec![T::NoReference, T::Locked { rate: 2.0 }],
                vec![
                    vec![L::Fetching],
                    vec![L::ReferenceReady, L::Locked { rate: 2.0 }],
                ],
            ),
            (
                "a jump re-locks",
                vec![
                    T::Rejected,
                    T::Locked { rate: 1.0 },
                    T::Rejected,
                    T::Locked { rate: 1.5 },
                ],
                vec![
                    vec![L::ReferenceReady, L::Searching],
                    vec![L::Locked { rate: 1.0 }],
                    NONE,
                    vec![L::Locked { rate: 1.5 }],
                ],
            ),
            (
                "two misses keep the lock, an accept resets the count",
                vec![
                    T::Rejected,
                    T::Locked { rate: 1.0 },
                    T::Rejected,
                    T::Rejected,
                    T::Accepted { rate: 1.0 },
                    T::Rejected,
                    T::Rejected,
                ],
                vec![
                    vec![L::ReferenceReady, L::Searching],
                    vec![L::Locked { rate: 1.0 }],
                    NONE,
                    NONE,
                    NONE,
                    NONE,
                    NONE,
                ],
            ),
            (
                "three misses lose the lock, then search, then an on-prediction accept locks",
                vec![
                    T::Rejected,
                    T::Locked { rate: 1.0 },
                    T::Rejected,
                    T::Rejected,
                    T::Rejected,
                    T::Rejected,
                    T::Rejected,
                    T::Accepted { rate: 1.0 },
                ],
                vec![
                    vec![L::ReferenceReady, L::Searching],
                    vec![L::Locked { rate: 1.0 }],
                    NONE,
                    NONE,
                    vec![L::Lost],
                    vec![L::NoMatch],
                    NONE,
                    vec![L::Locked { rate: 1.0 }],
                ],
            ),
            (
                "lost then accepted at once re-locks without searching",
                vec![
                    T::Locked { rate: 1.0 },
                    T::Rejected,
                    T::Rejected,
                    T::Rejected,
                    T::Accepted { rate: 1.1 },
                ],
                vec![
                    vec![L::ReferenceReady, L::Locked { rate: 1.0 }],
                    NONE,
                    NONE,
                    vec![L::Lost],
                    vec![L::Locked { rate: 1.1 }],
                ],
            ),
            (
                "a failed fetch is shown once, kept through retries, and cleared when one succeeds",
                vec![
                    T::NoReference,
                    T::ReferenceFailed,
                    T::ReferenceFailed,
                    T::NoReference,
                    T::ReferenceFailed,
                    T::Rejected,
                ],
                vec![
                    vec![L::Fetching],
                    vec![L::ReferenceFailed],
                    NONE,
                    NONE,
                    NONE,
                    vec![L::ReferenceReady, L::Searching],
                ],
            ),
            (
                "a fetch that failed before the first tick",
                vec![T::ReferenceFailed, T::NoReference, T::Locked { rate: 1.0 }],
                vec![
                    vec![L::ReferenceFailed],
                    NONE,
                    vec![L::ReferenceReady, L::Locked { rate: 1.0 }],
                ],
            ),
        ];
        for (label, ticks, expected) in cases {
            assert_eq!(run(&ticks), expected, "{label}");
        }
    }

    #[test]
    fn describes_each_line_for_the_terminal() {
        let id = "NDCTFWmI1Bw";
        assert_eq!(describe(L::Fetching, id), "fetching \"NDCTFWmI1Bw\"");
        assert_eq!(describe(L::ReferenceReady, id), "reference ready");
        assert_eq!(describe(L::Searching, id), "searching");
        assert_eq!(describe(L::NoMatch, id), "searching (no match)");
        assert_eq!(
            describe(L::Fetching, "\u{1b}[2J"),
            "fetching \"\\u{1b}[2J\""
        );
        assert_eq!(
            describe(L::Locked { rate: 1.25 }, id),
            "locked \u{00d7}1.25"
        );
        assert_eq!(describe(L::Lost, id), "lost");
        assert_eq!(
            describe(L::ReferenceFailed, id),
            "reference failed (retrying)"
        );
    }
}
