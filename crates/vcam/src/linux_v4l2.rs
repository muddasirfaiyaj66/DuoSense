//! Linux backend: write I420 frames to a v4l2loopback device.
//!
//! v4l2loopback is a kernel module (GPL-2, packaged by every major distro).
//! Load it with `exclusive_caps=1` so Chrome/Zoom list it as a camera:
//!
//! ```text
//! sudo modprobe v4l2loopback devices=1 exclusive_caps=1 card_label="DuoSense Camera"
//! ```

use crate::{Backend, CameraStatus};
use anyhow::{bail, Context, Result};
use duosense_core::VideoFrame;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::PathBuf;

const INSTALL_HELP: &str = "Install v4l2loopback and load it:\n\
  Debian/Ubuntu: sudo apt install v4l2loopback-dkms\n\
  Fedora: sudo dnf install v4l2loopback (RPM Fusion)\n\
  Arch: sudo pacman -S v4l2loopback-dkms\n\
then: sudo modprobe v4l2loopback devices=1 exclusive_caps=1 card_label=\"DuoSense Camera\"\n\
To load it at every boot: echo v4l2loopback | sudo tee /etc/modules-load.d/duosense.conf and\n\
echo 'options v4l2loopback devices=1 exclusive_caps=1 card_label=\"DuoSense Camera\"' | sudo tee /etc/modprobe.d/duosense.conf\n\
With Secure Boot on, the DKMS module must be signed (your distro's DKMS setup usually asks for this once).";

// ---- the parts of <linux/videodev2.h> we need ----

#[repr(C)]
struct Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PixFormat {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    priv_: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

/// `fmt` is a 200-byte union that contains pointers, so it is pointer-aligned.
#[repr(C)]
union FmtUnion {
    pix: PixFormat,
    raw: [u8; 200],
    _align: *const u8,
}

#[repr(C)]
struct Format {
    type_: u32,
    fmt: FmtUnion,
}

const fn ioc(dir: u32, nr: u32, size: usize) -> u32 {
    (dir << 30) | ((size as u32) << 16) | ((b'V' as u32) << 8) | nr
}
const IOC_READ: u32 = 2;
const IOC_RW: u32 = 3;
const VIDIOC_QUERYCAP: u32 = ioc(IOC_READ, 0, std::mem::size_of::<Capability>());
const VIDIOC_S_FMT: u32 = ioc(IOC_RW, 5, std::mem::size_of::<Format>());
const BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
const CAP_VIDEO_OUTPUT: u32 = 0x0000_0002;
const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
const FIELD_NONE: u32 = 1;
const COLORSPACE_SMPTE170M: u32 = 1;
const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | (b as u32) << 8 | (c as u32) << 16 | (d as u32) << 24
}
const PIX_FMT_YUV420: u32 = fourcc(b'Y', b'U', b'1', b'2');

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

fn query(f: &File) -> Option<Capability> {
    // SAFETY: Capability is plain data and the ioctl fills it.
    let mut cap: Capability = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::ioctl(f.as_raw_fd(), VIDIOC_QUERYCAP as _, &mut cap) };
    (r == 0).then_some(cap)
}

/// v4l2loopback devices, as (path, card name).
fn loopback_devices() -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/dev") else { return out };
    let mut paths: Vec<PathBuf> = dir
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("video")))
        .collect();
    paths.sort();
    for p in paths {
        let Ok(f) = File::open(&p) else { continue };
        let Some(cap) = query(&f) else { continue };
        let caps = if cap.capabilities & CAP_DEVICE_CAPS != 0 { cap.device_caps } else { cap.capabilities };
        let driver = cstr(&cap.driver);
        // With exclusive_caps=1 an idle loopback device advertises OUTPUT.
        if driver.contains("v4l2 loopback") && caps & CAP_VIDEO_OUTPUT != 0 {
            out.push((p, cstr(&cap.card)));
        }
    }
    out
}

pub(crate) fn status() -> CameraStatus {
    let devs = loopback_devices();
    match devs.first() {
        Some((p, card)) => CameraStatus {
            available: true,
            name: card.clone(),
            help: format!("Writing to {}", p.display()),
        },
        None => CameraStatus {
            available: false,
            name: "DuoSense Camera".into(),
            help: if std::path::Path::new("/sys/module/v4l2loopback").exists() {
                "v4l2loopback is loaded but no free output device was found. Another app may be using it, \
                 or it was loaded without exclusive_caps=1. Reload it:\n  sudo modprobe -r v4l2loopback\n  \
                 sudo modprobe v4l2loopback devices=1 exclusive_caps=1 card_label=\"DuoSense Camera\""
                    .into()
            } else {
                INSTALL_HELP.into()
            },
        },
    }
}

pub(crate) struct Loopback {
    file: File,
    buf: Vec<u8>,
    w: usize,
    h: usize,
}

impl Loopback {
    pub(crate) fn open(w: usize, h: usize, _fps: u32) -> Result<Loopback> {
        let Some((path, _)) = loopback_devices().into_iter().next() else {
            bail!("{}", status().help);
        };
        let file = OpenOptions::new()
            .write(true)
            .open(&path)
            .with_context(|| format!("cannot open {} (are you in the 'video' group?)", path.display()))?;
        let size = w * h * 3 / 2;
        // SAFETY: Format is plain data; we set the pix member of the union.
        let mut fmt: Format = unsafe { std::mem::zeroed() };
        fmt.type_ = BUF_TYPE_VIDEO_OUTPUT;
        fmt.fmt.pix = PixFormat {
            width: w as u32,
            height: h as u32,
            pixelformat: PIX_FMT_YUV420,
            field: FIELD_NONE,
            bytesperline: w as u32,
            sizeimage: size as u32,
            colorspace: COLORSPACE_SMPTE170M,
            priv_: 0,
            flags: 0,
            ycbcr_enc: 0,
            quantization: 0,
            xfer_func: 0,
        };
        let r = unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_S_FMT as _, &mut fmt) };
        if r != 0 {
            bail!("{}: cannot set the video format: {}", path.display(), std::io::Error::last_os_error());
        }
        tracing::info!("virtual camera: {} {w}x{h} I420", path.display());
        Ok(Loopback { file, buf: Vec::with_capacity(size), w, h })
    }
}

impl Backend for Loopback {
    fn write(&mut self, frame: &VideoFrame) -> Result<()> {
        if frame.width != self.w || frame.height != self.h {
            bail!("frame {}x{} does not match {}x{}", frame.width, frame.height, self.w, self.h);
        }
        self.buf.clear();
        self.buf.extend_from_slice(&frame.y);
        self.buf.extend_from_slice(&frame.u);
        self.buf.extend_from_slice(&frame.v);
        self.file.write_all(&self.buf)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ioctl_numbers_match_the_kernel_headers() {
        assert_eq!(std::mem::size_of::<Capability>(), 104);
        assert_eq!(VIDIOC_QUERYCAP, 0x8068_5600);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(VIDIOC_S_FMT, 0xc0d0_5605);
    }
}
