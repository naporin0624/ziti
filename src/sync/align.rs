use super::features::{frames_to_secs, Features, BANDS, HOP, NFFT, SR};
use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::cell::RefCell;
use std::sync::Arc;

const RUNNER_UP_EXCLUSION_SECS: f64 = 2.0;
const MIN_RATE: f64 = 0.25;
const MAX_RATE: f64 = 4.0;
const RATE_STEP: f64 = 1.03;
const FINE_RATES: usize = 13;
const COARSE_KEEP: usize = 3;
const BLUR_FRAMES: usize = 9;
const DECIMATE: usize = 4;
const ENERGY_FLOOR: f64 = 1e-9;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Located {
    pub pos: f64,
    pub rate: f64,
    pub score: f64,
    pub margin: f64,
}

struct Candidate {
    rate: f64,
    scores: Vec<f64>,
    best: usize,
}

impl Candidate {
    fn score(&self) -> f64 {
        self.scores[self.best]
    }
}

struct ReferenceSpectra {
    size: usize,
    pairs: Vec<Vec<Complex<f32>>>,
    energy_prefix: Vec<f64>,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
}

/// Correlation of one reference against queries stretched to at most `capacity` frames.
struct Searcher {
    frames: usize,
    capacity: usize,
    spectra: ReferenceSpectra,
}

/// A reference prepared for queries of up to `query_frames` frames.
pub struct Matcher {
    query_frames: usize,
    full: Searcher,
    coarse: Searcher,
}

thread_local! {
    static PLANNER: RefCell<FftPlanner<f32>> = RefCell::new(FftPlanner::new());
}

fn plans(size: usize) -> (Arc<dyn Fft<f32>>, Arc<dyn Fft<f32>>) {
    PLANNER.with(|planner| {
        let mut planner = planner.borrow_mut();
        (
            planner.plan_fft_forward(size),
            planner.plan_fft_inverse(size),
        )
    })
}

fn frame_energy_prefix(features: &Features) -> Vec<f64> {
    std::iter::once(0.0)
        .chain(features.data.chunks(BANDS).scan(0.0, |acc, row| {
            *acc += row
                .iter()
                .map(|&v| f64::from(v) * f64::from(v))
                .sum::<f64>();
            Some(*acc)
        }))
        .collect()
}

/// Two real bands packed as one complex signal: the real part of the packed
/// cross-correlation is the sum of both bands' correlations.
fn band_pair_spectrum(
    features: &Features,
    pair: usize,
    size: usize,
    fft: &Arc<dyn Fft<f32>>,
) -> Vec<Complex<f32>> {
    let mut buf = vec![Complex::new(0.0, 0.0); size];
    for (slot, row) in buf.iter_mut().zip(features.data.chunks(BANDS)) {
        *slot = Complex::new(row[2 * pair], row[2 * pair + 1]);
    }
    fft.process(&mut buf);
    buf
}

impl ReferenceSpectra {
    fn new(reference: &Features, size: usize) -> Self {
        let (forward, inverse) = plans(size);
        let pairs = (0..BANDS / 2)
            .map(|pair| band_pair_spectrum(reference, pair, size, &forward))
            .collect();
        Self {
            size,
            pairs,
            energy_prefix: frame_energy_prefix(reference),
            forward,
            inverse,
        }
    }

    fn correlation_sums(&self, query: &Features) -> Vec<Complex<f32>> {
        let mut acc = vec![Complex::new(0.0, 0.0); self.size];
        for (pair, reference) in self.pairs.iter().enumerate() {
            let spectrum = band_pair_spectrum(query, pair, self.size, &self.forward);
            for ((slot, r), q) in acc.iter_mut().zip(reference).zip(&spectrum) {
                *slot += r * q.conj();
            }
        }
        self.inverse.process(&mut acc);
        acc
    }

    fn scores(&self, reference_frames: usize, query: &Features) -> Vec<f64> {
        let offsets = reference_frames + 1 - query.frames;
        let query_energy = *frame_energy_prefix(query).last().unwrap_or(&0.0);
        let correlation = self.correlation_sums(query);
        let norm = self.size as f64;
        (0..offsets)
            .map(|k| {
                let window = self.energy_prefix[k + query.frames] - self.energy_prefix[k];
                let den = (window * query_energy).sqrt() + ENERGY_FLOOR;
                f64::from(correlation[k].re) / norm / den
            })
            .collect()
    }
}

