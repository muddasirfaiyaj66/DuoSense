//! duosense-cli: the DuoSense terminal app.
//!
//! Prints a QR code, asks you to approve new phones, and feeds the virtual
//! camera / microphone. Works over SSH and on machines without a desktop UI.

use anyhow::Result;
use clap::{Parser, Subcommand};
use duosense_core::{config, Engine, EngineConfig, Event, Rotation};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "duosense-cli", version, about = "Use your phone as a webcam and microphone, from the terminal.")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,

    /// HTTPS port the phone connects to (media uses UDP on the same port).
    #[arg(long, default_value_t = config::DEFAULT_PORT, global = true)]
    port: u16,

    /// Folder for the certificate and paired devices.
    #[arg(long, global = true)]
    config_dir: Option<PathBuf>,

    /// Also play the phone's audio on this computer's speakers.
    #[arg(long)]
    listen: bool,

    /// Do not feed the virtual microphone.
    #[arg(long)]
    no_mic: bool,

    /// Turn off echo cancellation (on by default: removes the sound this
    /// computer plays from the phone's microphone).
    #[arg(long)]
    no_echo_cancel: bool,

    /// Do not feed the virtual camera.
    #[arg(long)]
    no_camera: bool,

    /// Frame rate: 30 or 60. 60 needs a phone and browser that can capture it.
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(30..=60))]
    fps: u32,

    /// Virtual camera output size. The phone picture is letterboxed into it.
    #[arg(long, default_value = "1280x720", value_parser = parse_size)]
    camera_size: (usize, usize),

    /// Print events as JSON lines (for scripts).
    #[arg(long)]
    json: bool,

    /// Exit after this many seconds (for scripts and tests).
    #[arg(long)]
    exit_after: Option<u64>,

    /// Approve every phone without asking. For automated tests only.
    #[arg(long, hide = true)]
    auto_approve_for_testing: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// List paired phones.
    Devices,
    /// Forget a paired phone (it will have to scan the QR code again).
    Forget { id: String },
    /// List audio output devices.
    AudioDevices,
}

