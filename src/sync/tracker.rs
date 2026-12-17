use super::align::Located;

pub const MIN_SCORE: f64 = 0.25;
pub const AGREE_SEC: f64 = 0.3;
pub const MIN_MARGIN: f64 = 0.05;

#[derive(Debug, Clone, Copy)]
pub struct Observation {
    pub located: Option<Located>,
    pub query_start: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verdict {
    /// Follows the current lock's prediction.
    Accept(Located),
    /// Starts a lock: the first one, or a jump to a new position.
    Lock(Located),
    Reject,
}

impl Verdict {
    pub fn located(self) -> Option<Located> {
        match self {
            Verdict::Accept(located) | Verdict::Lock(located) => Some(located),
            Verdict::Reject => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Anchor {
    located: Located,
    query_start: f64,
}

/// Consecutive eligible observations that each agree with the one before.
#[derive(Debug, Clone, Copy)]
struct Chain {
    last: Anchor,
    length: usize,
}

#[derive(Debug)]
enum State {
    Searching { chain: Option<Chain> },
    Locked { last: Anchor, jump: Option<Chain> },
}

pub struct Tracker {
    state: State,
}

fn agrees(earlier: Anchor, later: Anchor) -> bool {
    let moved = later.located.pos - earlier.located.pos;
    let expected = (later.query_start - earlier.query_start) * later.located.rate;
    (moved - expected).abs() <= AGREE_SEC
}

fn is_candidate(located: &Located) -> bool {
    located.score >= MIN_SCORE && located.margin >= MIN_MARGIN
}

/// Extreme rates alias more often: slow rates compress the query onto a short
/// stretch of the reference, fast rates leave a low, flat score.
pub fn observations_to_lock(rate: f64) -> usize {
    if rate < 0.5 {
        4
    } else if rate > 2.0 {
        3
    } else {
        2
    }
}

fn extend(chain: Option<Chain>, anchor: Anchor) -> Chain {
    match chain {
        Some(chain) if agrees(chain.last, anchor) => Chain {
            last: anchor,
            length: chain.length + 1,
        },
        _ => Chain {
            last: anchor,
            length: 1,
        },
    }
}

fn completes(chain: Chain) -> bool {
    chain.length >= observations_to_lock(chain.last.located.rate)
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracker {
    pub fn new() -> Self {
        Self {
            state: State::Searching { chain: None },
        }
    }

    pub fn reset(&mut self) {
        self.state = State::Searching { chain: None };
    }

    pub fn observe(&mut self, obs: Observation) -> Verdict {
        let Some(located) = obs.located else {
            return Verdict::Reject;
        };
        let anchor = Anchor {
            located,
            query_start: obs.query_start,
        };
        match self.state {
            State::Searching { chain } => self.observe_searching(chain, anchor),
            State::Locked { last, jump } => self.observe_locked(last, jump, anchor),
        }
    }

    fn observe_searching(&mut self, chain: Option<Chain>, anchor: Anchor) -> Verdict {
        if !is_candidate(&anchor.located) {
            return Verdict::Reject;
        }
        let chain = extend(chain, anchor);
        if completes(chain) {
            return self.lock_on(anchor);
        }
        self.state = State::Searching { chain: Some(chain) };
        Verdict::Reject
    }

    fn observe_locked(&mut self, last: Anchor, jump: Option<Chain>, anchor: Anchor) -> Verdict {
        if anchor.located.score < MIN_SCORE {
            return Verdict::Reject;
        }
        if agrees(last, anchor) {
            return self.hold(anchor);
        }
        if anchor.located.margin < MIN_MARGIN {
            return Verdict::Reject;
        }
        let jump = extend(jump, anchor);
        if completes(jump) {
            return self.lock_on(anchor);
        }
        self.state = State::Locked {
            last,
            jump: Some(jump),
        };
        Verdict::Reject
    }

    fn lock_on(&mut self, anchor: Anchor) -> Verdict {
        self.set_locked(anchor);
        Verdict::Lock(anchor.located)
    }

    fn hold(&mut self, anchor: Anchor) -> Verdict {
        self.set_locked(anchor);
        Verdict::Accept(anchor.located)
    }

    fn set_locked(&mut self, anchor: Anchor) {
        self.state = State::Locked {
            last: anchor,
            jump: None,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(pos: f64, score: f64, margin: f64, query_start: f64) -> Observation {
        obs_at_rate(pos, 1.0, score, margin, query_start)
    }

    fn obs_at_rate(pos: f64, rate: f64, score: f64, margin: f64, query_start: f64) -> Observation {
        Observation {
            located: Some(Located {
                pos,
                rate,
                score,
                margin,
            }),
            query_start,
        }
    }

    fn good(pos: f64, query_start: f64) -> Observation {
        obs(pos, 0.5, 0.2, query_start)
    }

    fn accepted(verdict: Verdict) -> bool {
        matches!(verdict, Verdict::Accept(_) | Verdict::Lock(_))
    }

    fn locks(verdict: Verdict) -> bool {
        matches!(verdict, Verdict::Lock(_))
    }

    fn locked_tracker() -> Tracker {
        let mut t = Tracker::new();
        t.observe(good(10.0, 0.0));
        assert!(accepted(t.observe(good(12.0, 2.0))));
        t
    }

    fn at_rate(rate: f64, pos0: f64, step: usize) -> Observation {
        let t = 2.0 * step as f64;
        obs_at_rate(pos0 + t * rate, rate, 0.5, 0.2, t)
    }

    fn verdicts(t: &mut Tracker, observations: &[Observation]) -> Vec<&'static str> {
        observations
            .iter()
            .map(|&o| match t.observe(o) {
                Verdict::Reject => "reject",
                Verdict::Accept(_) => "accept",
                Verdict::Lock(_) => "lock",
            })
            .collect()
    }

    #[test]
    fn the_lock_needs_more_agreeing_observations_outside_half_to_double_speed() {
        let cases: [(f64, &[&str]); 7] = [
            (1.0, &["reject", "lock", "accept"]),
            (0.5, &["reject", "lock", "accept"]),
            (2.0, &["reject", "lock", "accept"]),
            (0.3, &["reject", "reject", "reject", "lock", "accept"]),
            (0.49, &["reject", "reject", "reject", "lock", "accept"]),
            (3.0, &["reject", "reject", "lock", "accept"]),
            (2.01, &["reject", "reject", "lock", "accept"]),
        ];
        for (rate, expected) in cases {
            let mut t = Tracker::new();
            let seen: Vec<_> = (0..expected.len())
                .map(|i| at_rate(rate, 10.0, i))
                .collect();
            assert_eq!(verdicts(&mut t, &seen), expected, "rate {rate}");
        }
    }

    #[test]
    fn a_non_agreeing_eligible_observation_restarts_the_chain() {
        let mut t = Tracker::new();
        let seen = [
            at_rate(0.3, 10.0, 0),
            at_rate(0.3, 10.0, 1),
            at_rate(0.3, 10.0, 2),
            at_rate(0.3, 50.0, 3),
            at_rate(0.3, 50.0, 4),
            at_rate(0.3, 50.0, 5),
            at_rate(0.3, 50.0, 6),
        ];
        assert_eq!(
            verdicts(&mut t, &seen),
            ["reject", "reject", "reject", "reject", "reject", "reject", "lock"]
        );
    }

    #[test]
    fn an_ineligible_observation_leaves_the_chain_unchanged() {
        let mut t = Tracker::new();
        let low = obs_at_rate(99.0, 0.3, 0.1, 0.2, 3.0);
        let seen = [
            at_rate(0.3, 10.0, 0),
            at_rate(0.3, 10.0, 1),
            low,
            at_rate(0.3, 10.0, 2),
            at_rate(0.3, 10.0, 3),
        ];
        assert_eq!(
            verdicts(&mut t, &seen),
            ["reject", "reject", "reject", "reject", "lock"]
        );
    }

    #[test]
    fn a_slow_jump_needs_four_agreeing_off_prediction_observations() {
        let mut t = Tracker::new();
        let locked: Vec<_> = (0..4).map(|i| at_rate(0.3, 10.0, i)).collect();
        assert_eq!(verdicts(&mut t, &locked).last(), Some(&"lock"));
        let jumped: Vec<_> = (4..9).map(|i| at_rate(0.3, 80.0, i)).collect();
        assert_eq!(
            verdicts(&mut t, &jumped),
            ["reject", "reject", "reject", "lock", "accept"]
        );
    }

    #[test]
    fn first_observation_is_rejected_second_agreeing_is_accepted() {
        let mut t = Tracker::new();
        assert_eq!(t.observe(good(10.0, 0.0)), Verdict::Reject);
        assert!(accepted(t.observe(good(12.1, 2.0))));
    }

    #[test]
    fn low_score_is_rejected_and_not_a_candidate() {
        let mut t = Tracker::new();
        t.observe(obs(10.0, 0.24, 0.2, 0.0));
        assert_eq!(t.observe(good(12.0, 2.0)), Verdict::Reject);
    }

    #[test]
    fn disagreeing_second_becomes_the_new_candidate() {
        let mut t = Tracker::new();
        t.observe(good(10.0, 0.0));
        assert_eq!(t.observe(good(50.0, 2.0)), Verdict::Reject);
        assert!(accepted(t.observe(good(52.0, 4.0))));
    }

    #[test]
    fn low_margin_before_lock_waits_and_keeps_the_candidate() {
        let mut t = Tracker::new();
        t.observe(good(10.0, 0.0));
        assert_eq!(t.observe(obs(12.0, 0.5, 0.04, 2.0)), Verdict::Reject);
        assert!(accepted(t.observe(good(14.0, 4.0))));
    }

    #[test]
    fn locked_accepts_on_prediction_without_margin() {
        let mut t = locked_tracker();
        assert!(accepted(t.observe(obs(14.0, 0.3, 0.0, 4.0))));
    }

    #[test]
    fn locked_rejects_a_single_off_prediction() {
        let mut t = locked_tracker();
        assert_eq!(t.observe(good(80.0, 4.0)), Verdict::Reject);
    }

    #[test]
    fn two_agreeing_off_prediction_observations_jump() {
        let mut t = locked_tracker();
        t.observe(good(80.0, 4.0));
        assert!(accepted(t.observe(good(82.0, 6.0))));
        assert!(accepted(t.observe(good(84.0, 8.0))));
    }

    #[test]
    fn a_low_margin_off_prediction_pair_does_not_jump() {
        for (first, second) in [(0.04, 0.2), (0.2, 0.04), (0.04, 0.04)] {
            let mut t = locked_tracker();
            t.observe(obs(80.0, 0.5, first, 4.0));
            assert_eq!(
                t.observe(obs(82.0, 0.5, second, 6.0)),
                Verdict::Reject,
                "margins {first} {second}"
            );
            assert!(matches!(t.observe(good(18.0, 8.0)), Verdict::Accept(_)));
        }
    }

    #[test]
    fn on_prediction_accept_clears_the_jump_candidate() {
        let mut t = locked_tracker();
        t.observe(good(80.0, 4.0));
        assert!(accepted(t.observe(good(16.0, 6.0))));
        assert_eq!(t.observe(good(82.0, 8.0)), Verdict::Reject);
    }

    #[test]
    fn the_first_lock_and_a_jump_lock_while_on_prediction_only_accepts() {
        let mut t = Tracker::new();
        t.observe(good(10.0, 0.0));
        assert!(locks(t.observe(good(12.0, 2.0))));
        assert!(matches!(t.observe(good(14.0, 4.0)), Verdict::Accept(_)));
        t.observe(good(80.0, 6.0));
        assert!(locks(t.observe(good(82.0, 8.0))));
        assert!(matches!(t.observe(good(84.0, 10.0)), Verdict::Accept(_)));
    }

    #[test]
    fn missing_location_rejects_without_changing_state() {
        let mut t = Tracker::new();
        t.observe(good(10.0, 0.0));
        let none = Observation {
            located: None,
            query_start: 2.0,
        };
        assert_eq!(t.observe(none), Verdict::Reject);
        assert!(accepted(t.observe(good(12.0, 4.0 - 2.0))));
    }

    #[test]
    fn reset_forgets_the_lock() {
        let mut t = locked_tracker();
        t.reset();
        assert_eq!(t.observe(good(14.0, 4.0)), Verdict::Reject);
    }

    #[test]
    fn remix_rows_are_accepted_from_the_second() {
        let mut t = Tracker::new();
        assert_eq!(t.observe(obs(8.91, 0.39, 0.1, 0.0)), Verdict::Reject);
        assert!(accepted(t.observe(obs(14.92, 0.39, 0.1, 6.0))));
        assert!(accepted(t.observe(obs(20.91, 0.39, 0.1, 12.0))));
    }

    #[test]
    fn silence_while_locked_keeps_the_lock() {
        let mut t = locked_tracker();
        assert_eq!(t.observe(obs(0.0, 0.0, 0.0, 4.0)), Verdict::Reject);
        assert!(accepted(t.observe(obs(16.0, 0.3, 0.0, 6.0))));
    }

    #[test]
    fn a_missing_location_while_locked_keeps_the_lock() {
        let mut t = locked_tracker();
        let none = Observation {
            located: None,
            query_start: 4.0,
        };
        assert_eq!(t.observe(none), Verdict::Reject);
        assert!(accepted(t.observe(obs(16.0, 0.3, 0.0, 6.0))));
    }

    #[test]
    fn agreement_tolerance_is_three_tenths_of_a_second() {
        let mut inside = Tracker::new();
        inside.observe(good(10.0, 0.0));
        assert!(accepted(inside.observe(good(12.29, 2.0))));
        assert!(accepted(inside.observe(good(14.0, 4.0))));

        let mut outside = Tracker::new();
        outside.observe(good(10.0, 0.0));
        assert_eq!(outside.observe(good(12.31, 2.0)), Verdict::Reject);
        let mut early = Tracker::new();
        early.observe(good(10.0, 0.0));
        assert_eq!(early.observe(good(11.69, 2.0)), Verdict::Reject);
    }

    #[test]
    fn agreement_uses_the_later_observations_rate() {
        let mut t = Tracker::new();
        t.observe(obs_at_rate(10.0, 1.0, 0.5, 0.2, 0.0));
        assert!(accepted(t.observe(obs_at_rate(20.6, 1.06, 0.5, 0.2, 10.0))));

        let mut wrong = Tracker::new();
        wrong.observe(obs_at_rate(10.0, 1.06, 0.5, 0.2, 0.0));
        assert_eq!(
            wrong.observe(obs_at_rate(20.6, 1.0, 0.5, 0.2, 10.0)),
            Verdict::Reject
        );
    }
}
