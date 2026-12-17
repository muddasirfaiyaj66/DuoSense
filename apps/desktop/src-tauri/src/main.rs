//! DuoSense desktop app (Tauri). The UI lives in ../ui; all media work is in
//! duosense-core and the output crates, shared with the terminal app.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use base64::Engine as _;
use duosense_core::{Engine, EngineConfig, MediaSink, Rotation};
use parking_lot::Mutex;
use serde::Serialize;
use std::sync::Arc;
use tauri::{Emitter, Manager, State};
use tokio::sync::broadcast::error::RecvError;

struct AppState {
    engine: Option<Engine>,
    startup_error: Option<String>,
    listen: Mutex<Option<Arc<duosense_vmic::CpalSink>>>,
    mic: Mutex<Option<Arc<dyn MediaSink>>>,
}

impl AppState {
    fn engine(&self) -> Result<&Engine, String> {
        self.engine.as_ref().ok_or_else(|| self.startup_error.clone().unwrap_or_default())
    }
}

#[derive(Serialize)]
struct InfoOut {
    #[serde(flatten)]
    info: duosense_core::engine::Info,
    qr_svg: String,
    listen: bool,
    mic: bool,
}

#[tauri::command]
fn get_info(state: State<'_, AppState>) -> Result<InfoOut, String> {
    let e = state.engine()?;
    let info = e.info();
    Ok(InfoOut {
        qr_svg: duosense_core::qr_svg(&info.url),
        info,
        listen: state.listen.lock().is_some(),
        mic: state.mic.lock().is_some(),
    })
}

#[tauri::command]
fn qr_svg(url: String) -> String {
    duosense_core::qr_svg(&url)
}

#[tauri::command]
fn approve(state: State<'_, AppState>, id: u64, approved: bool) -> Result<(), String> {
    state.engine()?.approve(id, approved);
    Ok(())
}

#[tauri::command]
fn set_mirror(state: State<'_, AppState>, on: bool) -> Result<(), String> {
    state.engine()?.set_mirror(on);
    Ok(())
}

#[tauri::command]
fn set_rotation(state: State<'_, AppState>, degrees: u16) -> Result<(), String> {
    state.engine()?.set_rotation(Rotation::from_degrees(degrees));
    Ok(())
}

#[tauri::command]
fn switch_camera(state: State<'_, AppState>, facing: String) -> Result<bool, String> {
    Ok(state.engine()?.switch_camera(&facing))
}

#[tauri::command]
fn set_resolution(state: State<'_, AppState>, res: String) -> Result<bool, String> {
    Ok(state.engine()?.set_resolution(&res))
}

#[tauri::command]
fn forget_device(state: State<'_, AppState>, id: String) -> Result<bool, String> {
    Ok(state.engine()?.forget_device(&id))
}

#[tauri::command]
fn set_listen(state: State<'_, AppState>, on: bool) -> Result<String, String> {
    let e = state.engine()?;
    let mut l = state.listen.lock();
    if on {
        let s = duosense_vmic::CpalSink::open("listen", None).map_err(|e| e.to_string())?;
        let name = s.device_name().to_string();
        e.add_sink(s.clone());
        *l = Some(s);
        Ok(name)
    } else {
        e.remove_sink("listen");
        *l = None;
        Ok(String::new())
    }
}

#[tauri::command]
fn set_mic(state: State<'_, AppState>, on: bool) -> Result<(), String> {
    let e = state.engine()?;
    let mut m = state.mic.lock();
    if on {
        let s = duosense_vmic::open_virtual_mic().map_err(|e| e.to_string())?;
        e.add_sink(s.clone());
        *m = Some(s);
    } else {
        e.remove_sink("virtual-mic");
        *m = None;
    }
    Ok(())
}

#[derive(Serialize)]
struct DriverStatus {
    camera_ok: bool,
    camera_name: String,
    camera_help: String,
    mic_ok: bool,
    mic_name: String,
    mic_help: String,
}

#[tauri::command]
fn drivers() -> DriverStatus {
    let mic_ok = duosense_vmic::virtual_mic_available();
    let mic_name = duosense_vmic::virtual_mic_target()
        .map(|t| t.app_sees.to_string())
        .unwrap_or_else(|| "DuoSense-Mic".into());
    let mic_help = if cfg!(target_os = "windows") {
        "Install VB-CABLE (free, by VB-Audio): https://vb-audio.com/Cable/ . Run VBCABLE_Setup_x64.exe as administrator, reboot, then reopen DuoSense."
    } else if cfg!(target_os = "macos") {
        "Install BlackHole 2ch: run `brew install blackhole-2ch`, or download it from https://existential.audio/blackhole/ . Then reopen DuoSense."
    } else {
        "Install PulseAudio tools: `sudo apt install pulseaudio-utils` (Debian/Ubuntu) or `sudo dnf install pulseaudio-utils` (Fedora)."
    };
    DriverStatus {
        camera_ok: false,
        camera_name: "Virtual camera".into(),
        camera_help: "Virtual camera output arrives in the next phase.".into(),
        mic_ok,
        mic_name,
        mic_help: mic_help.into(),
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,duosense=info,webrtc_ice=error,webrtc=error".into()),
        )
        .init();

    tauri::Builder::default()
        .setup(|app| {
            let started = tauri::async_runtime::block_on(Engine::start(EngineConfig::default()));
            let (engine, startup_error) = match started {
                Ok(e) => (Some(e), None),
                Err(e) => (None, Some(format!("{e:#}"))),
            };
            let mic: Option<Arc<dyn MediaSink>> = match &engine {
                Some(e) if duosense_vmic::virtual_mic_available() => {
                    match duosense_vmic::open_virtual_mic() {
                        Ok(s) => { e.add_sink(s.clone()); Some(s) }
                        Err(err) => { tracing::warn!("virtual mic: {err}"); None }
                    }
                }
                _ => None,
            };
            if let Some(engine) = engine.clone() {
                let h = app.handle().clone();
                let mut rx = engine.subscribe();
                tauri::async_runtime::spawn(async move {
                    loop {
                        match rx.recv().await {
                            Ok(ev) => { let _ = h.emit("duosense", &ev); }
                            Err(RecvError::Lagged(_)) => continue,
                            Err(RecvError::Closed) => break,
                        }
                    }
                });
                let h = app.handle().clone();
                let mut prx = engine.preview();
                tauri::async_runtime::spawn(async move {
                    while prx.changed().await.is_ok() {
                        let jpeg = prx.borrow_and_update().clone();
                        let data = jpeg.map(|j| base64::engine::general_purpose::STANDARD.encode(&*j));
                        let _ = h.emit("preview", data);
                    }
                });
            }
            app.manage(AppState { engine, startup_error, listen: Mutex::new(None), mic: Mutex::new(mic) });
            Ok(())
        })
        .on_window_event(|w, ev| {
            if let tauri::WindowEvent::Destroyed = ev {
                if let Some(e) = w.app_handle().state::<AppState>().engine.as_ref() {
                    e.shutdown();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_info, qr_svg, approve, set_mirror, set_rotation, switch_camera,
            set_resolution, forget_device, set_listen, set_mic, drivers
        ])
        .run(tauri::generate_context!())
        .expect("error while running DuoSense");
}
