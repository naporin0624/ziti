use super::features::SR;
use crate::output;
use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, InputCallbackInfo, SampleFormat, SizedSample};
use rubato::{FftFixedInOut, Resampler};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

pub const RING_SECS: usize = 30;

pub struct Ring {
    samples: VecDeque<f32>,
    capacity: usize,
    end_time: f64,
}

fn samples_for(secs: f64) -> usize {
    (secs * f64::from(SR)).round() as usize
}

impl Ring {
    pub fn new(secs: usize) -> Self {
        let capacity = secs * SR as usize;
        Self {
            samples: VecDeque::with_capacity(capacity),
            capacity,
            end_time: 0.0,
        }
    }

    pub fn push(&mut self, samples: &[f32], end_time: f64) {
        let keep = samples.len().min(self.capacity);
        let overflow = (self.samples.len() + keep).saturating_sub(self.capacity);
        self.samples.drain(..overflow);
        self.samples.extend(&samples[samples.len() - keep..]);
        self.end_time = end_time;
    }

    pub fn end_time(&self) -> f64 {
        self.end_time
    }

    pub fn last(&self, secs: f64) -> Option<(Vec<f32>, f64)> {
        let n = samples_for(secs);
        if n == 0 || n > self.samples.len() {
            return None;
        }
        let tail = self
            .samples
            .range(self.samples.len() - n..)
            .copied()
            .collect();
        Some((tail, self.end_time - n as f64 / f64::from(SR)))
    }
}

const RESAMPLER_CHUNK: usize = 1024;

pub fn downmix(interleaved: &[f32], channels: usize) -> Vec<f32> {
    let scale = 1.0 / channels as f32;
    interleaved
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() * scale)
        .collect()
}

pub struct Downsampler {
    resampler: FftFixedInOut<f32>,
    pending: Vec<f32>,
    output: Vec<Vec<f32>>,
    in_rate: f64,
}

impl Downsampler {
    pub fn new(in_rate: u32) -> Result<Self> {
        let resampler = FftFixedInOut::new(in_rate as usize, SR as usize, RESAMPLER_CHUNK, 1)
            .context("create resampler")?;
        let output = resampler.output_buffer_allocate(true);
        Ok(Self {
            resampler,
            pending: Vec::new(),
            output,
            in_rate: f64::from(in_rate),
        })
    }

    /// `end_time` is the capture time just after the last sample of `mono`; the
    /// returned time is the same for the last returned sample.
    pub fn process(&mut self, mono: &[f32], end_time: f64) -> (Vec<f32>, f64) {
        self.pending.extend_from_slice(mono);
        let mut produced = Vec::new();
        let chunk = self.resampler.input_frames_next();
        let mut consumed = 0;
        while self.pending.len() - consumed >= chunk {
            let input = [&self.pending[consumed..consumed + chunk]];
            let written = self
                .resampler
                .process_into_buffer(&input, &mut self.output, None)
                .map_or(0, |(_, written)| written);
            produced.extend_from_slice(&self.output[0][..written]);
            consumed += chunk;
        }
        self.pending.drain(..consumed);
        let unconsumed = self.pending.len() as f64 / self.in_rate;
        let delay = self.resampler.output_delay() as f64 / f64::from(SR);
        (produced, end_time - unconsumed - delay)
    }
}

pub fn mono_now() -> f64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_secs_f64()
}

pub fn lock_ring(ring: &Mutex<Ring>) -> MutexGuard<'_, Ring> {
    ring.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `lag` is how long before the callback the buffer's first frame was captured.
fn buffer_end_time(now: f64, lag: Option<f64>, buffer_secs: f64) -> f64 {
    lag.map_or(now, |lag| now - lag + buffer_secs)
}

fn callback_end_time(info: &InputCallbackInfo, frames: usize, rate: f64) -> f64 {
    let stamp = info.timestamp();
    let lag = stamp
        .callback
        .duration_since(&stamp.capture)
        .map(|d| d.as_secs_f64());
    buffer_end_time(mono_now(), lag, frames as f64 / rate)
}

fn find_device(host: &cpal::Host, name: Option<&str>) -> Result<cpal::Device> {
    let Some(wanted) = name else {
        return host
            .default_input_device()
            .context("no default input device");
    };
    let devices: Vec<cpal::Device> = host.input_devices()?.collect();
    let named = |exact: bool| {
        devices.iter().find(|d| {
            d.name().is_ok_and(|n| {
                if exact {
                    n == wanted
                } else {
                    n.contains(wanted)
                }
            })
        })
    };
    named(true)
        .or_else(|| named(false))
        .cloned()
        .ok_or_else(|| anyhow!("no input device named {wanted:?}"))
}

fn build_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    ring: Arc<Mutex<Ring>>,
) -> Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let rate = f64::from(config.sample_rate.0);
    let mut downsampler = Downsampler::new(config.sample_rate.0)?;
    let on_data = move |data: &[T], info: &InputCallbackInfo| {
        let floats: Vec<f32> = data.iter().map(|&s| s.to_sample::<f32>()).collect();
        let mono = downmix(&floats, channels);
        let end_time = callback_end_time(info, mono.len(), rate);
        let (samples, samples_end) = downsampler.process(&mono, end_time);
        if !samples.is_empty() {
            lock_ring(&ring).push(&samples, samples_end);
        }
    };
    let on_error = |err| output::print_error(&format!("sync capture: {err}"));
    Ok(device.build_input_stream(config, on_data, on_error, None)?)
}

