//! User-facing error codes and the plain-language explanation for each.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    DifferentNetwork,
    FirewallBlocked,
    PermissionDenied,
    CameraBusy,
    MissingDriver,
    ScreenLocked,
    CertNotTrusted,
    PairingExpired,
    PairingDenied,
    NotLocalNetwork,
    PortInUse,
    MediaFailed,
    Internal,
}

impl ErrorCode {
    pub fn from_phone(code: &str) -> Self {
        match code {
            "permission_denied" => Self::PermissionDenied,
            "camera_busy" => Self::CameraBusy,
            "screen_locked" => Self::ScreenLocked,
            "cert_not_trusted" => Self::CertNotTrusted,
            "media_failed" => Self::MediaFailed,
            _ => Self::Internal,
        }
    }

    /// A short explanation with the fix, written for the person at the desk.
    pub fn explain(self) -> &'static str {
        match self {
            Self::DifferentNetwork => "The phone can't reach this computer. Make sure both are on the same Wi-Fi network (not a guest network, and not mobile data). Some routers isolate clients: turn off 'AP/client isolation'.",
            Self::FirewallBlocked => "The phone reached DuoSense but audio/video could not get through. Allow DuoSense through the firewall on private networks (Windows: Settings > Privacy & security > Windows Security > Firewall > Allow an app).",
            Self::PermissionDenied => "The phone blocked camera or microphone access. In the phone browser, tap the site settings (the icon next to the address) and allow Camera and Microphone, then reload.",
            Self::CameraBusy => "The phone camera is in use by another app. Close other camera apps on the phone and tap Start again.",
            Self::MissingDriver => "A virtual camera or microphone driver is missing. Open the Drivers section for install steps.",
            Self::ScreenLocked => "The phone screen is locked or the browser is in the background. Keep the DuoSense page open and the screen on; streaming resumes automatically.",
            Self::CertNotTrusted => "The phone has not accepted this computer's security certificate. Open the link again and choose 'Advanced > Proceed' (Chrome) or 'Show Details > visit this website' (Safari).",
            Self::PairingExpired => "This QR code has expired or was already used. Scan the new QR code shown on the computer.",
            Self::PairingDenied => "The pairing request was declined on the computer.",
            Self::NotLocalNetwork => "Connection refused: DuoSense only accepts devices on the local network.",
            Self::PortInUse => "The DuoSense port is already in use. Close the other DuoSense window, or start with a different port (--port).",
            Self::MediaFailed => "The video/audio connection failed. Check that both devices are on the same Wi-Fi and that the firewall allows DuoSense.",
            Self::Internal => "Something went wrong inside DuoSense. Check the log for details.",
        }
    }
}
