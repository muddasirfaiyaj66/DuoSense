//! DuoSense core: everything shared by the desktop app and the terminal app.
//!
//! The phone opens `https://<lan-ip>:<port>/`, pairs over a WSS signaling
//! channel and sends H.264 + Opus over WebRTC. This crate receives, decodes
//! and hands raw frames to [`MediaSink`]s (virtual camera, virtual mic,
//! speakers, preview).

pub mod cert;
pub mod config;
pub mod engine;
pub mod errors;
pub mod events;
pub mod frame;
pub mod lanfilter;
pub mod media;
pub mod net;
pub mod pairing;
pub mod preview;
pub mod protocol;
mod rtc;
mod server;
mod session;

pub use engine::{Engine, EngineConfig};
pub use errors::ErrorCode;
pub use events::{Event, Stats};
pub use frame::{Rotation, VideoFrame};
pub use media::{AudioProcessor, MediaSink};

/// Render `data` as an SVG QR code (for the desktop UI).
pub fn qr_svg(data: &str) -> String {
    use qrcode::render::svg;
    qrcode::QrCode::new(data.as_bytes())
        .map(|c| {
            c.render::<svg::Color>()
                .min_dimensions(240, 240)
                .quiet_zone(true)
                .build()
        })
        .unwrap_or_default()
}

/// Render `data` as a QR code made of Unicode half blocks (for terminals).
pub fn qr_text(data: &str) -> String {
    use qrcode::render::unicode;
    qrcode::QrCode::new(data.as_bytes())
        .map(|c| {
            c.render::<unicode::Dense1x2>()
                .dark_color(unicode::Dense1x2::Light)
                .light_color(unicode::Dense1x2::Dark)
                .quiet_zone(true)
                .build()
        })
        .unwrap_or_default()
}
