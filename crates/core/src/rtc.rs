//! WebRTC peer connection for one phone session (receive only).

use crate::lanfilter;
use anyhow::Result;
use std::sync::Arc;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264, MIME_TYPE_OPUS};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::APIBuilder;
use webrtc::ice::udp_mux::{UDPMux, UDPMuxDefault, UDPMuxParams};
use webrtc::ice::udp_network::UDPNetwork;
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtp_transceiver::rtp_codec::{
    RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType,
};
use webrtc::rtp_transceiver::RTCPFeedback;

/// All media for every session goes through one UDP socket, on the same port
/// number as the HTTPS server, so a firewall only needs TCP+UDP on one port.
pub(crate) fn bind_udp_mux(port: u16) -> Result<Arc<UDPMuxDefault>> {
    let sock = std::net::UdpSocket::bind(("0.0.0.0", port))
        .map_err(|e| anyhow::anyhow!("cannot use UDP port {port} for media: {e}"))?;
    sock.set_nonblocking(true)?;
    #[cfg(windows)]
    disable_udp_connreset(&sock);
    let sock = tokio::net::UdpSocket::from_std(sock)?;
    Ok(UDPMuxDefault::new(UDPMuxParams::new(sock)))
}

/// Windows reports an ICMP "port unreachable" (sent after we probe a candidate
/// the phone already closed) as WSAECONNRESET on the next recv. webrtc-ice
/// treats any recv error as fatal and stops reading the socket, which kills
/// media. Turn that behaviour off.
#[cfg(windows)]
fn disable_udp_connreset(sock: &std::net::UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{WSAIoctl, SIO_UDP_CONNRESET};
    let mut off: u32 = 0;
    let mut returned: u32 = 0;
    // SAFETY: valid socket handle, correctly sized in/out buffers, no overlapped I/O.
    let rc = unsafe {
        WSAIoctl(
            sock.as_raw_socket() as usize,
            SIO_UDP_CONNRESET,
            &mut off as *mut u32 as *mut core::ffi::c_void,
            4,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
            None,
        )
    };
    if rc != 0 {
        tracing::warn!("could not disable UDP connection-reset reporting");
    }
}

fn feedback() -> Vec<RTCPFeedback> {
    [("goog-remb", ""), ("ccm", "fir"), ("nack", ""), ("nack", "pli"), ("transport-cc", "")]
        .into_iter()
        .map(|(t, p)| RTCPFeedback { typ: t.into(), parameter: p.into() })
        .collect()
}

fn media_engine() -> Result<MediaEngine> {
    let mut m = MediaEngine::default();
    // H.264 only: every phone browser has a hardware H.264 encoder.
    // x-google-start-bitrate lets Chrome begin near 720p quality instead of
    // ramping up from ~300 kbps (Safari ignores it).
    // Baseline, constrained baseline, main and high profiles.
    for (pt, profile) in [(102u8, "42001f"), (108, "42e01f"), (127, "4d001f"), (112, "640c1f")] {
        m.register_codec(
            RTCRtpCodecParameters {
                capability: RTCRtpCodecCapability {
                    mime_type: MIME_TYPE_H264.into(),
                    clock_rate: 90_000,
                    channels: 0,
                    sdp_fmtp_line: format!(
                        "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id={profile};x-google-start-bitrate=2000;x-google-max-bitrate=8000"
                    ),
                    rtcp_feedback: feedback(),
                },
                payload_type: pt,
                ..Default::default()
            },
            RTPCodecType::Video,
        )?;
    }
    m.register_codec(
        RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_OPUS.into(),
                clock_rate: 48_000,
                channels: 2,
                sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
                rtcp_feedback: vec![],
            },
            payload_type: 111,
            ..Default::default()
        },
        RTPCodecType::Audio,
    )?;
    Ok(m)
}

pub(crate) async fn new_peer(mux: Arc<UDPMuxDefault>) -> Result<Arc<RTCPeerConnection>> {
    let mut m = media_engine()?;
    let registry = register_default_interceptors(Registry::new(), &mut m)?;
    let mut s = SettingEngine::default();
    s.set_udp_network(UDPNetwork::Muxed(mux as Arc<dyn UDPMux + Send + Sync>));
    // Host candidates on private IPv4 LAN addresses only; no STUN/TURN servers.
    // (Link-local 169.254.x addresses belong to disconnected adapters.)
    s.set_ip_filter(Box::new(|ip| match ip {
        std::net::IpAddr::V4(v4) => v4.is_private() && lanfilter::is_local(ip),
        std::net::IpAddr::V6(_) => false,
    }));
    let api = APIBuilder::new()
        .with_media_engine(m)
        .with_interceptor_registry(registry)
        .with_setting_engine(s)
        .build();
    let pc = api
        .new_peer_connection(RTCConfiguration { ice_servers: vec![], ..Default::default() })
        .await?;
    Ok(Arc::new(pc))
}