pub fn stretch(query: &Features, rate: f64) -> Features {
    let frames = (query.frames as f64 * rate).round() as usize;
    let last = query.frames.saturating_sub(1);
    let step = if frames > 1 {
        last as f64 / (frames - 1) as f64
    } else {
        0.0
    };
    let data = (0..frames)
        .flat_map(|i| {
            let src = i as f64 * step;
            let lo = (src.floor() as usize).min(last);
            let hi = (lo + 1).min(last);
            let frac = (src - lo as f64) as f32;
            (0..BANDS).map(move |band| (lo, hi, frac, band))
        })
        .map(|(lo, hi, frac, band)| {
            query.data[lo * BANDS + band] * (1.0 - frac) + query.data[hi * BANDS + band] * frac
        })
        .collect();
    Features { frames, data }
}

/// Box blur of `BLUR_FRAMES` (zero outside the edges), keeping every `DECIMATE`th frame.
pub fn coarsen(features: &Features) -> Features {
    let half = BLUR_FRAMES / 2;
    let frames = features.frames.div_ceil(DECIMATE);
    let data = (0..frames)
        .flat_map(|i| {
            let centre = i * DECIMATE;
            let lo = centre.saturating_sub(half);
            let hi = (centre + half + 1).min(features.frames);
            (0..BANDS).map(move |band| {
                let sum: f32 = (lo..hi).map(|j| features.data[j * BANDS + band]).sum();
                sum / BLUR_FRAMES as f32
            })
        })
        .collect();
    Features { frames, data }
}

fn geomspace(lo: f64, hi: f64, count: usize) -> impl Iterator<Item = f64> {
    let last = count.saturating_sub(1).max(1) as f64;
    (0..count).map(move |i| lo * (hi / lo).powf(i as f64 / last))
}

pub fn coarse_rates() -> impl Iterator<Item = f64> {
    let count = ((MAX_RATE / MIN_RATE).ln() / RATE_STEP.ln()) as usize + 1;
    geomspace(MIN_RATE, MAX_RATE, count)
}

pub fn fine_rates(center: f64) -> impl Iterator<Item = f64> {
    geomspace(center / RATE_STEP, center * RATE_STEP, FINE_RATES)
        .map(|rate| rate.clamp(MIN_RATE, MAX_RATE))
}

fn max_searched_rate() -> f64 {
    MAX_RATE
}

fn max_stretched_frames(query_frames: usize) -> usize {
    (query_frames as f64 * max_searched_rate()).ceil() as usize + 1
}

/// Frames are analysed by their window centre, so a stretched query lands
/// `(rate - 1) × NFFT / 2` samples late; this undoes that offset.
fn window_centre_offset_secs(rate: f64) -> f64 {
    (rate - 1.0) * (NFFT / 2) as f64 / f64::from(SR)
}

fn argmax_first(scores: &[f64]) -> usize {
    scores
        .iter()
        .enumerate()
        .fold(0, |best, (i, &s)| if s > scores[best] { i } else { best })
}

impl Searcher {
    fn new(reference: &Features, query_frames: usize) -> Self {
        let capacity = max_stretched_frames(query_frames);
        let size = (reference.frames + capacity).next_power_of_two();
        Self {
            frames: reference.frames,
            capacity,
            spectra: ReferenceSpectra::new(reference, size),
        }
    }

    fn candidate(&self, query: &Features, rate: f64) -> Option<Candidate> {
        let stretched = stretch(query, rate);
        debug_assert!(
            stretched.frames <= self.capacity,
            "stretched query of {} frames exceeds the FFT capacity {}",
            stretched.frames,
            self.capacity
        );
        if stretched.frames == 0 || stretched.frames > self.frames {
            return None;
        }
        let scores = self.spectra.scores(self.frames, &stretched);
        let best = argmax_first(&scores);
        Some(Candidate { rate, scores, best })
    }
}

fn better(current: Option<Candidate>, next: Option<Candidate>) -> Option<Candidate> {
    match (current, next) {
        (Some(a), Some(b)) if b.score() > a.score() => Some(b),
        (None, b) => b,
        (a, _) => a,
    }
}

fn runner_up(scores: &[f64], best: usize) -> f64 {
    let exclusion = (RUNNER_UP_EXCLUSION_SECS * f64::from(SR) / HOP as f64) as usize;
    let lo = best.saturating_sub(exclusion);
    let hi = (best + exclusion).min(scores.len());
    scores[..lo]
        .iter()
        .chain(&scores[hi..])
        .copied()
        .fold(None, |top: Option<f64>, s| {
            Some(top.map_or(s, |t| t.max(s)))
        })
        .unwrap_or(0.0)
}

