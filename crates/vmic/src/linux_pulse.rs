//! Linux virtual microphone through PulseAudio or PipeWire (pipewire-pulse).
//!
//! Creates a null sink `duosense_sink` and a remapped source "DuoSense Mic"
//! from its monitor, then streams PCM into the sink with `pacat` (or `pw-cat`).
//! Apps select "DuoSense Mic" as their microphone. Modules are unloaded on drop.

use anyhow::{anyhow, Context, Result};
use duosense_core::MediaSink;
use parking_lot::Mutex;
use std::io::Write;
use std::process::{Child, ChildStdin, Command, Stdio};

const SINK: &str = "duosense_sink";
const SOURCE: &str = "duosense_mic";

fn has(cmd: &str) -> bool {
    Command::new(cmd).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

pub fn available() -> bool {
    has("pactl") && (has("pacat") || has("pw-cat"))
}

fn pactl(args: &[&str]) -> Result<String> {
    let out = Command::new("pactl").args(args).output().context("running pactl")?;
    if !out.status.success() {
        return Err(anyhow!("pactl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub struct PulseMic {
    modules: Vec<String>,
    child: Mutex<Option<(Child, ChildStdin)>>,
}

impl PulseMic {
    pub fn open() -> Result<Self> {
        let mut modules = Vec::new();
        let existing = pactl(&["list", "short", "sinks"]).unwrap_or_default();
        if !existing.contains(SINK) {
            modules.push(pactl(&[
                "load-module", "module-null-sink",
                &format!("sink_name={SINK}"),
                "sink_properties=device.description=DuoSense-Output",
                "rate=48000", "channels=1",
            ])?);
        }
        let sources = pactl(&["list", "short", "sources"]).unwrap_or_default();
        if !sources.contains(SOURCE) {
            modules.push(pactl(&[
                "load-module", "module-remap-source",
                &format!("master={SINK}.monitor"),
                &format!("source_name={SOURCE}"),
                "source_properties=device.description=DuoSense-Mic",
            ])?);
        }
        let child = spawn_player()?;
        Ok(Self { modules, child: Mutex::new(Some(child)) })
    }
}

fn spawn_player() -> Result<(Child, ChildStdin)> {
    let mut cmd = if has("pacat") {
        let mut c = Command::new("pacat");
        c.args(["--playback", &format!("--device={SINK}"), "--format=float32le", "--rate=48000", "--channels=1", "--latency-msec=30", "--client-name=DuoSense"]);
        c
    } else {
        let mut c = Command::new("pw-cat");
        c.args(["--playback", "--target", SINK, "--format", "f32", "--rate", "48000", "--channels", "1", "--latency", "30ms", "-"]);
        c
    };
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().context("starting pacat/pw-cat")?;
    let stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
    Ok((child, stdin))
}

impl MediaSink for PulseMic {
    fn name(&self) -> String {
        "virtual-mic".into()
    }
    fn on_audio(&self, pcm: &[f32], _rate: u32, _channels: u16) {
        let mut bytes = Vec::with_capacity(pcm.len() * 4);
        for s in pcm {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        let mut g = self.child.lock();
        let failed = match g.as_mut() {
            Some((_, stdin)) => stdin.write_all(&bytes).is_err(),
            None => true,
        };
        if failed {
            *g = spawn_player().ok();
        }
    }
}

impl Drop for PulseMic {
    fn drop(&mut self) {
        if let Some((mut c, _)) = self.child.lock().take() {
            let _ = c.kill();
        }
        for m in self.modules.iter().rev() {
            let _ = pactl(&["unload-module", m]);
        }
    }
}
