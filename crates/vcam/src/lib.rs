//! Virtual camera output for DuoSense.
//!
//! A [`VirtualCamera`] is a [`MediaSink`]: it receives decoded phone frames,
//! letterboxes them to a fixed output size and hands them to the OS backend
//! at a steady 30 fps. When no phone is streaming it shows a "waiting for
//! your phone" card, so video apps never see a frozen or missing camera.
//!
//! Backends:
//! * Windows: OBS Virtual Camera (shared-memory queue). OBS must be installed;
//!   it does not need to be running.
//! * Linux: v4l2loopback (`/dev/videoN`).
//! * macOS: not available yet (see README).

mod placeholder;
#[cfg(target_os = "linux")]
mod linux_v4l2;
#[cfg(windows)]
mod windows_obs;

use anyhow::Result;
use duosense_core::{MediaSink, VideoFrame};
use parking_lot::{Condvar, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the UI shows about the virtual camera on this computer.
#[derive(Debug, Clone)]
pub struct CameraStatus {
    pub available: bool,
    /// The camera name to pick in Zoom/Meet/Discord/OBS.
    pub name: String,
    /// Install / fix instructions when not available.
    pub help: String,
}


/// A platform video output that accepts fixed-size I420 frames.
pub(crate) trait Backend: Send {
    fn write(&mut self, frame: &VideoFrame) -> Result<()>;
}

/// Is a virtual camera driver usable on this machine, and what is it called?
pub fn status() -> CameraStatus {
    #[cfg(windows)]
    return windows_obs::status();
    #[cfg(target_os = "linux")]
    return linux_v4l2::status();
    #[cfg(target_os = "macos")]
    return CameraStatus {
        available: false,
        name: "OBS Virtual Camera".into(),
        help: "macOS virtual camera output is not implemented yet. Workaround: in OBS, add a Browser or Window Capture of the DuoSense preview and start OBS's own Virtual Camera.".into(),
    };
    #[allow(unreachable_code)]
    CameraStatus { available: false, name: String::new(), help: "Unsupported OS".into() }
}

struct Shared {
    latest: Mutex<Option<Arc<VideoFrame>>>,
    wake: Condvar,
    streaming: AtomicBool,
    stop: AtomicBool,
}

pub struct VirtualCamera {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
    width: usize,
    height: usize,
    fps: u32,
}

impl VirtualCamera {
    /// Open the platform virtual camera with a fixed output size (e.g. 1280x720)
    /// and frame rate (30 or 60). Video apps see this format when they open it.
    pub fn open(width: usize, height: usize, fps: u32) -> Result<Arc<VirtualCamera>> {
        let (width, height) = (width & !1, height & !1);
        let fps = if fps >= 45 { 60 } else { 30 };
        #[cfg(windows)]
        let backend: Box<dyn Backend> = Box::new(windows_obs::ObsQueue::create(width, height, fps)?);
        #[cfg(target_os = "linux")]
        let backend: Box<dyn Backend> = Box::new(linux_v4l2::Loopback::open(width, height, fps)?);
        #[cfg(target_os = "macos")]
        let backend: Box<dyn Backend> = anyhow::bail!("{}", status().help);

        let shared = Arc::new(Shared {
            latest: Mutex::new(None),
            wake: Condvar::new(),
            streaming: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        });
        let s = shared.clone();
        let thread = std::thread::Builder::new()
            .name("duosense-vcam".into())
            .spawn(move || pace(backend, s, width, height, fps))?;
        Ok(Arc::new(VirtualCamera { shared, thread: Some(thread), width, height, fps }))
    }

    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub fn fps(&self) -> u32 {
        self.fps
    }
}

/// Writes a frame as soon as one arrives, and repeats the last frame (or the
/// placeholder) so the output never stalls.
fn pace(mut backend: Box<dyn Backend>, s: Arc<Shared>, w: usize, h: usize, fps: u32) {
    let placeholder = placeholder::frame(w, h);
    let interval = Duration::from_micros(1_000_000 / fps as u64);
    let mut last_out: Option<Arc<VideoFrame>> = None;
    let mut last_write = Instant::now() - interval;
    let mut last_err = Instant::now() - Duration::from_secs(10);
    while !s.stop.load(Ordering::Relaxed) {
        let fresh = {
            let mut g = s.latest.lock();
            if g.is_none() {
                let wait = interval.saturating_sub(last_write.elapsed());
                s.wake.wait_for(&mut g, wait);
            }
            g.take()
        };
        let frame = match fresh {
            Some(f) => {
                let out = Arc::new(f.letterboxed(w, h));
                last_out = Some(out.clone());
                out
            }
            None => {
                if last_write.elapsed() < interval {
                    continue;
                }
                if s.streaming.load(Ordering::Relaxed) {
                    match &last_out {
                        Some(f) => f.clone(),
                        None => placeholder.clone(),
                    }
                } else {
                    last_out = None;
                    placeholder.clone()
                }
            }
        };
        if let Err(e) = backend.write(&frame) {
            if last_err.elapsed() > Duration::from_secs(5) {
                tracing::warn!("virtual camera write failed: {e:#}");
                last_err = Instant::now();
            }
        }
        last_write = Instant::now();
    }
}

impl MediaSink for VirtualCamera {
    fn name(&self) -> String {
        "virtual-camera".into()
    }
    fn on_video(&self, frame: &Arc<VideoFrame>) {
        self.shared.streaming.store(true, Ordering::Relaxed);
        *self.shared.latest.lock() = Some(frame.clone());
        self.shared.wake.notify_one();
    }
    fn on_stop(&self) {
        self.shared.streaming.store(false, Ordering::Relaxed);
    }
}

impl Drop for VirtualCamera {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.wake.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
