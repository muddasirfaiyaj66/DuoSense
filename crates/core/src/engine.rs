//! The engine: owns the server, pairing state, sinks and statistics.

use crate::events::{Event, Stats};
use crate::media::{Counters, MediaSink, OutputSettings, Sinks};
use crate::net::{self, LanAddr};
use crate::pairing::{Device, Pairing};
use crate::protocol::DesktopMsg;
use crate::{cert, server, ErrorCode, Rotation};
use anyhow::{Context, Result};
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot, watch, Notify};

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub port: u16,
    pub config_dir: PathBuf,
    /// Skip the approval prompt for new phones. For automated tests only.
    pub auto_approve: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self { port: crate::config::DEFAULT_PORT, config_dir: crate::config::default_dir(), auto_approve: false }
    }
}

pub(crate) struct Active {
    pub id: u64,
    pub out: mpsc::UnboundedSender<DesktopMsg>,
    pub kill: Arc<Notify>,
}

pub(crate) struct Inner {
    pub port: u16,
    pub auto_approve: bool,
    pub desktop_name: String,
    pub pairing: Pairing,
    pub events: broadcast::Sender<Event>,
    pub pending: Mutex<HashMap<u64, oneshot::Sender<bool>>>,
    pub next_id: AtomicU64,
    pub active: Mutex<Option<Active>>,
    pub media_connected: AtomicBool,
    pub sinks: Arc<Sinks>,
    pub counters: Arc<Counters>,
    pub settings: Arc<OutputSettings>,
    pub preview: watch::Sender<Option<Arc<Vec<u8>>>>,
    pub stats: Mutex<Stats>,
    pub rtt: Mutex<Option<f32>>,
    pub started: Instant,
    pub fingerprint: String,
    pub ca_der: Vec<u8>,
    pub ca_fingerprint: String,
    pub ca_name: String,
    pub udp_mux: Arc<webrtc::ice::udp_mux::UDPMuxDefault>,
}

impl Inner {
    pub fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }
    pub fn now_ms(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }
    pub fn send_to_phone(&self, m: DesktopMsg) -> bool {
        self.active.lock().as_ref().map(|a| a.out.send(m).is_ok()).unwrap_or(false)
    }
    pub fn broadcast_settings(&self) {
        let (mirror, rot) = self.settings.get();
        let fps = self.settings.fps();
        self.emit(Event::Settings { mirror, rotate: rot.degrees(), fps });
        self.send_to_phone(DesktopMsg::Settings { mirror, rotate: rot.degrees(), fps });
    }
    fn pairing_url(&self) -> (String, String, u64) {
        let (tok, left) = self.pairing.current_token();
        let ip = net::primary_ip().to_string();
        (format!("https://{ip}:{}/#t={tok}", self.port), ip, left)
    }
}

/// Everything a UI needs to draw the connect screen.
#[derive(Debug, Clone, Serialize)]
pub struct Info {
    pub url: String,
    pub ip: String,
    pub port: u16,
    /// Media uses UDP on the same port number.
    pub udp_port: u16,
    pub expires_in_s: u64,
    pub lan: Vec<LanAddr>,
    pub fingerprint: String,
    /// The optional local CA that removes the phone's certificate warning.
    pub ca_name: String,
    pub ca_fingerprint: String,
    pub devices: Vec<Device>,
    pub connected: bool,
    pub mirror: bool,
    pub rotate: u16,
    pub fps: u32,
}

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
    server: axum_server::Handle,
}

impl Engine {
    /// Start the HTTPS/WSS server and background tasks. Must run inside Tokio.
    pub async fn start(cfg: EngineConfig) -> Result<Engine> {
        // ring (not aws-lc) keeps the build free of NASM/CMake on Windows.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let ips: Vec<_> = net::lan_addrs().iter().map(|a| std::net::IpAddr::V4(a.ip)).collect();
        let tls = cert::load_or_create(&cfg.config_dir, &ips).context("creating TLS certificate")?;

        let listener = std::net::TcpListener::bind(("0.0.0.0", cfg.port)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AddrInUse {
                anyhow::anyhow!("{} (port {})", ErrorCode::PortInUse.explain(), cfg.port)
            } else {
                anyhow::anyhow!("cannot listen on port {}: {e}", cfg.port)
            }
        })?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let udp_mux = crate::rtc::bind_udp_mux(port)?;
        let rustls = axum_server::tls_rustls::RustlsConfig::from_pem(
            tls.cert_pem.into_bytes(),
            tls.key_pem.into_bytes(),
        )
        .await?;

