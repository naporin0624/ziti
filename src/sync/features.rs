use rustfft::{num_complex::Complex, FftPlanner};
use std::f32::consts::PI;

pub const SR: u32 = 11_025;
pub const HOP: usize = 110;
pub const NFFT: usize = 1024;
pub const BANDS: usize = 24;

const LOW_HZ: f64 = 80.0;
const HIGH_HZ: f64 = 5000.0;
const FLUX_GAIN: f32 = 10.0;
const STD_FLOOR: f32 = 1e-6;

/// Row-major `frames` x `BANDS`, each band normalised to mean 0 and std 1.
pub struct Features {
    pub frames: usize,
    pub data: Vec<f32>,
}

pub fn frames_to_secs(frames: usize) -> f64 {
    (frames * HOP) as f64 / f64::from(SR)
}

fn band_edges() -> [usize; BANDS + 1] {
    let ratio = HIGH_HZ / LOW_HZ;
    let max_bin = NFFT / 2;
    std::array::from_fn(|i| {
        let hz = match i {
            0 => LOW_HZ,
            BANDS => HIGH_HZ,
            _ => LOW_HZ * ratio.powf(i as f64 / BANDS as f64),
        };
        let bin = (hz / (f64::from(SR) / 2.0) * max_bin as f64) as usize;
        bin.clamp(1, max_bin)
    })
}

fn hann_window() -> Vec<f32> {
    (0..NFFT)
        .map(|n| 0.5 - 0.5 * (2.0 * PI * n as f32 / (NFFT - 1) as f32).cos())
        .collect()
}

fn frame_count(samples: usize) -> usize {
    if samples < NFFT {
        0
    } else {
        1 + (samples - NFFT) / HOP
    }
}

fn log_band_energies(samples: &[f32], frames: usize) -> Vec<f32> {
    let edges = band_edges();
    let window = hann_window();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(NFFT);
    let mut buf = vec![Complex::new(0.0, 0.0); NFFT];
    let mut out = Vec::with_capacity(frames * BANDS);
    for frame in 0..frames {
        let chunk = &samples[frame * HOP..frame * HOP + NFFT];
        for ((slot, &s), &w) in buf.iter_mut().zip(chunk).zip(&window) {
            *slot = Complex::new(s * w, 0.0);
        }
        fft.process(&mut buf);
        out.extend(edges.windows(2).map(|pair| {
            let sum: f32 = buf[pair[0]..pair[1]].iter().map(|c| c.norm()).sum();
            (sum * FLUX_GAIN).ln_1p()
        }));
    }
    out
}

fn positive_flux(log_bands: &[f32], frames: usize) -> Vec<f32> {
    (0..frames * BANDS)
        .map(|i| {
            let prev = if i < BANDS {
                log_bands[i]
            } else {
                log_bands[i - BANDS]
            };
            (log_bands[i] - prev).max(0.0)
        })
        .collect()
}

fn zscore_band(data: &mut [f32], band: usize, frames: usize) {
    let column = || data.iter().skip(band).step_by(BANDS).copied();
    let mean = column().sum::<f32>() / frames as f32;
    let var = column().map(|v| (v - mean) * (v - mean)).sum::<f32>() / frames as f32;
    let std = var.sqrt();
    let scale = if std <= STD_FLOOR {
        0.0
    } else {
        1.0 / (std + STD_FLOOR)
    };
    for v in data.iter_mut().skip(band).step_by(BANDS) {
        *v = (*v - mean) * scale;
    }
}

pub fn features(samples: &[f32]) -> Features {
    let frames = frame_count(samples.len());
    if frames == 0 {
        return Features {
            frames,
            data: Vec::new(),
        };
    }
    let log_bands = log_band_energies(samples, frames);
    let mut data = positive_flux(&log_bands, frames);
    for band in 0..BANDS {
        zscore_band(&mut data, band, frames);
    }
    Features { frames, data }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click_train(seconds: f32, period_samples: usize) -> Vec<f32> {
        let mut x = vec![0.0; (seconds * SR as f32) as usize];
        for i in (0..x.len()).step_by(period_samples) {
            x[i] = 1.0;
        }
        x
    }

    fn summed_flux(f: &Features) -> Vec<f32> {
        f.data.chunks(BANDS).map(|row| row.iter().sum()).collect()
    }

    #[test]
    fn silence_has_expected_frames_and_no_nan() {
        let f = features(&vec![0.0; SR as usize]);
        assert_eq!(f.frames, 1 + (11_025 - 1024) / 110);
        assert_eq!(f.frames, 91);
        assert_eq!(f.data.len(), f.frames * BANDS);
        assert!(f.data.iter().all(|v| v.is_finite()));
        assert!(f.data.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn short_input_yields_no_frames() {
        let f = features(&[0.0; NFFT - 1]);
        assert_eq!(f.frames, 0);
        assert!(f.data.is_empty());
    }

    #[test]
    fn band_edges_match_prototype() {
        let edges = band_edges();
        assert_eq!(edges[0], 7);
        assert_eq!(edges[BANDS], 464);
        assert_eq!(edges[1], 8);
        assert_eq!(edges[12], 58);
        assert!(edges.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn hann_window_is_symmetric_with_zero_ends() {
        let w = hann_window();
        assert_eq!(w[0], 0.0);
        assert!((w[NFFT - 1]).abs() < 1e-6);
        assert!((w[100] - w[NFFT - 1 - 100]).abs() < 1e-6);
    }

    #[test]
    fn frames_to_secs_uses_hop_and_rate() {
        assert!((frames_to_secs(SR as usize) - 110.0).abs() < 1e-9);
        assert_eq!(frames_to_secs(0), 0.0);
    }

    #[test]
    fn clicks_every_half_second_give_flux_peaks_50_frames_apart() {
        let f = features(&click_train(4.0, SR as usize / 2));
        let flux = summed_flux(&f);
        let peaks: Vec<usize> = (1..4)
            .map(|k| {
                let lo = k * 50;
                let hi = (lo + 50).min(flux.len());
                (lo..hi).fold(lo, |best, i| if flux[i] > flux[best] { i } else { best })
            })
            .collect();
        for pair in peaks.windows(2) {
            let gap = pair[1] as i64 - pair[0] as i64;
            assert!((49..=51).contains(&gap), "gap {gap} peaks {peaks:?}");
        }
    }

    #[test]
    fn active_bands_are_normalised() {
        let f = features(&click_train(4.0, SR as usize / 2));
        let col: Vec<f32> = f.data.iter().skip(10).step_by(BANDS).copied().collect();
        let mean = col.iter().sum::<f32>() / col.len() as f32;
        let var = col.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / col.len() as f32;
        assert!(mean.abs() < 1e-4);
        assert!((var.sqrt() - 1.0).abs() < 1e-3);
    }
}
