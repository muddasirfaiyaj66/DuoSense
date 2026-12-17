//! One phone's signaling session: authenticate, negotiate WebRTC, relay
//! controls, measure RTT.

use crate::engine::{Active, Inner};
use crate::events::Event;
use crate::media::{audio, video, MediaCtx};
use crate::protocol::{DesktopMsg, PhoneMsg};
use crate::{rtc, ErrorCode, Rotation};
use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use std::net::IpAddr;
use std::sync::{atomic::Ordering::Relaxed, Arc};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, Notify};
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as PcState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtp_transceiver::rtp_codec::RTPCodecType;

type WsRx = futures_util::stream::SplitStream<WebSocket>;

async fn next_msg(rx: &mut WsRx) -> Option<PhoneMsg> {
    while let Some(Ok(msg)) = rx.next().await {
        match msg {
            Message::Text(t) => match serde_json::from_str::<PhoneMsg>(t.as_str()) {
                Ok(m) => return Some(m),
                Err(e) => tracing::debug!("ignoring bad message: {e}"),
            },
            Message::Close(_) => return None,
            _ => {}
        }
    }
    None
}

struct Authed {
    device_id: String,
    name: String,
    new_secret: Option<String>,
}

async fn authenticate(msg: Option<PhoneMsg>, ip: IpAddr, inner: &Arc<Inner>) -> Result<Authed, ErrorCode> {
    let Some(PhoneMsg::Hello { token, device_id, secret, name }) = msg else {
        return Err(ErrorCode::PairingExpired);
    };
    let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    let name = if name.trim().is_empty() { "Phone".to_string() } else { name };

    // A remembered phone reconnects without asking again.
    if let (Some(id), Some(secret)) = (&device_id, &secret) {
        if let Some(d) = inner.pairing.verify(id, secret) {
            return Ok(Authed { device_id: d.id, name: d.name, new_secret: None });
        }
    }
    let Some(token) = token else { return Err(ErrorCode::PairingExpired) };
    if !inner.pairing.consume(&token) {
        return Err(ErrorCode::PairingExpired);
    }
    if !inner.auto_approve {
        let req = inner.next_id.fetch_add(1, Relaxed);
        let (tx, rx) = oneshot::channel();
        inner.pending.lock().insert(req, tx);
        inner.emit(Event::ApprovalRequest { id: req, name: name.clone(), ip: ip.to_string() });
        let ok = tokio::time::timeout(Duration::from_secs(120), rx)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or(false);
        inner.pending.lock().remove(&req);
        inner.emit(Event::ApprovalResolved { id: req, approved: ok });
        if !ok {
            return Err(ErrorCode::PairingDenied);
        }
    }
    let (id, secret) = inner.pairing.add_device(&name);
    Ok(Authed { device_id: id, name, new_secret: Some(secret) })
}

pub(crate) async fn run(socket: WebSocket, ip: IpAddr, inner: Arc<Inner>) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out, mut out_rx) = mpsc::unbounded_channel::<DesktopMsg>();
    let writer = tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            let s = serde_json::to_string(&m).unwrap_or_default();
            if ws_tx.send(Message::Text(s.into())).await.is_err() {
                break;
            }
        }
        let _ = ws_tx.close().await;
    });

    let hello = tokio::time::timeout(Duration::from_secs(15), next_msg(&mut ws_rx)).await.ok().flatten();
    let authed = match authenticate(hello, ip, &inner).await {
        Ok(a) => a,
        Err(code) => {
            let _ = out.send(DesktopMsg::Denied { code, message: code.explain().into() });
            drop(out);
            let _ = writer.await;
            return;
        }
    };
    let desktop = inner.desktop_name.clone();
    let _ = out.send(match authed.new_secret {
        Some(secret) => DesktopMsg::Paired { device_id: authed.device_id.clone(), secret, desktop },
        None => DesktopMsg::Welcome { desktop },
    });

    // Only one phone streams at a time; a new one replaces the old one.
    let sid = inner.next_id.fetch_add(1, Relaxed);
    let kill = Arc::new(Notify::new());
    if let Some(old) = inner.active.lock().replace(Active { id: sid, out: out.clone(), kill: kill.clone() }) {
        let _ = old.out.send(DesktopMsg::Replaced);
        old.kill.notify_one();
    }
    inner.emit(Event::Connected { device_id: authed.device_id, name: authed.name, ip: ip.to_string() });
    let (mirror, rot) = inner.settings.get();
    let _ = out.send(DesktopMsg::Settings { mirror, rotate: rot.degrees(), fps: inner.settings.fps() });

    let mut pc: Option<Arc<RTCPeerConnection>> = None;
    // With BUNDLE only the first m-line's transport is used; candidates for the
    // others point at sockets the browser closes, so skip them.
    let mut bundle_mid: Option<String> = None;
    let mut ping = tokio::time::interval(Duration::from_secs(1));
    let mut reason = "phone disconnected".to_string();
    loop {
        tokio::select! {
            _ = kill.notified() => { reason = "replaced by another phone".into(); break; }
            _ = ping.tick() => {
                let _ = out.send(DesktopMsg::Ping { t: inner.now_ms() });
                let _ = out.send(DesktopMsg::Stats(inner.stats.lock().clone()));
            }
            msg = next_msg(&mut ws_rx) => {
                let Some(msg) = msg else { break };
                match msg {
                    PhoneMsg::Offer { sdp } => {
                        if let Some(old) = pc.take() { let _ = old.close().await; }
                        bundle_mid = sdp.lines().find_map(|l| l.strip_prefix("a=mid:")).map(|m| m.trim().to_string());
                        match negotiate(&inner, &out, sdp, sid).await {
                            Ok(p) => pc = Some(p),
                            Err(e) => {
                                tracing::error!("negotiation failed: {e:#}");
                                let _ = out.send(DesktopMsg::Error { code: ErrorCode::MediaFailed, message: format!("{e}") });
                                inner.emit(Event::error(ErrorCode::MediaFailed));
                            }
                        }
                    }
                    PhoneMsg::Ice { candidate } => {
                        tracing::debug!("remote candidate: {}", candidate.candidate);
                        let other_mid = matches!((&candidate.sdp_mid, &bundle_mid), (Some(m), Some(b)) if !m.is_empty() && m != b);
                        if other_mid {
                            continue;
                        }
                        if let Some(p) = &pc {
                            if let Err(e) = p.add_ice_candidate(candidate).await {
                                tracing::debug!("bad ICE candidate: {e}");
                            }
                        }
                    }
                    PhoneMsg::State(s) => {
                        if s.hidden {
                            inner.emit(Event::error(ErrorCode::ScreenLocked));
                        }
                        inner.emit(Event::PhoneState(s));
                    }
                    PhoneMsg::Pong { t } => {
                        let rtt = (inner.now_ms() - t).max(0.0) as f32;
                        *inner.rtt.lock() = Some(rtt);
                    }
                    PhoneMsg::Setting { mirror, rotate, fps } => {
                        if let Some(m) = mirror { inner.settings.mirror.store(m, Relaxed); }
                        if let Some(r) = rotate { inner.settings.set_rotation(Rotation::from_degrees(r)); }
                        if let Some(f) = fps { inner.settings.set_fps(f); }
                        inner.broadcast_settings();
                    }
                    PhoneMsg::Error { code, message } => {
                        let code = ErrorCode::from_phone(&code);
                        tracing::warn!("phone reported {code:?}: {message}");
                        inner.emit(Event::Error { code, message: code.explain().into() });
                    }
                    PhoneMsg::Hello { .. } => {}
                }
            }
        }
    }

    if let Some(p) = pc.take() {
        let _ = p.close().await;
    }
    let mut active = inner.active.lock();
    if active.as_ref().map(|a| a.id) == Some(sid) {
        *active = None;
        drop(active);
        inner.media_connected.store(false, Relaxed);
        inner.sinks.stop();
        let _ = inner.preview.send(None);
        inner.emit(Event::Disconnected { reason });
    }
    drop(out);
    writer.abort();
}

