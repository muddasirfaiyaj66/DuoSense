//! Echo cancellation for the phone's microphone.
//!
//! The echo problem: the PC plays sound (the other people in a call, or the
//! phone's own audio when "Listen here" is on), the phone's microphone picks it
//! up, and it is sent straight back. The phone's own echo canceller cannot help,
//! because the phone is not the device playing that sound.
//!
//! The fix runs on the desktop: WebRTC's AEC3 (pure-Rust port, crate `aec3`)
//! gets what the PC plays as the *reference* and removes it from the phone's
//! audio before any sink (virtual mic, listen) sees it.
//!
//! Where the reference comes from:
//! * Windows: WASAPI loopback of the default output device, i.e. everything the
//!   PC plays, whatever app plays it.
//! * macOS / Linux: only DuoSense's own "Listen here" output (no loopback
//!   capture without extra drivers). Echo of other apps' sound is not removed
//!   there.

use aec3::nodes::audio::AudioFormat;
use aec3::pipelines::linear::{self, LinearPipeline};
use duosense_core::AudioProcessor;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

const RATE: u32 = 48_000;
/// AEC3 works on 10 ms frames.
const FRAME: usize = (RATE / 100) as usize;
/// Reference audio that piles up between two calls to `process` is capped:
/// older audio is already useless for alignment.
const MAX_QUEUED: usize = FRAME * 25;
/// If no reference arrived for this long, the PC is silent (WASAPI loopback
/// delivers nothing while nothing plays): feed zeros to keep AEC3 in step.
const SILENT_AFTER: Duration = Duration::from_millis(60);
/// Typical speaker -> phone mic -> Wi-Fi -> desktop delay. AEC3 refines it.
const INITIAL_DELAY_MS: i32 = 150;

/// Reference audio for one canceller, 48 kHz mono.
pub(crate) struct RefQueue {
    buf: Mutex<VecDeque<f32>>,
    last: Mutex<Instant>,
}

impl RefQueue {
    fn new() -> Arc<Self> {
        Arc::new(Self { buf: Mutex::new(VecDeque::new()), last: Mutex::new(Instant::now() - SILENT_AFTER * 2) })
    }
    fn push(&self, pcm: &[f32]) {
        let mut b = self.buf.lock();
        b.extend(pcm.iter().copied());
        if b.len() > MAX_QUEUED {
            let extra = b.len() - MAX_QUEUED;
            b.drain(..extra);
        }
        *self.last.lock() = Instant::now();
    }
}

/// Fans the reference out to every live canceller.
#[derive(Default)]
struct Hub(Mutex<Vec<Weak<RefQueue>>>);

impl Hub {
    fn subscribe(&self) -> Arc<RefQueue> {
        let q = RefQueue::new();
        let mut v = self.0.lock();
        v.retain(|w| w.strong_count() > 0);
        v.push(Arc::downgrade(&q));
        q
    }
    fn push(&self, pcm: &[f32]) {
        for q in self.0.lock().iter().filter_map(Weak::upgrade) {
            q.push(pcm);
        }
    }
}

fn hub() -> &'static Hub {
    static HUB: OnceLock<Hub> = OnceLock::new();
    HUB.get_or_init(Hub::default)
}

/// Audio DuoSense itself plays (the "listen" output), 48 kHz mono. Used as the
/// reference where system loopback is not available.
pub(crate) fn push_own_playback(pcm: &[f32]) {
    if !cfg!(target_os = "windows") {
        hub().push(pcm);
    }
}

struct State {
    pipe: LinearPipeline,
    capture: VecDeque<f32>,
    frame_in: Vec<f32>,
    frame_out: Vec<f32>,
    render: Vec<f32>,
}

enum Job {
    Process(Vec<f32>, std::sync::mpsc::SyncSender<Vec<f32>>),
    Reset,
}

/// The echo canceller, installed with `Engine::set_audio_processor`.
///
/// AEC3 is not `Send`, so it lives on its own thread; `process` hands each
/// chunk over and waits for the result (well under a millisecond).
pub struct EchoCanceller {
    jobs: Mutex<std::sync::mpsc::Sender<Job>>,
}

impl EchoCanceller {
    /// Create the canceller and start capturing what the PC plays.
    pub fn new() -> anyhow::Result<Arc<Self>> {
        #[cfg(target_os = "windows")]
        loopback::ensure_started();
        Self::with_reference(hub().subscribe())
    }