        let (events, _) = broadcast::channel(256);
        let (preview, _) = watch::channel(None);
        let inner = Arc::new(Inner {
            port,
            auto_approve: cfg.auto_approve,
            desktop_name: hostname(),
            pairing: Pairing::load(Some(cfg.config_dir.join("devices.json"))),
            events,
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            active: Mutex::new(None),
            media_connected: AtomicBool::new(false),
            sinks: Arc::new(Sinks::default()),
            counters: Arc::new(Counters::default()),
            settings: Arc::new(OutputSettings::default()),
            preview,
            stats: Mutex::new(Stats::default()),
            rtt: Mutex::new(None),
            started: Instant::now(),
            fingerprint: tls.fingerprint,
            ca_der: tls.ca_der,
            ca_fingerprint: tls.ca_fingerprint,
            ca_name: tls.ca_name,
            udp_mux,
        });

        let handle = axum_server::Handle::new();
        let app = server::router(inner.clone()).into_make_service_with_connect_info::<SocketAddr>();
        let srv = axum_server::from_tcp_rustls(listener, rustls).handle(handle.clone());
        tokio::spawn(async move {
            if let Err(e) = srv.serve(app).await {
                tracing::error!("server stopped: {e}");
            }
        });

        tokio::spawn(url_ticker(Arc::downgrade(&inner)));
        tokio::spawn(stats_ticker(Arc::downgrade(&inner)));
        Ok(Engine { inner, server: handle })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// Latest preview JPEG (about 15 fps while someone is subscribed).
    pub fn preview(&self) -> watch::Receiver<Option<Arc<Vec<u8>>>> {
        self.inner.preview.subscribe()
    }

    pub fn info(&self) -> Info {
        let (url, ip, left) = self.inner.pairing_url();
        let (mirror, rot) = self.inner.settings.get();
        Info {
            url,
            ip,
            port: self.inner.port,
            udp_port: self.inner.port,
            expires_in_s: left,
            lan: net::lan_addrs(),
            fingerprint: self.inner.fingerprint.clone(),
            ca_name: self.inner.ca_name.clone(),
            ca_fingerprint: self.inner.ca_fingerprint.clone(),
            devices: self.inner.pairing.devices(),
            connected: self.inner.active.lock().is_some(),
            mirror,
            rotate: rot.degrees(),
            fps: self.inner.settings.fps(),
        }
    }

    pub fn port(&self) -> u16 {
        self.inner.port
    }

    /// Answer an approval request.
    pub fn approve(&self, request_id: u64, approved: bool) {
        if let Some(tx) = self.inner.pending.lock().remove(&request_id) {
            let _ = tx.send(approved);
        }
    }

    pub fn add_sink(&self, sink: Arc<dyn MediaSink>) {
        self.inner.sinks.add(sink);
    }
    /// Install (or remove) the stage that processes audio before the sinks,
    /// e.g. the echo canceller.
    pub fn set_audio_processor(&self, p: Option<Arc<dyn crate::media::AudioProcessor>>) {
        self.inner.sinks.set_processor(p);
    }
    pub fn has_audio_processor(&self) -> bool {
        self.inner.sinks.has_processor()
    }
    pub fn remove_sink(&self, name: &str) {
        self.inner.sinks.remove(name);
    }
    pub fn sink_names(&self) -> Vec<String> {
        self.inner.sinks.names()
    }

