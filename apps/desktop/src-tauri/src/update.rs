//! In-app updates from GitHub Releases.
//!
//! The release workflow publishes signed installers plus `latest.json`; the
//! app checks it at start and every 6 hours. With automatic updates on (the
//! default) a new version is downloaded and installed as soon as no phone is
//! streaming, then the app restarts. Otherwise the UI shows an "Update" button.
//! Updates are verified against the public key in tauri.conf.json, so only
//! builds signed with the project's private key are installed.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

#[derive(Serialize, Deserialize)]
struct Prefs {
    auto_update: bool,
}

fn prefs_path() -> PathBuf {
    duosense_core::config::default_dir().join("settings.json")
}

pub fn auto_update() -> bool {
    std::fs::read(prefs_path())
        .ok()
        .and_then(|b| serde_json::from_slice::<Prefs>(&b).ok())
        .map(|p| p.auto_update)
        .unwrap_or(true)
}

#[derive(Serialize, Clone)]
pub struct UpdateEvent {
    /// "available", "downloading", "installing", "error", "none"
    pub state: &'static str,
    pub version: String,
    pub current: String,
    pub notes: String,
    pub message: String,
}

fn emit(app: &AppHandle, ev: UpdateEvent) {
    let _ = app.emit("update", ev);
}

fn streaming(app: &AppHandle) -> bool {
    app.state::<crate::AppState>().engine.as_ref().map(|e| e.stats().connected).unwrap_or(false)
}

/// Check GitHub for a newer version. Returns the version found, if any.
async fn check(app: &AppHandle) -> Result<Option<tauri_plugin_updater::Update>, String> {
    let updater = app.updater().map_err(|e| e.to_string())?;
    updater.check().await.map_err(|e| e.to_string())
}

async fn install(app: &AppHandle, update: tauri_plugin_updater::Update) -> Result<(), String> {
    let base = UpdateEvent {
        state: "downloading",
        version: update.version.clone(),
        current: update.current_version.clone(),
        notes: update.body.clone().unwrap_or_default(),
        message: String::new(),
    };
    emit(app, base.clone());
    let a = app.clone();
    let b = base.clone();
    update
        .download_and_install(
            |_, _| {},
            move || emit(&a, UpdateEvent { state: "installing", ..b.clone() }),
        )
        .await
        .map_err(|e| e.to_string())?;
    // Windows: the installer has already closed the app and restarts it.
    app.restart();
}

/// Background task started by main.
pub fn spawn(app: AppHandle) {
    if cfg!(debug_assertions) {
        return; // development builds never update themselves
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        loop {
            match check(&app).await {
                Ok(Some(update)) => {
                    let ev = UpdateEvent {
                        state: "available",
                        version: update.version.clone(),
                        current: update.current_version.clone(),
                        notes: update.body.clone().unwrap_or_default(),
                        message: String::new(),
                    };
                    emit(&app, ev.clone());
                    if auto_update() {
                        // Never interrupt a call: wait until the phone stops.
                        while streaming(&app) {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                        }
                        if let Err(e) = install(&app, update).await {
                            tracing::warn!("update failed: {e}");
                            emit(&app, UpdateEvent { state: "error", message: e, ..ev });
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::info!("update check failed: {e}"),
            }
            tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
        }
    });
}

#[tauri::command]
pub async fn check_update(app: AppHandle) -> Result<UpdateEvent, String> {
    let current = app.package_info().version.to_string();
    Ok(match check(&app).await? {
        Some(u) => UpdateEvent {
            state: "available",
            version: u.version.clone(),
            current,
            notes: u.body.clone().unwrap_or_default(),
            message: String::new(),
        },
        None => UpdateEvent { state: "none", version: current.clone(), current, notes: String::new(), message: String::new() },
    })
}

#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    match check(&app).await? {
        Some(u) => install(&app, u).await,
        None => Err("You already have the latest version.".into()),
    }
}

#[tauri::command]
pub fn get_auto_update() -> bool {
    auto_update()
}

#[tauri::command]
pub fn set_auto_update(on: bool) -> Result<(), String> {
    let p = prefs_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    std::fs::write(&p, serde_json::to_vec(&Prefs { auto_update: on }).unwrap_or_default()).map_err(|e| e.to_string())
}
