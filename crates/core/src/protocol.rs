//! Signaling messages exchanged with the phone over WSS (JSON).

use crate::events::{PhoneState, Stats};
use serde::{Deserialize, Serialize};
use webrtc::ice_transport::ice_candidate::RTCIceCandidateInit;

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PhoneMsg {
    Hello {
        #[serde(default)]
        token: Option<String>,
        #[serde(default)]
        device_id: Option<String>,
        #[serde(default)]
        secret: Option<String>,
        #[serde(default)]
        name: String,
    },
    Offer { sdp: String },
    Ice { candidate: RTCIceCandidateInit },
    State(PhoneState),
    Pong { t: f64 },
    Setting {
        #[serde(default)]
        mirror: Option<bool>,
        #[serde(default)]
        rotate: Option<u16>,
        #[serde(default)]
        fps: Option<u32>,
    },
    Error { code: String, #[serde(default)] message: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DesktopMsg {
    Paired { device_id: String, secret: String, desktop: String },
    Welcome { desktop: String },
    Denied { code: crate::ErrorCode, message: String },
    Answer { sdp: String },
    Ice { candidate: RTCIceCandidateInit },
    Control {
        #[serde(skip_serializing_if = "Option::is_none")]
        facing: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        res: Option<String>,
    },
    Settings { mirror: bool, rotate: u16, fps: u32 },
    Ping { t: f64 },
    Stats(Stats),
    Replaced,
    Error { code: crate::ErrorCode, message: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_phone_messages() {
        let m: PhoneMsg = serde_json::from_str(r#"{"type":"hello","token":"ab","name":"iPhone"}"#).unwrap();
        assert!(matches!(m, PhoneMsg::Hello { token: Some(_), .. }));
        let m: PhoneMsg = serde_json::from_str(r#"{"type":"ice","candidate":{"candidate":"candidate:1 1 udp 1 192.168.1.2 5000 typ host","sdpMid":"0","sdpMLineIndex":0}}"#).unwrap();
        assert!(matches!(m, PhoneMsg::Ice { .. }));
        let m: PhoneMsg = serde_json::from_str(r#"{"type":"state","hidden":true,"facing":"user"}"#).unwrap();
        assert!(matches!(m, PhoneMsg::State(PhoneState { hidden: true, .. })));
        let s = serde_json::to_string(&DesktopMsg::Control { facing: Some("environment".into()), res: None }).unwrap();
        assert_eq!(s, r#"{"type":"control","facing":"environment"}"#);
    }
}
