//! "Install" button in the drivers panel.
//!
//! Windows: runs windows/install-drivers.ps1 (the same script the installer
//! uses). It downloads VB-CABLE and OBS Studio from their official sites,
//! checks their signatures and installs them; Windows asks for permission
//! (UAC) for each. Progress lines are sent to the UI as "driver-progress".
//!
//! macOS / Linux: these drivers need a password prompt in a terminal or a
//! signed system extension, which a GUI app cannot do silently, so the UI
//! shows the exact commands instead.

use tauri::AppHandle;

#[cfg(windows)]
pub const SCRIPT: &str = include_str!("../windows/install-drivers.ps1");

#[derive(serde::Serialize)]
pub struct InstallResult {
    pub ok: bool,
    pub restart: bool,
    pub log: Vec<String>,
}

#[tauri::command]
pub async fn install_drivers(app: AppHandle, what: String) -> Result<InstallResult, String> {
    #[cfg(windows)]
    {
        let r = tauri::async_runtime::spawn_blocking(move || run_script(&app, &what))
            .await
            .map_err(|e| e.to_string())??;
        Ok(r)
    }
    #[cfg(not(windows))]
    {
        let _ = (app, what);
        Err("Automatic install is only available on Windows. Follow the steps shown under each item.".into())
    }
}

#[cfg(windows)]
fn run_script(app: &AppHandle, what: &str) -> Result<InstallResult, String> {
    use std::os::windows::process::CommandExt;
    use std::time::Duration;
    use tauri::Emitter;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let dir = std::env::temp_dir().join(format!("duosense-install-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let script = dir.join("install-drivers.ps1");
    let log = dir.join("install.log");
    // UTF-8 with BOM so Windows PowerShell 5.1 reads it correctly.
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(SCRIPT.as_bytes());
    std::fs::write(&script, bytes).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&log);

    let mut cmd = std::process::Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .arg("-Log")
        .arg(&log)
        .creation_flags(CREATE_NO_WINDOW);
    match what {
        "mic" => {
            cmd.arg("-Mic");
        }
        "camera" => {
            cmd.arg("-Camera");
        }
        _ => {}
    }
    let mut child = cmd.spawn().map_err(|e| format!("cannot start PowerShell: {e}"))?;
    let mut seen = 0usize;
    let mut lines = Vec::new();
    let mut pump = |lines: &mut Vec<String>| {
        if let Ok(text) = std::fs::read_to_string(&log) {
            let all: Vec<String> = text.lines().map(|l| l.trim_start_matches('\u{feff}').to_string()).collect();
            for l in all.iter().skip(seen) {
                let _ = app.emit("driver-progress", l.clone());
                lines.push(l.clone());
            }
            seen = all.len();
        }
    };
    let status = loop {
        pump(&mut lines);
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(Duration::from_millis(400)),
            Err(e) => return Err(e.to_string()),
        }
    };
    pump(&mut lines);
    let _ = std::fs::remove_dir_all(&dir);
    let code = status.code().unwrap_or(1);
    Ok(InstallResult { ok: code == 0 || code == 3, restart: code == 3, log: lines })
}
