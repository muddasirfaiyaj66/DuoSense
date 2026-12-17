//! Audio outputs for DuoSense.
//!
//! * [`CpalSink`] plays the phone's audio into any output device. Pointed at a
//!   loopback driver (VB-CABLE on Windows, BlackHole on macOS) the phone becomes
//!   a microphone other apps can select. Pointed at the default device it is a
//!   "listen" monitor.
//! * On Linux, [`linux_pulse::PulseMic`] creates a "DuoSense Mic" source with
//!   PulseAudio / PipeWire and feeds it, so no extra driver is needed.

mod aec;
mod cpal_sink;
#[cfg(target_os = "linux")]
pub mod linux_pulse;

pub use aec::EchoCanceller;
pub use cpal_sink::{list_output_devices, CpalSink};

use std::sync::Arc;

/// The loopback device DuoSense writes to, per OS, and the name apps see.
pub struct VirtualMicTarget {
    /// Substring of the output device to play into.
    pub output_match: &'static str,
    /// What the user selects as the microphone in Zoom/Meet/Discord.
    pub app_sees: &'static str,
}

pub fn virtual_mic_target() -> Option<VirtualMicTarget> {
    if cfg!(target_os = "windows") {
        Some(VirtualMicTarget { output_match: "CABLE Input", app_sees: "CABLE Output (VB-Audio Virtual Cable)" })
    } else if cfg!(target_os = "macos") {
        Some(VirtualMicTarget { output_match: "BlackHole", app_sees: "BlackHole 2ch" })
    } else {
        None // Linux uses linux_pulse
    }
}

/// True when the loopback driver this OS needs is present.
pub fn virtual_mic_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        linux_pulse::available()
    }
    #[cfg(not(target_os = "linux"))]
    {
        virtual_mic_target()
            .map(|t| list_output_devices().iter().any(|d| d.contains(t.output_match)))
            .unwrap_or(false)
    }
}

/// Open the virtual microphone sink for this OS.
pub fn open_virtual_mic() -> anyhow::Result<Arc<dyn duosense_core::MediaSink>> {
    #[cfg(target_os = "linux")]
    {
        Ok(Arc::new(linux_pulse::PulseMic::open()?))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let t = virtual_mic_target().ok_or_else(|| anyhow::anyhow!("unsupported OS"))?;
        Ok(CpalSink::open("virtual-mic", Some(t.output_match))?)
    }
}
