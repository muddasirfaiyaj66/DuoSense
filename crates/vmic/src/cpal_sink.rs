//! Play 48 kHz mono PCM into an output device with a small jitter buffer.

use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use duosense_core::MediaSink;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Target buffered audio; keeps lip-sync tight while absorbing Wi-Fi jitter.
const TARGET_MS: usize = 40;
/// Above this the buffer is trimmed back to the target (clock drift, bursts).
const MAX_MS: usize = 150;

pub fn list_output_devices() -> Vec<String> {
    cpal::default_host()
        .output_devices()
        .map(|it| it.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default()
}

struct Shared {
    buf: Mutex<VecDeque<f32>>,
    /// Waits until TARGET_MS is buffered after an underrun.
    priming: AtomicBool,
    out_rate: u32,
    stop: AtomicBool,
}

pub struct CpalSink {
    label: String,
    device_name: String,
    shared: Arc<Shared>,
    resampler: Mutex<Resampler>,
}

impl CpalSink {
    /// `device_match`: substring of the output device name; `None` = default output.
    pub fn open(label: &str, device_match: Option<&str>) -> Result<Arc<CpalSink>> {
        let (tx, rx) = std::sync::mpsc::channel::<Result<(String, u32)>>();
        let shared_slot: Arc<Mutex<Option<Arc<Shared>>>> = Arc::new(Mutex::new(None));
        let slot = shared_slot.clone();
        let wanted = device_match.map(str::to_string);
        // cpal streams are not Send on every platform: own them on one thread.
        std::thread::Builder::new().name(format!("duosense-audio-{label}")).spawn(move || {
            let host = cpal::default_host();
            let device = match &wanted {
                Some(m) => host.output_devices().ok().and_then(|mut it| {
                    it.find(|d| d.name().map(|n| n.contains(m.as_str())).unwrap_or(false))
                }),
                None => host.default_output_device(),
            };
            let Some(device) = device else {
                let _ = tx.send(Err(anyhow!("audio output device {:?} not found", wanted.as_deref().unwrap_or("default"))));
                return;
            };
            let name = device.name().unwrap_or_default();
            let cfg = match device.default_output_config() {
                Ok(c) => c,
                Err(e) => { let _ = tx.send(Err(anyhow!("{name}: {e}"))); return; }
            };
            let channels = cfg.channels() as usize;
            let rate = cfg.sample_rate().0;
            let shared = Arc::new(Shared {
                buf: Mutex::new(VecDeque::with_capacity(rate as usize)),
                priming: AtomicBool::new(true),
                out_rate: rate,
                stop: AtomicBool::new(false),
            });
            *slot.lock() = Some(shared.clone());
            let sc: cpal::StreamConfig = cfg.config();
            let stream = match cfg.sample_format() {
                cpal::SampleFormat::F32 => build::<f32>(&device, &sc, channels, shared.clone()),
                cpal::SampleFormat::I16 => build::<i16>(&device, &sc, channels, shared.clone()),
                cpal::SampleFormat::U16 => build::<u16>(&device, &sc, channels, shared.clone()),
                cpal::SampleFormat::I32 => build::<i32>(&device, &sc, channels, shared.clone()),
                f => Err(anyhow!("unsupported sample format {f:?}")),
            };
            let stream = match stream.and_then(|s| s.play().map(|_| s).map_err(Into::into)) {
                Ok(s) => s,
                Err(e) => { let _ = tx.send(Err(anyhow!("{name}: {e}"))); return; }
            };
            let _ = tx.send(Ok((name, rate)));
            while !shared.stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            drop(stream);
        })?;
        let (device_name, rate) = rx.recv().map_err(|_| anyhow!("audio thread died"))??;
        let shared = shared_slot.lock().take().ok_or_else(|| anyhow!("audio init failed"))?;
        tracing::info!("audio output '{label}' -> {device_name} @ {rate} Hz");
        Ok(Arc::new(CpalSink {
            label: label.to_string(),
            device_name,
            shared,
            resampler: Mutex::new(Resampler::new(48_000, rate)),
        }))
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }
}

impl Drop for CpalSink {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    cfg: &cpal::StreamConfig,
    channels: usize,
    shared: Arc<Shared>,
) -> Result<cpal::Stream> {
    let target = shared.out_rate as usize * TARGET_MS / 1000;
    let stream = device.build_output_stream(
        cfg,
        move |out: &mut [T], _| {
            let mut buf = shared.buf.lock();
            if shared.priming.load(Ordering::Relaxed) {
                if buf.len() >= target {
                    shared.priming.store(false, Ordering::Relaxed);
                } else {
                    out.iter_mut().for_each(|s| *s = T::EQUILIBRIUM);
                    return;
                }
            }
            for frame in out.chunks_mut(channels) {
                let v = match buf.pop_front() {
                    Some(v) => v,
                    None => {
                        shared.priming.store(true, Ordering::Relaxed);
                        0.0
                    }
                };
                for s in frame.iter_mut() {
                    *s = T::from_sample(v);
                }
            }
        },
        |e| tracing::warn!("audio output error: {e}"),
        None,
    )?;
    Ok(stream)
}

impl MediaSink for CpalSink {
    fn name(&self) -> String {
        self.label.clone()
    }
    fn on_audio(&self, pcm: &[f32], _rate: u32, _channels: u16) {
        if self.label == "listen" {
            crate::aec::push_own_playback(pcm);
        }
        let samples = self.resampler.lock().process(pcm);
        let max = self.shared.out_rate as usize * MAX_MS / 1000;
        let target = self.shared.out_rate as usize * TARGET_MS / 1000;
        let mut buf = self.shared.buf.lock();
        buf.extend(samples);
        if buf.len() > max {
            let extra = buf.len() - target;
            buf.drain(..extra);
        }
    }
    fn on_stop(&self) {
        self.shared.buf.lock().clear();
        self.shared.priming.store(true, Ordering::Relaxed);
    }
}

/// Linear-interpolation resampler (mono). Good enough for speech.
pub(crate) struct Resampler {
    step: f64,
    pos: f64,
    last: f32,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self { step: from as f64 / to as f64, pos: 0.0, last: 0.0 }
    }
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if (self.step - 1.0).abs() < 1e-9 {
            return input.to_vec();
        }
        let mut out = Vec::with_capacity((input.len() as f64 / self.step) as usize + 2);
        // Index -1 is the last sample of the previous block.
        let at = |i: isize| if i < 0 { self.last } else { input[i as usize] };
        while self.pos < input.len() as f64 - 1.0 {
            let i = self.pos.floor() as isize;
            let f = (self.pos - i as f64) as f32;
            out.push(at(i) * (1.0 - f) + at(i + 1) * f);
            self.pos += self.step;
        }
        self.pos -= input.len() as f64;
        if let Some(&l) = input.last() {
            self.last = l;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::Resampler;
    #[test]
    fn resample_lengths() {
        let mut r = Resampler::new(48_000, 44_100);
        let mut n = 0;
        for _ in 0..100 {
            n += r.process(&[0.5; 960]).len();
        }
        assert!((n as i64 - 88_200).abs() < 10, "{n}");
        let mut same = Resampler::new(48_000, 48_000);
        assert_eq!(same.process(&[1.0; 10]).len(), 10);
    }
}