async fn negotiate(
    inner: &Arc<Inner>,
    out: &mpsc::UnboundedSender<DesktopMsg>,
    sdp: String,
    sid: u64,
) -> anyhow::Result<Arc<RTCPeerConnection>> {
    let pc = rtc::new_peer(inner.udp_mux.clone()).await?;

    let (i2, o2) = (inner.clone(), out.clone());
    pc.on_peer_connection_state_change(Box::new(move |s| {
        tracing::info!("media connection: {s}");
        let current = i2.active.lock().as_ref().map(|a| a.id) == Some(sid);
        if current {
            match s {
                PcState::Connected => {
                    i2.media_connected.store(true, Relaxed);
                    i2.emit(Event::MediaConnected);
                }
                PcState::Failed => {
                    i2.media_connected.store(false, Relaxed);
                    let _ = o2.send(DesktopMsg::Error { code: ErrorCode::FirewallBlocked, message: ErrorCode::FirewallBlocked.explain().into() });
                    i2.emit(Event::error(ErrorCode::FirewallBlocked));
                }
                PcState::Disconnected => i2.media_connected.store(false, Relaxed),
                _ => {}
            }
        }
        Box::pin(async {})
    }));

    let ctx = Arc::new(MediaCtx {
        sinks: inner.sinks.clone(),
        counters: inner.counters.clone(),
        settings: inner.settings.clone(),
        preview: inner.preview.clone(),
        started: Instant::now(),
    });
    let weak = Arc::downgrade(&pc);
    pc.on_track(Box::new(move |track, _recv, _tr| {
        let (ctx, weak) = (ctx.clone(), weak.clone());
        Box::pin(async move {
            let codec = track.codec();
            tracing::info!("track: {} {}", codec.capability.mime_type, codec.capability.sdp_fmtp_line);
            match track.kind() {
                RTPCodecType::Video => { tokio::spawn(video::run(track, weak, ctx)); }
                RTPCodecType::Audio => { tokio::spawn(audio::run(track, ctx)); }
                _ => {}
            }
        })
    }));

    pc.set_remote_description(RTCSessionDescription::offer(sdp)?).await?;
    let answer = pc.create_answer(None).await?;
    // Host-only gathering finishes in milliseconds: send every candidate inside
    // the answer instead of trickling them separately.
    let mut gathered = pc.gathering_complete_promise().await;
    pc.set_local_description(answer).await?;
    let _ = tokio::time::timeout(Duration::from_secs(3), gathered.recv()).await;
    let local = pc.local_description().await.ok_or_else(|| anyhow::anyhow!("no local description"))?;
    tracing::debug!("answer candidates: {:?}", local.sdp.lines().filter(|l| l.starts_with("a=candidate")).collect::<Vec<_>>());
    let _ = out.send(DesktopMsg::Answer { sdp: local.sdp });

    // If signaling works but media never connects, UDP is being blocked.
    let (weak, i3, o3) = (Arc::downgrade(&pc), inner.clone(), out.clone());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(12)).await;
        if let Some(pc) = weak.upgrade() {
            let st = pc.connection_state();
            if st != PcState::Connected && st != PcState::Closed {
                let _ = o3.send(DesktopMsg::Error { code: ErrorCode::FirewallBlocked, message: ErrorCode::FirewallBlocked.explain().into() });
                i3.emit(Event::error(ErrorCode::FirewallBlocked));
            }
        }
    });
    Ok(pc)
}
