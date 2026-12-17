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

#[derive(Default)]
pub struct Sinks(RwLock<Vec<Arc<dyn MediaSink>>>);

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
    pub fn audio(&self, pcm: &[f32]) {
        for s in self.0.read().iter() {
            s.on_audio(pcm, AUDIO_RATE, AUDIO_CHANNELS);
        }
    }
    pub fn stop(&self) {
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
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self { mirror: AtomicBool::new(false), rotation: AtomicU8::new(0) }
    }
}

impl OutputSettings {
    pub fn get(&self) -> (bool, Rotation) {
        (self.mirror.load(Relaxed), Rotation::from_degrees(self.rotation.load(Relaxed) as u16 * 90))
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
