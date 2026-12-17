//! Media pipelines: RTP in, raw frames out to [`MediaSink`]s.

pub(crate) mod audio;
pub(crate) mod video;

use crate::frame::{Rotation, VideoFrame};
use parking_lot::RwLock;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering::Relaxed},
    Arc,
};
use std::time::Instant;

pub const AUDIO_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: u16 = 1;

/// Something that consumes decoded media: a virtual camera, a virtual mic,
/// the speakers, a recorder, a test probe.
///
/// Calls arrive on media threads; implementations must return quickly.
pub trait MediaSink: Send + Sync {
    fn name(&self) -> String;
    fn on_video(&self, _frame: &Arc<VideoFrame>) {}
    /// Interleaved f32 samples.
    fn on_audio(&self, _pcm: &[f32], _rate: u32, _channels: u16) {}
    /// The phone stopped streaming (disconnect, camera off is NOT a stop).
    fn on_stop(&self) {}
}

/// Runs on the phone's audio once, before any sink sees it (echo
/// cancellation). Gets 48 kHz mono; may return fewer or more samples.
pub trait AudioProcessor: Send + Sync {
    fn process(&self, pcm: &[f32]) -> Vec<f32>;
    /// The phone stopped streaming: drop buffered state.
    fn reset(&self) {}
}

#[derive(Default)]
pub struct Sinks(RwLock<Vec<Arc<dyn MediaSink>>>, RwLock<Option<Arc<dyn AudioProcessor>>>);

impl Sinks {
    pub fn add(&self, s: Arc<dyn MediaSink>) {
        let mut v = self.0.write();
        v.retain(|x| x.name() != s.name());
        v.push(s);
    }
    pub fn remove(&self, name: &str) {
        self.0.write().retain(|x| x.name() != name);
    }
    pub fn names(&self) -> Vec<String> {
        self.0.read().iter().map(|s| s.name()).collect()
    }
    pub fn video(&self, f: &Arc<VideoFrame>) {
        for s in self.0.read().iter() {
            s.on_video(f);
        }
    }
    pub fn set_processor(&self, p: Option<Arc<dyn AudioProcessor>>) {
        *self.1.write() = p;
    }
    pub fn has_processor(&self) -> bool {
        self.1.read().is_some()
    }
    pub fn audio(&self, pcm: &[f32]) {
        let sinks = self.0.read();
        if sinks.is_empty() {
            return;
        }
        let processor = self.1.read().clone();
        let processed;
        let pcm = match processor {
            Some(p) => {
                processed = p.process(pcm);
                &processed[..]
            }
            None => pcm,
        };
        if pcm.is_empty() {
            return;
        }
        for s in sinks.iter() {
            s.on_audio(pcm, AUDIO_RATE, AUDIO_CHANNELS);
        }
    }
    pub fn stop(&self) {
        if let Some(p) = self.1.read().as_ref() {
            p.reset();
        }
        for s in self.0.read().iter() {
            s.on_stop();
        }
    }
}

/// Counters read by the once-a-second stats task.
#[derive(Default)]
pub struct Counters {
    pub frames: AtomicU64,
    pub video_bytes: AtomicU64,
    pub audio_bytes: AtomicU64,
    pub audio_packets: AtomicU64,
    pub lost: AtomicU64,
    pub decode_us: AtomicU64,
    pub width: AtomicU32,
    pub height: AtomicU32,
    /// f32 bits of the last audio RMS level in dBFS.
    pub level_db: AtomicU32,
}

/// Output settings changed from the UI or the phone.
pub struct OutputSettings {
    pub mirror: AtomicBool,
    pub rotation: AtomicU8,
    pub fps: AtomicU32,
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self { mirror: AtomicBool::new(false), rotation: AtomicU8::new(0), fps: AtomicU32::new(30) }
    }
}

impl OutputSettings {
    pub fn get(&self) -> (bool, Rotation) {
        (self.mirror.load(Relaxed), Rotation::from_degrees(self.rotation.load(Relaxed) as u16 * 90))
    }
    pub fn fps(&self) -> u32 {
        self.fps.load(Relaxed)
    }
    /// Only 30 and 60 are offered.
    pub fn set_fps(&self, fps: u32) {
        self.fps.store(if fps >= 45 { 60 } else { 30 }, Relaxed);
    }
    pub fn set_rotation(&self, r: Rotation) {
        self.rotation.store((r.degrees() / 90) as u8, Relaxed);
    }
}

/// Shared by both pipelines of one session.
pub struct MediaCtx {
    pub sinks: Arc<Sinks>,
    pub counters: Arc<Counters>,
    pub settings: Arc<OutputSettings>,
    pub preview: tokio::sync::watch::Sender<Option<Arc<Vec<u8>>>>,
    pub started: Instant,
}

pub(crate) fn rms_db(pcm: &[f32]) -> f32 {
    if pcm.is_empty() {
        return -100.0;
    }
    let sum: f32 = pcm.iter().map(|s| s * s).sum();
    let rms = (sum / pcm.len() as f32).sqrt();
    (20.0 * rms.max(1e-5).log10()).max(-100.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn levels() {
        assert!(super::rms_db(&[0.0; 10]) <= -99.0);
        let full = super::rms_db(&[1.0, -1.0, 1.0]);
        assert!(full.abs() < 0.01);
    }
}
