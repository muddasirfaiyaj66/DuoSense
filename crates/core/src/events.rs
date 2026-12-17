//! Events the engine publishes to the UI (desktop or terminal).

use crate::errors::ErrorCode;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PhoneState {
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub cam_off: bool,
    #[serde(default)]
    pub facing: String,
    #[serde(default)]
    pub res: String,
    #[serde(default)]
    pub fps: u32,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Stats {
    pub connected: bool,
    pub video_fps: f32,
    pub width: usize,
    pub height: usize,
    pub video_kbps: f32,
    pub audio_kbps: f32,
    pub rtt_ms: Option<f32>,
    pub decode_ms: f32,
    /// Rough phone-to-output latency: half the RTT + capture/encode (one frame)
    /// + reassembly (one frame) + decode. Not a glass-to-glass measurement.
    pub est_latency_ms: Option<f32>,
    pub audio_level_db: f32,
    pub frames_decoded: u64,
    pub audio_packets: u64,
    pub packets_lost: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    PairingUrl { url: String, ip: String, expires_in_s: u64 },
    ApprovalRequest { id: u64, name: String, ip: String },
    ApprovalResolved { id: u64, approved: bool },
    Connected { device_id: String, name: String, ip: String },
    MediaConnected,
    Disconnected { reason: String },
    PhoneState(PhoneState),
    Settings { mirror: bool, rotate: u16, fps: u32 },
    Stats(Stats),
    Error { code: ErrorCode, message: String },
    Info { message: String },
}

impl Event {
    pub fn error(code: ErrorCode) -> Self {
        Event::Error { code, message: code.explain().to_string() }
    }
}