fn top_rates(scored: Vec<(f64, f64)>, keep: usize) -> Vec<f64> {
    let mut scored = scored;
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored
        .into_iter()
        .take(keep)
        .map(|(_, rate)| rate)
        .collect()
}

fn to_located(best: &Candidate) -> Located {
    let score = best.score();
    Located {
        pos: frames_to_secs(best.best) - window_centre_offset_secs(best.rate),
        rate: best.rate,
        score,
        margin: score - runner_up(&best.scores, best.best),
    }
}

impl Matcher {
    pub fn new(reference: &Features, query_frames: usize) -> Self {
        let coarse = coarsen(reference);
        Self {
            query_frames,
            full: Searcher::new(reference, query_frames),
            coarse: Searcher::new(&coarse, query_frames.div_ceil(DECIMATE)),
        }
    }

    pub fn fits(&self, query: &Features) -> bool {
        query.frames <= self.query_frames
    }

    fn coarse_candidates(&self, query: &Features) -> Vec<f64> {
        let coarse = coarsen(query);
        let scored = coarse_rates()
            .filter_map(|rate| self.coarse.candidate(&coarse, rate))
            .map(|c| (c.score(), c.rate))
            .collect();
        top_rates(scored, COARSE_KEEP)
    }

    pub fn locate(&self, query: &Features) -> Option<Located> {
        if query.frames == 0 || !self.fits(query) {
            return None;
        }
        let best = self
            .coarse_candidates(query)
            .into_iter()
            .flat_map(fine_rates)
            .fold(None, |best, rate| {
                better(best, self.full.candidate(query, rate))
            })?;
        Some(to_located(&best))
    }
}

pub fn locate(reference: &Features, query: &Features) -> Option<Located> {
    Matcher::new(reference, query.frames).locate(query)
}

/// Matchers kept across ticks; each holds its reference so the pointer key stays valid.
#[derive(Default)]
pub struct MatcherCache {
    entries: Vec<(Arc<Features>, Matcher)>,
}