pub fn open_input(device_name: Option<&str>) -> Result<(cpal::Stream, Arc<Mutex<Ring>>)> {
    let host = cpal::default_host();
    let device = find_device(&host, device_name)?;
    let supported = device.default_input_config()?;
    let config = supported.config();
    let ring = Arc::new(Mutex::new(Ring::new(RING_SECS)));
    let shared = Arc::clone(&ring);
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build_stream::<f32>(&device, &config, shared)?,
        SampleFormat::I16 => build_stream::<i16>(&device, &config, shared)?,
        SampleFormat::I32 => build_stream::<i32>(&device, &config, shared)?,
        other => bail!("unsupported input sample format {other}"),
    };
    stream.play()?;
    Ok((stream, ring))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs_of(n: f64) -> Vec<f32> {
        (0..(n * f64::from(SR)) as usize)
            .map(|i| i as f32)
            .collect()
    }

    #[test]
    fn last_returns_tail_and_its_start_time() {
        let mut ring = Ring::new(10);
        ring.push(&secs_of(3.0), 100.0);
        let (tail, start) = ring.last(2.0).expect("enough data");
        assert_eq!(tail.len(), 22_050);
        assert!((start - 98.0).abs() < 1e-9, "start {start}");
        assert_eq!(*tail.last().unwrap(), (3 * SR - 1) as f32);
    }

    #[test]
    fn last_is_none_until_enough_data() {
        let mut ring = Ring::new(10);
        assert!(ring.last(1.0).is_none());
        ring.push(&secs_of(1.5), 5.0);
        assert!(ring.last(2.0).is_none());
        assert!(ring.last(1.0).is_some());
    }

    #[test]
    fn push_beyond_capacity_drops_oldest() {
        let mut ring = Ring::new(2);
        let second: Vec<f32> = vec![7.0; SR as usize];
        ring.push(&secs_of(1.0), 1.0);
        ring.push(&second, 2.0);
        ring.push(&secs_of(1.0), 3.0);
        assert!(ring.last(2.5).is_none());
        let (tail, start) = ring.last(2.0).expect("capacity worth");
        assert_eq!(tail.len(), 22_050);
        assert!((start - 1.0).abs() < 1e-9, "start {start}");
        assert_eq!(tail[0], 7.0);
        assert_eq!(tail[SR as usize], 0.0);
    }

    #[test]
    fn downmix_averages_channels() {
        assert_eq!(
            downmix(&[1.0, 0.0, 0.5, 0.5, -1.0, 1.0], 2),
            vec![0.5, 0.5, 0.0]
        );
        assert_eq!(downmix(&[0.25, 0.75], 1), vec![0.25, 0.75]);
    }

    fn impulse_time_after_downsampling(in_rate: u32, at: f64) -> f64 {
        let total = in_rate as usize * 2;
        let peak = (at * f64::from(in_rate)) as usize;
        let mut input = vec![0.0f32; total];
        input[peak] = 1.0;
        let mut downsampler = Downsampler::new(in_rate).unwrap();
        let sizes = [437usize, 512, 1000, 64];
        let mut timed = Vec::new();
        let mut start = 0;
        for size in sizes.iter().cycle() {
            if start >= total {
                break;
            }
            let end = (start + size).min(total);
            let (out, out_end) =
                downsampler.process(&input[start..end], end as f64 / f64::from(in_rate));
            let n = out.len();
            timed.extend(
                out.into_iter()
                    .enumerate()
                    .map(|(i, v)| (v, out_end - (n - i) as f64 / f64::from(SR))),
            );
            start = end;
        }
        timed
            .into_iter()
            .fold(
                (f32::MIN, 0.0),
                |best, (v, t)| if v > best.0 { (v, t) } else { best },
            )
            .1
    }

    #[test]
    fn downsampled_samples_keep_their_capture_time() {
        for rate in [48_000, 44_100] {
            let t = impulse_time_after_downsampling(rate, 1.0);
            assert!((t - 1.0).abs() < 0.001, "rate {rate}: impulse at {t}");
        }
    }

    #[test]
    fn downsampler_yields_the_target_rate() {
        let mut downsampler = Downsampler::new(48_000).unwrap();
        let produced: usize = (0..100)
            .map(|_| downsampler.process(&[0.0; 480], 0.0).0.len())
            .sum();
        let expected = SR as usize;
        assert!(produced.abs_diff(expected) < 2_000, "produced {produced}");
    }

    #[test]
    fn buffer_end_time_adds_buffer_length_after_capture() {
        let end = buffer_end_time(100.0, Some(0.03), 0.01);
        assert!((end - 99.98).abs() < 1e-9, "end {end}");
        assert_eq!(buffer_end_time(100.0, None, 0.01), 100.0);
    }
}