    pub(crate) fn with_reference(reference: Arc<RefQueue>) -> anyhow::Result<Arc<Self>> {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("duosense-aec".into()).spawn(move || {
            let mut st = match new_state() {
                Ok(s) => {
                    let _ = ready_tx.send(Ok(()));
                    s
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            // Ends when the EchoCanceller (the sender) is dropped.
            while let Ok(job) = rx.recv() {
                match job {
                    Job::Process(pcm, reply) => {
                        let _ = reply.send(st.process(&pcm, &reference));
                    }
                    Job::Reset => {
                        st.capture.clear();
                        reference.buf.lock().clear();
                    }
                }
            }
        })?;
        ready_rx.recv().map_err(|_| anyhow::anyhow!("echo canceller thread died"))??;
        Ok(Arc::new(Self { jobs: Mutex::new(tx) }))
    }
}

fn new_state() -> anyhow::Result<State> {
    let format = AudioFormat::ten_ms(RATE, 1);
    let mut config = aec3::api::EchoCanceller3Config::default();
    // Wi-Fi adds a lot of delay compared with a built-in mic: search a
    // wider window (each extra filter adds roughly 100 ms).
    config.delay.num_filters = 8;
    let pipe = linear::builder(format, format)
        .aec3_config(config)
        // The phone already applied noise suppression and gain control.
        .enable_noise_suppression(false)
        .enable_gain_controller2(false)
        .enable_high_pass_filter(true)
        .initial_delay_ms(INITIAL_DELAY_MS)
        .build()
        .map_err(|e| anyhow::anyhow!("echo canceller: {e:?}"))?;
    Ok(State {
        pipe,
        capture: VecDeque::with_capacity(FRAME * 12),
        frame_in: vec![0.0; FRAME],
        frame_out: vec![0.0; FRAME],
        render: vec![0.0; FRAME],
    })
}

impl State {
    fn process(&mut self, pcm: &[f32], reference: &RefQueue) -> Vec<f32> {
        self.capture.extend(pcm.iter().copied());

        // Everything the PC played since the last call goes in first: it is
        // older than the echo it causes in this capture.
        let mut fed_render = false;
        {
            let mut r = reference.buf.lock();
            while r.len() >= FRAME {
                for (d, s) in self.render.iter_mut().zip(r.drain(..FRAME)) {
                    *d = s;
                }
                fed_render = true;
                if let Err(e) = self.pipe.handle_render_frame(&self.render) {
                    tracing::debug!("aec render: {e:?}");
                }
            }
        }
        let silent = reference.last.lock().elapsed() >= SILENT_AFTER;

        let mut out = Vec::with_capacity(self.capture.len());
        while self.capture.len() >= FRAME {
            for (d, s) in self.frame_in.iter_mut().zip(self.capture.drain(..FRAME)) {
                *d = s;
            }
            if silent && !fed_render {
                self.render.iter_mut().for_each(|s| *s = 0.0);
                let _ = self.pipe.handle_render_frame(&self.render);
            }
            match self.pipe.process_capture_frame(&self.frame_in, &mut self.frame_out) {
                Ok(_) => out.extend_from_slice(&self.frame_out),
                Err(e) => {
                    // Never lose the user's voice because of the canceller.
                    tracing::debug!("aec capture: {e:?}");
                    out.extend_from_slice(&self.frame_in);
                }
            }
        }
        out
    }
}

impl AudioProcessor for EchoCanceller {
    fn process(&self, pcm: &[f32]) -> Vec<f32> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        if self.jobs.lock().send(Job::Process(pcm.to_vec(), tx)).is_err() {
            return pcm.to_vec();
        }
        rx.recv().unwrap_or_else(|_| pcm.to_vec())
    }

    fn reset(&self) {
        let _ = self.jobs.lock().send(Job::Reset);
    }
}

#[cfg(target_os = "windows")]
mod loopback {
    //! WASAPI loopback: cpal opens an *input* stream on an *output* device.

    use super::hub;
    use crate::cpal_sink::Resampler;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, SizedSample};
    use std::sync::Once;
    use std::time::Duration;

    pub(super) fn ensure_started() {
        static START: Once = Once::new();
        START.call_once(|| {
            let _ = std::thread::Builder::new().name("duosense-aec-loopback".into()).spawn(run);
        });
    }

    /// Follows the default output device: reopens when it changes.
    fn run() {
        loop {
            let host = cpal::default_host();
            let Some(device) = host.default_output_device() else {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            };
            let name = device.name().unwrap_or_default();
            match open(&device) {
                Ok(stream) => {
                    tracing::info!("echo cancellation reference: everything played on {name}");
                    loop {
                        std::thread::sleep(Duration::from_secs(2));
                        let now = cpal::default_host().default_output_device().and_then(|d| d.name().ok());
                        if now.as_deref() != Some(name.as_str()) {
                            break;
                        }
                    }
                    drop(stream);
                }
                Err(e) => {
                    tracing::warn!("echo cancellation: cannot capture {name}: {e}");
                    std::thread::sleep(Duration::from_secs(5));
                }
            }
        }
    }

