use std::process::Command;
use ziti::sync::align::{locate, Located};
use ziti::sync::features::{features, Features, SR};
use ziti::sync::tracker::{Observation, Tracker, Verdict, MIN_MARGIN, MIN_SCORE};

const QUERY_SECS: f64 = 6.0;
const TOLERANCE_SECS: f64 = 0.03;
const WIDE_TOLERANCE_SECS: f64 = 0.12;
const MAX_ATEMPO: f64 = 2.0;
const MIN_ATEMPO: f64 = 0.5;
const MIX_OFFSET_SECS: f64 = 60.0;

fn decode(path: &str, start: f64, secs: f64, filter: Option<&str>) -> Vec<f32> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-v",
        "error",
        "-ss",
        &start.to_string(),
        "-t",
        &secs.to_string(),
    ])
    .args(["-i", path]);
    if let Some(filter) = filter {
        cmd.args(["-af", filter]);
    }
    cmd.args(["-ac", "1", "-ar", &SR.to_string(), "-f", "f32le", "-"]);
    let out = cmd.output().expect("ffmpeg runs");
    assert!(out.status.success(), "ffmpeg failed");
    out.stdout
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
}

fn query_samples(path: &str, start: f64, filter: Option<&str>) -> Vec<f32> {
    tempo_query_samples(path, start, 1.2, filter)
}

fn tempo_query_samples(path: &str, start: f64, tempo: f64, filter: Option<&str>) -> Vec<f32> {
    let mut samples = decode(path, start, QUERY_SECS * tempo + 1.0, filter);
    samples.truncate((QUERY_SECS * f64::from(SR)) as usize);
    samples
}

/// ffmpeg's atempo accepts 0.5..=2.0 per filter, so larger factors are chained.
fn atempo_chain(tempo: f64) -> String {
    let mut stages = Vec::new();
    let mut rest = tempo;
    while rest > MAX_ATEMPO {
        stages.push(MAX_ATEMPO);
        rest /= MAX_ATEMPO;
    }
    while rest < MIN_ATEMPO {
        stages.push(MIN_ATEMPO);
        rest /= MIN_ATEMPO;
    }
    stages.push(rest);
    stages
        .iter()
        .map(|s| format!("atempo={s}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn mix_half(samples: &[f32], other: &[f32]) -> Vec<f32> {
    samples
        .iter()
        .zip(other)
        .map(|(a, b)| a * 0.6 + b * 0.6)
        .collect()
}

fn assert_located(reference: &Features, truth: f64, label: &str, query: &[f32]) {
    assert_located_within(reference, truth, label, query, TOLERANCE_SECS);
}

fn assert_located_within(
    reference: &Features,
    truth: f64,
    label: &str,
    query: &[f32],
    tolerance: f64,
) {
    let found = locate(reference, &features(query)).expect("located");
    let err = found.pos - truth;
    println!(
        "{label}: truth {truth:.2} pos {:.2} err {err:+.3} rate {:.3} score {:.3} margin {:.3}",
        found.pos, found.rate, found.score, found.margin
    );
    assert!(err.abs() <= tolerance, "{label}: err {err}");
}

#[test]
#[ignore = "needs ffmpeg and ZITI_ALIGN_FIXTURE=<audio file>"]
fn locates_synthetic_cases_within_30ms() {
    let Ok(path) = std::env::var("ZITI_ALIGN_FIXTURE") else {
        eprintln!("ZITI_ALIGN_FIXTURE is not set; skipping");
        return;
    };
    let reference = features(&decode(&path, 0.0, 1.0e6, None));
    for truth in [20.0, 45.5, 75.25, 110.0] {
        assert_located(
            &reference,
            truth,
            &format!("plain {truth}"),
            &query_samples(&path, truth, None),
        );
    }
    for (truth, filter) in [(30.0, "atempo=1.06"), (90.0, "atempo=0.95")] {
        assert_located(
            &reference,
            truth,
            filter,
            &query_samples(&path, truth, Some(filter)),
        );
    }
    let other = decode(&path, MIX_OFFSET_SECS, QUERY_SECS, None);
    let mixed = mix_half(&query_samples(&path, 50.0, None), &other);
    assert_located(&reference, 50.0, "mix 50/50", &mixed);
}

#[test]
fn atempo_chain_splits_factors_outside_one_filters_range() {
    assert_eq!(atempo_chain(1.25), "atempo=1.25");
    assert_eq!(atempo_chain(3.0), "atempo=2,atempo=1.5");
    assert_eq!(atempo_chain(0.25), "atempo=0.5,atempo=0.5");
}

#[test]
#[ignore = "needs ffmpeg and ZITI_ALIGN_FIXTURE=<audio file>"]
fn locates_dj_tempo_changes_within_120ms() {
    let Ok(path) = std::env::var("ZITI_ALIGN_FIXTURE") else {
        eprintln!("ZITI_ALIGN_FIXTURE is not set; skipping");
        return;
    };
    let reference = features(&decode(&path, 0.0, 1.0e6, None));
    for tempo in [0.5, 1.25, 1.5, 2.0, 3.0] {
        let filter = atempo_chain(tempo);
        for truth in [40.0, 90.0] {
            assert_located_within(
                &reference,
                truth,
                &format!("tempo {tempo} @{truth}"),
                &tempo_query_samples(&path, truth, tempo, Some(&filter)),
                WIDE_TOLERANCE_SECS,
            );
        }
    }
}

const SLIDE_SECS: f64 = 2.0;

fn window_starts(samples: usize) -> Vec<f64> {
    let total = samples as f64 / f64::from(SR);
    (0..)
        .map(|i| f64::from(i) * SLIDE_SECS)
        .take_while(|start| start + QUERY_SECS <= total)
        .collect()
}

fn window(samples: &[f32], start: f64) -> &[f32] {
    let from = (start * f64::from(SR)) as usize;
    &samples[from..from + (QUERY_SECS * f64::from(SR)) as usize]
}

fn print_candidate(path: &str, start: f64, found: &Located) {
    if found.score < MIN_SCORE {
        return;
    }
    let eligible = if found.margin >= MIN_MARGIN {
        "  <- eligible"
    } else {
        ""
    };
    println!(
        "NEG {path} @{start}: rate {:.3} score {:.3} margin {:.3}{eligible}",
        found.rate, found.score, found.margin
    );
}

#[test]
#[ignore = "needs ffmpeg, ZITI_ALIGN_NEG_REF=<file> and ZITI_ALIGN_NEG_QUERIES=<file:file:…>"]
fn other_songs_never_lock_the_tracker() {
    let (Ok(reference_path), Ok(queries)) = (
        std::env::var("ZITI_ALIGN_NEG_REF"),
        std::env::var("ZITI_ALIGN_NEG_QUERIES"),
    ) else {
        eprintln!("ZITI_ALIGN_NEG_REF / ZITI_ALIGN_NEG_QUERIES are not set; skipping");
        return;
    };
    let reference = features(&decode(&reference_path, 0.0, 1.0e6, None));
    for path in queries.split(':').filter(|p| !p.is_empty()) {
        let samples = decode(path, 0.0, 1.0e6, None);
        let mut tracker = Tracker::new();
        for start in window_starts(samples.len()) {
            let located = locate(&reference, &features(window(&samples, start)));
            if let Some(found) = &located {
                print_candidate(path, start, found);
            }
            let verdict = tracker.observe(Observation {
                located,
                query_start: start,
            });
            assert!(
                !matches!(verdict, Verdict::Lock(_)),
                "{path} @{start}: false lock {verdict:?}"
            );
        }
    }
}