impl MatcherCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn locate(&mut self, reference: &Arc<Features>, query: &Features) -> Option<Located> {
        self.matcher(reference, query).locate(query)
    }

    pub fn retain(&mut self, references: &[Arc<Features>]) {
        self.entries
            .retain(|(kept, _)| references.iter().any(|r| Arc::ptr_eq(kept, r)));
    }

    fn matcher(&mut self, reference: &Arc<Features>, query: &Features) -> &Matcher {
        let found = self
            .entries
            .iter()
            .position(|(kept, matcher)| Arc::ptr_eq(kept, reference) && matcher.fits(query));
        let index = found.unwrap_or_else(|| self.rebuild(reference, query));
        &self.entries[index].1
    }

    fn rebuild(&mut self, reference: &Arc<Features>, query: &Features) -> usize {
        self.entries
            .retain(|(kept, _)| !Arc::ptr_eq(kept, reference));
        let matcher = Matcher::new(reference, query.frames);
        self.entries.push((Arc::clone(reference), matcher));
        self.entries.len() - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::features::{features, BANDS, HOP, NFFT, SR};

    struct Lcg(u64);

    impl Lcg {
        fn next_unit(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) as f32) / (1u64 << 31) as f32
        }
    }

    fn click_train(seconds: f32) -> Vec<f32> {
        let mut rng = Lcg(0x5eed);
        let mut x = vec![0.0; (seconds * SR as f32) as usize];
        let mut at = 0usize;
        while at + 300 < x.len() {
            let level = 0.4 + 0.6 * rng.next_unit();
            for (i, slot) in x[at..at + 300].iter_mut().enumerate() {
                *slot = (rng.next_unit() * 2.0 - 1.0) * level * (-(i as f32) / 60.0).exp();
            }
            at += ((0.15 + 0.5 * rng.next_unit()) * SR as f32) as usize;
        }
        x
    }

    fn resample_samples(x: &[f32], rate: f64) -> Vec<f32> {
        let out_len = (x.len() as f64 / rate) as usize;
        (0..out_len)
            .map(|i| {
                let src = i as f64 * rate;
                let lo = src.floor() as usize;
                let hi = (lo + 1).min(x.len() - 1);
                let f = (src - lo as f64) as f32;
                x[lo] * (1.0 - f) + x[hi] * f
            })
            .collect()
    }

    fn slice_secs(x: &[f32], start_frame: usize, secs: f64) -> &[f32] {
        let start = start_frame * HOP;
        &x[start..start + (secs * f64::from(SR)) as usize]
    }

    const START_FRAME: usize = 2_300; // 22.95 s

    fn start_secs() -> f64 {
        (START_FRAME * HOP) as f64 / f64::from(SR)
    }

    #[test]
    fn locates_unstretched_query() {
        let signal = click_train(60.0);
        let reference = features(&signal);
        let query = features(slice_secs(&signal, START_FRAME, 6.0));
        let found = locate(&reference, &query).expect("located");
        assert!((found.pos - start_secs()).abs() < 0.02, "pos {}", found.pos);
        assert!((found.rate - 1.0).abs() < 0.004, "rate {}", found.rate);
        assert!(found.score > 0.5, "score {}", found.score);
        assert!(found.margin > 0.0, "margin {}", found.margin);
    }

    #[test]
    fn locates_query_played_6_percent_faster() {
        let signal = click_train(60.0);
        let reference = features(&signal);
        let source = slice_secs(&signal, START_FRAME, 6.0 * 1.06);
        let query = features(&resample_samples(source, 1.06));
        let found = locate(&reference, &query).expect("located");
        assert!((found.rate - 1.06).abs() < 0.004, "rate {}", found.rate);
        assert!((found.pos - start_secs()).abs() < 0.03, "pos {}", found.pos);
    }

    fn locate_resampled(rate: f64) -> Located {
        let signal = click_train(60.0);
        let reference = features(&signal);
        let source = slice_secs(&signal, START_FRAME, 6.0 * rate);
        let query = features(&resample_samples(source, rate));
        locate(&reference, &query).expect("located")
    }

    #[test]
    fn locates_query_played_twice_as_fast() {
        let found = locate_resampled(2.0);
        assert!((found.rate - 2.0).abs() < 0.01, "rate {}", found.rate);
        assert!((found.pos - start_secs()).abs() < 0.05, "pos {}", found.pos);
    }

    #[test]
    fn locates_query_played_at_half_speed() {
        let found = locate_resampled(0.5);
        assert!((found.rate - 0.5).abs() < 0.01, "rate {}", found.rate);
        assert!((found.pos - start_secs()).abs() < 0.05, "pos {}", found.pos);
    }

    #[test]
    fn silent_query_scores_zero_not_nan() {
        let reference = features(&click_train(30.0));
        let query = features(&vec![0.0; 6 * SR as usize]);
        let found = locate(&reference, &query).expect("located");
        assert_eq!(found.score, 0.0);
        assert!(found.pos.is_finite() && found.rate.is_finite() && found.margin.is_finite());
    }

    #[test]
    fn reference_shorter_than_the_slowest_stretch_is_none() {
        let reference = features(&click_train(1.0));
        let query = features(&click_train(6.0));
        assert!(locate(&reference, &query).is_none());
    }

    #[test]
    fn a_query_longer_than_the_matcher_was_built_for_is_none() {
        let signal = click_train(30.0);
        let matcher = Matcher::new(&features(&signal), 100);
        let query = features(slice_secs(&signal, 0, 6.0));
        assert!(!matcher.fits(&query));
        assert!(matcher.locate(&query).is_none());
    }

    #[test]
    fn coarse_rates_span_a_quarter_to_four_in_3_percent_steps() {
        let rates: Vec<f64> = coarse_rates().collect();
        assert_eq!(rates.len(), 94);
        assert!((rates[0] - 0.25).abs() < 1e-12);
        assert!((rates[93] - 4.0).abs() < 1e-12);
        let ratio = rates[1] / rates[0];
        assert!((ratio - 1.03).abs() < 1e-3, "ratio {ratio}");
    }

    #[test]
    fn fine_rates_are_13_around_the_center_within_3_percent() {
        let rates: Vec<f64> = fine_rates(2.0).collect();
        assert_eq!(rates.len(), 13);
        assert!((rates[0] - 2.0 / 1.03).abs() < 1e-12);
        assert!((rates[6] - 2.0).abs() < 1e-12);
        assert!((rates[12] - 2.0 * 1.03).abs() < 1e-12);
    }

    #[test]
    fn fine_rates_stay_inside_the_searched_range() {
        for center in [0.25, 4.0] {
            assert!(fine_rates(center).all(|r| (MIN_RATE..=MAX_RATE).contains(&r)));
        }
        let top: Vec<f64> = fine_rates(4.0).collect();
        assert_eq!(top.len(), 13);
        assert!((top[0] - 4.0 / 1.03).abs() < 1e-12);
        assert_eq!(top[12], MAX_RATE);
    }

    #[test]
    fn coarsen_blurs_with_zero_padded_edges_and_keeps_every_fourth_frame() {
        let input = Features {
            frames: 10,
            data: (0..10 * BANDS).map(|i| (i / BANDS) as f32).collect(),
        };
        let coarse = coarsen(&input);
        assert_eq!(coarse.frames, 3);
        assert_eq!(coarse.data.len(), 3 * BANDS);
        let expect = |frames: std::ops::Range<usize>| frames.sum::<usize>() as f32 / 9.0;
        assert!((coarse.data[0] - expect(0..5)).abs() < 1e-6);
        assert!((coarse.data[BANDS] - expect(0..9)).abs() < 1e-6);
        assert!((coarse.data[2 * BANDS] - expect(4..10)).abs() < 1e-6);
        assert!((coarse.data[2 * BANDS + 5] - expect(4..10)).abs() < 1e-6);
    }

    #[test]
    fn window_centre_offset_is_zero_at_unit_rate_and_scales_with_rate() {
        assert_eq!(window_centre_offset_secs(1.0), 0.0);
        let half_window = (NFFT / 2) as f64 / f64::from(SR);
        assert!((window_centre_offset_secs(2.0) - half_window).abs() < 1e-12);
        assert!((window_centre_offset_secs(0.5) + half_window / 2.0).abs() < 1e-12);
    }

    #[test]
    fn stretch_rounds_length_and_interpolates_linearly() {
        let query = Features {
            frames: 4,
            data: (0..4 * BANDS).map(|i| (i / BANDS) as f32).collect(),
        };
        let longer = stretch(&query, 1.5);
        assert_eq!(longer.frames, 6);
        assert_eq!(longer.data.len(), 6 * BANDS);
        assert!((longer.data[0] - 0.0).abs() < 1e-6);
        assert!((longer.data[5 * BANDS] - 3.0).abs() < 1e-6);
        assert!((longer.data[BANDS] - 0.6).abs() < 1e-5);
        assert_eq!(stretch(&query, 1.0).data, query.data);
    }

    #[test]
    fn matcher_cache_keeps_one_matcher_per_reference_and_evicts_unloaded_ones() {
        let signal = click_train(30.0);
        let first = Arc::new(features(&signal));
        let second = Arc::new(features(&signal));
        let short = features(slice_secs(&signal, START_FRAME / 2, 3.0));
        let long = features(slice_secs(&signal, START_FRAME / 2, 6.0));
        let mut cache = MatcherCache::new();
        assert!(cache.locate(&first, &long).is_some());
        assert!(cache.locate(&first, &short).is_some());
        assert_eq!(cache.len(), 1);
        assert!(cache.locate(&second, &short).is_some());
        assert_eq!(cache.len(), 2);
        cache.retain(&[Arc::clone(&second)]);
        assert_eq!(cache.len(), 1);
        cache.retain(&[]);
        assert!(cache.is_empty());
    }

    #[test]
    fn matcher_cache_rebuilds_for_a_longer_query() {
        let signal = click_train(30.0);
        let reference = Arc::new(features(&signal));
        let short = features(slice_secs(&signal, START_FRAME / 2, 3.0));
        let long = features(slice_secs(&signal, START_FRAME / 2, 6.0));
        let mut cache = MatcherCache::new();
        cache.locate(&reference, &short);
        let found = cache.locate(&reference, &long).expect("located");
        assert_eq!(cache.len(), 1);
        assert!(
            (found.pos - start_secs() / 2.0).abs() < 0.03,
            "pos {}",
            found.pos
        );
    }

    #[test]
    #[ignore = "timing; run with --release -- --ignored --nocapture"]
    fn times_one_locate_on_a_180s_reference() {
        let signal = click_train(180.0);
        let reference = features(&signal);
        let query = features(slice_secs(&signal, START_FRAME, 6.0));
        let started = std::time::Instant::now();
        let matcher = Matcher::new(&reference, query.frames);
        let prepared = started.elapsed();
        let found = matcher.locate(&query).expect("located");
        let cold = started.elapsed();
        let warm_start = std::time::Instant::now();
        matcher.locate(&query).expect("located");
        let warm = warm_start.elapsed();
        println!(
            "180 s reference: prepare {prepared:?}, cold locate {cold:?}, warm locate {warm:?}, pos {:.2}",
            found.pos
        );
    }
}