    fn open(device: &cpal::Device) -> anyhow::Result<cpal::Stream> {
        let cfg = device.default_output_config()?;
        let sc: cpal::StreamConfig = cfg.config();
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => build::<f32>(device, &sc),
            cpal::SampleFormat::I16 => build::<i16>(device, &sc),
            cpal::SampleFormat::I32 => build::<i32>(device, &sc),
            cpal::SampleFormat::U16 => build::<u16>(device, &sc),
            f => anyhow::bail!("unsupported sample format {f:?}"),
        }?;
        stream.play()?;
        Ok(stream)
    }

    fn build<T: SizedSample>(device: &cpal::Device, sc: &cpal::StreamConfig) -> anyhow::Result<cpal::Stream>
    where
        f32: FromSample<T>,
    {
        let ch = sc.channels.max(1) as usize;
        let mut rs = Resampler::new(sc.sample_rate.0, super::RATE);
        let mut mono = Vec::new();
        Ok(device.build_input_stream(
            sc,
            move |data: &[T], _| {
                mono.clear();
                mono.extend(data.chunks(ch).map(|f| f.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / ch as f32));
                let pcm = rs.process(&mono);
                hub().push(&pcm);
            },
            |e| tracing::debug!("loopback capture: {e}"),
            None,
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// Speech-like test signal: noise shaped by a slow on/off envelope.
    fn signal(n: usize, seed: u32) -> Vec<f32> {
        let mut x = seed;
        (0..n)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let noise = (x as f32 / u32::MAX as f32) * 2.0 - 1.0;
                let env = if (i / 9_600) % 3 == 2 { 0.05 } else { 1.0 };
                noise * 0.3 * env
            })
            .collect()
    }

    /// Returns (echo reduction dB over the last 3 s, near-end voice change dB).
    fn run(delay_ms: usize, with_voice: bool) -> (f32, f32) {
        let q = RefQueue::new();
        let aec = EchoCanceller::with_reference(q.clone()).unwrap();
        let n = RATE as usize * 10;
        let far = signal(n, 7);
        let near = signal(n, 1234);
        let delay = RATE as usize * delay_ms / 1000;
        let mut out = Vec::new();
        let mut echo = Vec::new();
        // 20 ms Opus-sized chunks; render arrives just ahead of capture.
        for c in 0..n / 960 {
            q.push(&far[c * 960..(c + 1) * 960]);
            let cap: Vec<f32> = (c * 960..(c + 1) * 960)
                .map(|i| {
                    let e = if i >= delay { far[i - delay] * 0.5 } else { 0.0 };
                    echo.push(e);
                    // Near-end talks only in the last 2 s (double talk).
                    e + if with_voice && i >= n - RATE as usize * 2 { near[i] * 0.5 } else { 0.0 }
                })
                .collect();
            out.extend(aec.process(&cap));
        }
        let tail = RATE as usize * 3;
        let off = n - out.len(); // samples still buffered inside AEC
        let echo_db = 20.0 * (rms(&out[out.len() - tail..out.len() - tail + RATE as usize]) / rms(&echo[n - tail - off..n - tail - off + RATE as usize])).log10();
        let voice_db = if with_voice {
            let o = &out[out.len() - RATE as usize..];
            let v: Vec<f32> = near[n - RATE as usize - off..n - off].iter().map(|x| x * 0.5).collect();
            20.0 * (rms(o) / rms(&v)).log10()
        } else {
            0.0
        };
        (echo_db, voice_db)
    }

    #[test]
    fn removes_delayed_echo() {
        for delay in [180, 350] {
            let (db, _) = run(delay, false);
            eprintln!("{delay} ms: echo reduced by {db:.1} dB");
            assert!(db < -15.0, "{delay} ms: echo only reduced by {db:.1} dB");
        }
    }

    #[test]
    fn double_talk_keeps_near_voice() {
        let (echo_db, voice_db) = run(200, true);
        eprintln!("double talk: echo-only part {echo_db:.1} dB, near voice level {voice_db:.1} dB");
        assert!(echo_db < -15.0);
        assert!(voice_db > -10.0, "near-end voice suppressed by {voice_db:.1} dB");
    }

    #[test]
    fn keeps_voice_when_pc_is_silent() {
        let q = RefQueue::new();
        let aec = EchoCanceller::with_reference(q).unwrap();
        let n = RATE as usize * 3;
        let voice = signal(n, 99);
        let mut out = Vec::new();
        for c in voice.chunks(960) {
            out.extend(aec.process(c));
        }
        assert!(out.len() >= n - FRAME);
        let tail = RATE as usize;
        let db = 20.0 * (rms(&out[out.len() - tail..]) / rms(&voice[n - tail..])).log10();
        eprintln!("voice changed by {db:.1} dB");
        assert!(db > -3.0, "voice attenuated by {db:.1} dB");
    }
}