    pub fn set_mirror(&self, on: bool) {
        self.inner.settings.mirror.store(on, Relaxed);
        self.inner.broadcast_settings();
    }
    pub fn set_rotation(&self, r: Rotation) {
        self.inner.settings.set_rotation(r);
        self.inner.broadcast_settings();
    }
    /// Frame rate the phone should capture at (30 or 60).
    pub fn set_fps(&self, fps: u32) {
        self.inner.settings.set_fps(fps);
        self.inner.broadcast_settings();
    }
    pub fn fps(&self) -> u32 {
        self.inner.settings.fps()
    }

    pub fn settings(&self) -> (bool, Rotation) {
        self.inner.settings.get()
    }

    /// Ask the phone to use the front ("user") or back ("environment") camera.
    pub fn switch_camera(&self, facing: &str) -> bool {
        self.inner.send_to_phone(DesktopMsg::Control { facing: Some(facing.into()), res: None })
    }
    /// Ask the phone for "720p" or "1080p".
    pub fn set_resolution(&self, res: &str) -> bool {
        self.inner.send_to_phone(DesktopMsg::Control { facing: None, res: Some(res.into()) })
    }

    pub fn devices(&self) -> Vec<Device> {
        self.inner.pairing.devices()
    }
    pub fn forget_device(&self, id: &str) -> bool {
        self.inner.pairing.forget(id)
    }

    pub fn stats(&self) -> Stats {
        self.inner.stats.lock().clone()
    }

    pub fn shutdown(&self) {
        if let Some(a) = self.inner.active.lock().take() {
            a.kill.notify_one();
        }
        self.server.graceful_shutdown(Some(Duration::from_secs(1)));
        let mux = self.inner.udp_mux.clone();
        tokio::spawn(async move {
            use webrtc::ice::udp_mux::UDPMux;
            let _ = mux.close().await;
        });
    }
}

pub(crate) fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "this computer".into())
}

async fn url_ticker(inner: std::sync::Weak<Inner>) {
    let mut last = String::new();
    loop {
        let Some(i) = inner.upgrade() else { return };
        let (url, ip, left) = i.pairing_url();
        if url != last {
            last = url.clone();
            i.emit(Event::PairingUrl { url, ip, expires_in_s: left });
        }
        drop(i);
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn stats_ticker(inner: std::sync::Weak<Inner>) {
    let mut prev = (0u64, 0u64, 0u64, 0u64);
    let mut t = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Some(i) = inner.upgrade() else { return };
        let c = &i.counters;
        let now = (
            c.frames.load(Relaxed),
            c.video_bytes.load(Relaxed),
            c.audio_bytes.load(Relaxed),
            c.decode_us.load(Relaxed),
        );
        let dt = t.elapsed().as_secs_f32().max(0.001);
        t = Instant::now();
        let frames = now.0.saturating_sub(prev.0);
        let fps = frames as f32 / dt;
        let decode_ms = if frames > 0 { now.3.saturating_sub(prev.3) as f32 / frames as f32 / 1000.0 } else { 0.0 };
        let connected = i.media_connected.load(Relaxed);
        let rtt = if connected { *i.rtt.lock() } else { None };
        let frame_ms = if fps > 1.0 { 1000.0 / fps } else { 33.3 };
        let s = Stats {
            connected,
            video_fps: (fps * 10.0).round() / 10.0,
            width: c.width.load(Relaxed) as usize,
            height: c.height.load(Relaxed) as usize,
            video_kbps: now.1.saturating_sub(prev.1) as f32 * 8.0 / 1000.0 / dt,
            audio_kbps: now.2.saturating_sub(prev.2) as f32 * 8.0 / 1000.0 / dt,
            rtt_ms: rtt,
            decode_ms,
            est_latency_ms: rtt.filter(|_| fps > 0.0).map(|r| r / 2.0 + 2.0 * frame_ms + decode_ms),
            audio_level_db: f32::from_bits(c.level_db.load(Relaxed)),
            frames_decoded: now.0,
            audio_packets: c.audio_packets.load(Relaxed),
            packets_lost: c.lost.load(Relaxed),
        };
        prev = now;
        *i.stats.lock() = s.clone();
        if connected || i.active.lock().is_some() {
            i.emit(Event::Stats(s));
        }
    }
}
