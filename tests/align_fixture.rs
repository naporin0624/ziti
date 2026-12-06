use std::process::Command;
use ziti::sync::align::locate;
use ziti::sync::features::{features, Features, SR};

const QUERY_SECS: f64 = 6.0;
const TOLERANCE_SECS: f64 = 0.03;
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
    let mut samples = decode(path, start, QUERY_SECS * 1.2, filter);
    samples.truncate((QUERY_SECS * f64::from(SR)) as usize);
    samples
}

fn mix_half(samples: &[f32], other: &[f32]) -> Vec<f32> {
    samples
        .iter()
        .zip(other)
        .map(|(a, b)| a * 0.6 + b * 0.6)
        .collect()
}

fn assert_located(reference: &Features, truth: f64, label: &str, query: &[f32]) {
    let found = locate(reference, &features(query)).expect("located");
    let err = found.pos - truth;
    println!(
        "{label}: truth {truth:.2} pos {:.2} err {err:+.3} rate {:.3} score {:.3} margin {:.3}",
        found.pos, found.rate, found.score, found.margin
    );
    assert!(err.abs() <= TOLERANCE_SECS, "{label}: err {err}");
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