const HELP: &str = "Commands: y/n approve · m mirror · r rotate · f flip camera · 720/1080 resolution · 30fps/60fps · l listen on/off · s stats · d devices · ca (remove the phone's certificate warning) · q quit";

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,duosense=info,webrtc_ice=error,webrtc=error".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let dir = cli.config_dir.clone().unwrap_or_else(config::default_dir);

    match &cli.cmd {
        Some(Cmd::Devices) => {
            let p = duosense_core::pairing::Pairing::load(Some(dir.join("devices.json")));
            let list = p.devices();
            if list.is_empty() {
                println!("No paired phones.");
            }
            for d in list {
                println!("{}  {}", d.id, d.name);
            }
            return Ok(());
        }
        Some(Cmd::Forget { id }) => {
            let p = duosense_core::pairing::Pairing::load(Some(dir.join("devices.json")));
            println!("{}", if p.forget(id) { "Forgotten." } else { "No such device." });
            return Ok(());
        }
        Some(Cmd::AudioDevices) => {
            for d in duosense_vmic::list_output_devices() {
                println!("{d}");
            }
            return Ok(());
        }
        None => {}
    }

    let engine = Engine::start(EngineConfig {
        port: cli.port,
        config_dir: dir,
        auto_approve: cli.auto_approve_for_testing,
    })
    .await?;
    engine.set_fps(cli.fps);
    let info = engine.info();
    let json = cli.json;

    if json {
        println!("{}", serde_json::json!({"type": "ready", "url": info.url, "port": info.port}));
    } else {
        println!("\nDuoSense: scan this with your phone's camera\n");
        println!("{}", duosense_core::qr_text(&info.url));
        println!("  {}\n", info.url);
        println!("  Phone and computer must be on the same Wi-Fi ({} / {}).", info.ip, info.lan.first().map(|a| format!("/{}", a.prefix)).unwrap_or_default());
        println!("  First time: your phone warns about the certificate. Choose");
        println!("  Advanced > Proceed (Chrome) or Show Details > visit this website (Safari).");
        println!("  Certificate SHA-256: {}\n", info.fingerprint);
        println!("  {HELP}\n");
    }

    // Outputs.
    let mut camera = if cli.no_camera {
        None
    } else {
        let st = duosense_vcam::status();
        if !st.available {
            say(json, &format!("Virtual camera not available. {}", st.help));
            None
        } else {
            match duosense_vcam::VirtualCamera::open(cli.camera_size.0, cli.camera_size.1, cli.fps) {
                Ok(cam) => {
                    engine.add_sink(cam.clone());
                    say(json, &format!("Virtual camera ready: select \"{}\" in your video app ({}x{} @ {} fps).", st.name, cli.camera_size.0, cli.camera_size.1, cli.fps));
                    Some(cam)
                }
                Err(e) => {
                    say(json, &format!("Virtual camera unavailable: {e:#}"));
                    None
                }
            }
        }
    };
    if !cli.no_echo_cancel {
        match duosense_vmic::EchoCanceller::new() {
            Ok(a) => engine.set_audio_processor(Some(a)),
            Err(e) => eprintln!("Echo cancellation unavailable: {e:#}"),
        }
    }
    if !cli.no_mic {
        if duosense_vmic::virtual_mic_available() {
            match duosense_vmic::open_virtual_mic() {
                Ok(s) => {
                    engine.add_sink(s);
                    let name = duosense_vmic::virtual_mic_target().map(|t| t.app_sees).unwrap_or("DuoSense-Mic");
                    say(json, &format!("Virtual microphone ready: select \"{name}\" as the microphone in your app."));
                }
                Err(e) => say(json, &format!("Virtual microphone unavailable: {e}")),
            }
        } else {
            say(json, &missing_mic_hint());
        }
    }
    let mut listen: Option<Arc<duosense_vmic::CpalSink>> = None;
    if cli.listen {
        listen = open_listen(&engine, json);
    }

    // Stdin commands on a plain thread (works over SSH, no raw mode).
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if cmd_tx.send(line.trim().to_lowercase()).is_err() {
                break;
            }
        }
    });

    let mut events = engine.subscribe();
    let mut pending: Vec<u64> = Vec::new();
    let mut facing = "user".to_string();
    let deadline = async {
        match cli.exit_after {
            Some(s) => tokio::time::sleep(Duration::from_secs(s)).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(deadline);
    let mut stat_tick = 0u32;

    loop {
        tokio::select! {
            _ = &mut deadline => break,
            _ = tokio::signal::ctrl_c() => break,
            ev = events.recv() => {
                let Ok(ev) = ev else { continue };
                if json {
                    if let Event::Settings { fps, .. } = &ev { reopen_camera(&engine, &mut camera, *fps, json); }
                    println!("{}", serde_json::to_string(&ev).unwrap_or_default());
                    let _ = std::io::stdout().flush();
                    continue;
                }
                match ev {
                    Event::PairingUrl { url, .. } => {
                        println!("\nNew QR code (the previous one was used or expired):\n{}\n  {url}\n", duosense_core::qr_text(&url));
                    }
                    Event::ApprovalRequest { id, name, ip } => {
                        pending.push(id);
                        println!("\n>>> New phone \"{name}\" ({ip}) wants to connect. Approve? Type y or n and press Enter.");
                    }
                    Event::ApprovalResolved { id, approved } => {
                        pending.retain(|p| *p != id);
                        println!("{}", if approved { "Approved." } else { "Declined." });
                    }
                    Event::Connected { name, ip, .. } => println!("Connected: {name} ({ip})"),
                    Event::MediaConnected => println!("Streaming."),
                    Event::Disconnected { reason } => println!("Disconnected: {reason}"),
                    Event::PhoneState(s) => {
                        facing = s.facing.clone();
                        println!("Phone: camera {} · mic {} · {} camera{}", if s.cam_off {"off"} else {"on"}, if s.muted {"muted"} else {"on"}, s.facing, if s.hidden {" · SCREEN LOCKED / IN BACKGROUND"} else {""});
                    }
                    Event::Settings { mirror, rotate, fps } => {
                        reopen_camera(&engine, &mut camera, fps, json);
                        println!("Output: mirror {} · rotate {rotate}° · {fps} fps", if mirror {"on"} else {"off"});
                    }
                    Event::Stats(s) => {
                        stat_tick += 1;
                        if stat_tick % 10 == 1 { println!("{}", fmt_stats(&s)); }
                    }
                    Event::Error { code, message } => println!("! {code:?}: {message}"),
                    Event::Info { message } => println!("{message}"),
                }
            }
            Some(cmd) = cmd_rx.recv() => {
                match cmd.as_str() {
                    "y" | "yes" | "n" | "no" => {
                        if let Some(id) = pending.pop() {
                            engine.approve(id, cmd.starts_with('y'));
                        } else {
                            println!("Nothing to approve.");
                        }
                    }
                    "m" => { let (m, _) = engine.settings(); engine.set_mirror(!m); }
                    "r" => { let (_, r) = engine.settings(); engine.set_rotation(r.next()); }
                    "0" | "90" | "180" | "270" => engine.set_rotation(Rotation::from_degrees(cmd.parse().unwrap_or(0))),
                    "f" => {
                        facing = if facing == "user" { "environment".into() } else { "user".into() };
                        if !engine.switch_camera(&facing) { println!("No phone connected."); }
                    }
                    "30fps" | "60fps" | "30 fps" | "60 fps" => engine.set_fps(if cmd.starts_with('6') { 60 } else { 30 }),
                    "ca" => {
                        println!("\nRemove the certificate warning on a phone (once per phone):");
                        println!("  1. On the phone, open https://{}:{}/duosense-ca.crt", engine.info().ip, engine.port());
                        println!("  2. Android: Settings > Security > Encryption & credentials > Install a certificate > CA certificate > pick DuoSense-CA.crt");
                        println!("     iPhone: Settings > Profile Downloaded > Install, then Settings > General > About > Certificate Trust Settings > turn on \"{}\"", engine.info().ca_name);
                        println!("  3. Check the fingerprint shown on the phone matches: {}\n", engine.info().ca_fingerprint);
                    }
                    "720" | "1080" => { if !engine.set_resolution(&format!("{cmd}p")) { println!("No phone connected."); } }
                    "l" => {
                        if listen.take().is_some() { engine.remove_sink("listen"); println!("Listen off."); }
                        else { listen = open_listen(&engine, json); }
                    }
                    "s" => println!("{}", fmt_stats(&engine.stats())),
                    "d" => {
                        for d in engine.devices() { println!("{}  {}", d.id, d.name); }
                    }
                    "q" | "quit" | "exit" => break,
                    "" => {}
                    _ => println!("{HELP}"),
                }
            }
        }
    }
    engine.shutdown();
    tokio::time::sleep(Duration::from_millis(200)).await;
    Ok(())
}

/// Video apps see the camera's frame rate when they open it, so a change of
/// frame rate means recreating the output (reopen the camera in the app).
fn reopen_camera(engine: &Engine, camera: &mut Option<Arc<duosense_vcam::VirtualCamera>>, fps: u32, json: bool) {
    let Some(old) = camera.as_ref() else { return };
    if old.fps() == fps {
        return;
    }
    let (w, h) = old.size();
    engine.remove_sink("virtual-camera");
    camera.take(); // the queue must be released before a new one is created
    match duosense_vcam::VirtualCamera::open(w, h, fps) {
        Ok(c) => {
            engine.add_sink(c.clone());
            *camera = Some(c);
            say(json, &format!("Virtual camera now {fps} fps. Re-select the camera in your video app to apply it."));
        }
        Err(e) => say(json, &format!("Virtual camera unavailable: {e:#}")),
    }
}

fn parse_size(s: &str) -> Result<(usize, usize), String> {
    let (w, h) = s.split_once(['x', 'X']).ok_or("use WIDTHxHEIGHT, e.g. 1280x720")?;
    let w: usize = w.trim().parse().map_err(|_| "bad width")?;
    let h: usize = h.trim().parse().map_err(|_| "bad height")?;
    if !(160..=3840).contains(&w) || !(120..=2160).contains(&h) {
        return Err("size must be between 160x120 and 3840x2160".into());
    }
    Ok((w, h))
}

fn say(json: bool, msg: &str) {
    if json {
        println!("{}", serde_json::json!({"type": "info", "message": msg}));
    } else {
        println!("{msg}");
    }
}

fn open_listen(engine: &Engine, json: bool) -> Option<Arc<duosense_vmic::CpalSink>> {
    match duosense_vmic::CpalSink::open("listen", None) {
        Ok(s) => {
            engine.add_sink(s.clone());
            say(json, &format!("Listening on {}.", s.device_name()));
            Some(s)
        }
        Err(e) => {
            say(json, &format!("Cannot play audio: {e}"));
            None
        }
    }
}

fn missing_mic_hint() -> String {
    if cfg!(target_os = "windows") {
        "Virtual microphone driver not found. Install VB-CABLE (free) from https://vb-audio.com/Cable/ , reboot, then restart DuoSense.".into()
    } else if cfg!(target_os = "macos") {
        "Virtual microphone driver not found. Install BlackHole 2ch: `brew install blackhole-2ch` or https://existential.audio/blackhole/ , then restart DuoSense.".into()
    } else {
        "Virtual microphone needs PulseAudio or PipeWire tools: install `pulseaudio-utils` (pactl, pacat), then restart DuoSense.".into()
    }
}

fn fmt_stats(s: &duosense_core::Stats) -> String {
    if !s.connected {
        return "Not streaming.".into();
    }
    format!(
        "{}x{} @ {:.0} fps · video {:.0} kbps · audio {:.0} kbps · RTT {} · decode {:.1} ms · est. latency {} · level {:.0} dB · lost {}",
        s.width, s.height, s.video_fps, s.video_kbps, s.audio_kbps,
        s.rtt_ms.map(|r| format!("{r:.0} ms")).unwrap_or("–".into()),
        s.decode_ms,
        s.est_latency_ms.map(|r| format!("~{r:.0} ms")).unwrap_or("–".into()),
        s.audio_level_db, s.packets_lost
    )
}
