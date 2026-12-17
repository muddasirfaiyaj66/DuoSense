//! Windows backend: feed OBS Virtual Camera through its shared-memory queue.
//!
//! OBS Studio installs a DirectShow camera called "OBS Virtual Camera". Video
//! apps load that filter, and it reads NV12 frames from a named shared-memory
//! queue (`OBSVirtualCamVideo`) that a producer (normally OBS itself) writes.
//! DuoSense is that producer, so OBS only needs to be installed, not running.
//!
//! This is an independent implementation of the queue layout used by OBS's
//! `shared-memory-queue` (header + three frame slots, each slot a 64-bit
//! timestamp in a 32-byte frame header followed by the NV12 picture).

use crate::{Backend, CameraStatus};
use anyhow::{bail, Result};
use duosense_core::VideoFrame;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};

const QUEUE_NAME: &str = "OBSVirtualCamVideo";
const OBS_VCAM_CLSID: &str = r"SOFTWARE\Classes\CLSID\{A3FCE0F5-3493-419F-958A-ABA1250EC20B}\InprocServer32";
const FRAME_HEADER_SIZE: usize = 32;
const SLOTS: usize = 3;

const STATE_STARTING: u32 = 1;
const STATE_READY: u32 = 2;
const STATE_STOPPING: u32 = 3;
const TYPE_VIDEO: u32 = 0;

#[repr(C)]
struct QueueHeader {
    write_idx: u32,
    read_idx: u32,
    state: u32,
    offsets: [u32; SLOTS],
    typ: u32,
    cx: u32,
    cy: u32,
    interval: u64,
    reserved: [u32; 8],
}

const fn align32(n: usize) -> usize {
    (n + 31) & !31
}

/// Is OBS's virtual camera DirectShow filter registered?
pub(crate) fn status() -> CameraStatus {
    let available = registry_key_exists(OBS_VCAM_CLSID);
    CameraStatus {
        available,
        name: "OBS Virtual Camera".into(),
        help: "Needs OBS Studio (free). Click Install: DuoSense downloads it from the official source, checks its signature and installs it. Manual install: https://obsproject.com . Its installer adds the \"OBS Virtual Camera\" device that DuoSense feeds. OBS does not need to be open. If OBS is installed but the camera is missing, open OBS once and click Start Virtual Camera, then Stop.".into(),
    }
}

fn registry_key_exists(path: &str) -> bool {
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ};
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: valid NUL-terminated path, out-pointer to a local.
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide.as_ptr(), 0, KEY_READ, &mut key) };
    if rc == 0 {
        unsafe { RegCloseKey(key) };
        true
    } else {
        false
    }
}

pub(crate) struct ObsQueue {
    mapping: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    cx: usize,
    cy: usize,
    started: Instant,
}

// The raw pointers are only touched from the single writer thread.
unsafe impl Send for ObsQueue {}

impl ObsQueue {
    pub(crate) fn create(cx: usize, cy: usize, fps: u32) -> Result<Self> {
        if !status().available {
            bail!("OBS Virtual Camera is not installed. {}", status().help);
        }
        let frame_size = cx * cy * 3 / 2;
        let mut size = align32(std::mem::size_of::<QueueHeader>());
        let mut offsets = [0u32; SLOTS];
        for o in offsets.iter_mut() {
            *o = size as u32;
            size = align32(size + FRAME_HEADER_SIZE + frame_size);
        }

        let name: Vec<u16> = QUEUE_NAME.encode_utf16().chain(Some(0)).collect();
        // SAFETY: plain Win32 calls with valid arguments; failures are checked.
        let mapping = unsafe {
            CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, size as u32, name.as_ptr())
        };
        if mapping.is_null() {
            bail!("could not create the virtual camera queue (error {})", unsafe { GetLastError() });
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe { CloseHandle(mapping) };
            bail!("OBS Virtual Camera is already in use by another program (OBS itself or another DuoSense). Stop the virtual camera in OBS, or close the other DuoSense window.");
        }
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, 0) };
        if view.Value.is_null() {
            unsafe { CloseHandle(mapping) };
            bail!("could not map the virtual camera queue (error {})", unsafe { GetLastError() });
        }
        let header = QueueHeader {
            write_idx: 0,
            read_idx: 0,
            state: STATE_STARTING,
            offsets,
            typ: TYPE_VIDEO,
            cx: cx as u32,
            cy: cy as u32,
            interval: 10_000_000 / fps as u64, // 100 ns units
            reserved: [0; 8],
        };
        // SAFETY: the view is at least `size` bytes and suitably aligned (page).
        unsafe { std::ptr::write(view.Value as *mut QueueHeader, header) };
        tracing::info!("OBS Virtual Camera queue ready: {cx}x{cy} @ {fps} fps");
        Ok(Self { mapping, view, cx, cy, started: Instant::now() })
    }

    fn header(&self) -> *mut QueueHeader {
        self.view.Value as *mut QueueHeader
    }

    fn atomic(&self, field: *mut u32) -> &AtomicU32 {
        // SAFETY: field points into the live mapping; AtomicU32 has u32 layout.
        unsafe { &*(field as *const AtomicU32) }
    }
}

impl Backend for ObsQueue {
    fn write(&mut self, f: &VideoFrame) -> Result<()> {
        if f.width != self.cx || f.height != self.cy {
            bail!("frame {}x{} does not match queue {}x{}", f.width, f.height, self.cx, self.cy);
        }
        let h = self.header();
        // SAFETY: all pointers below stay inside the mapping created for cx*cy.
        unsafe {
            let write_idx = self.atomic(std::ptr::addr_of_mut!((*h).write_idx));
            let inc = write_idx.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
            let slot = (inc as usize) % SLOTS;
            let base = (self.view.Value as *mut u8).add((*h).offsets[slot] as usize);
            let ts = self.started.elapsed().as_nanos() as u64;
            std::ptr::write_unaligned(base as *mut u64, ts);
            let dst = base.add(FRAME_HEADER_SIZE);
            let ysz = self.cx * self.cy;
            std::ptr::copy_nonoverlapping(f.y.as_ptr(), dst, ysz);
            let uv = dst.add(ysz);
            for (i, (u, v)) in f.u.iter().zip(f.v.iter()).enumerate() {
                *uv.add(2 * i) = *u;
                *uv.add(2 * i + 1) = *v;
            }
            self.atomic(std::ptr::addr_of_mut!((*h).read_idx)).store(inc, Ordering::Release);
            self.atomic(std::ptr::addr_of_mut!((*h).state)).store(STATE_READY, Ordering::Release);
        }
        Ok(())
    }
}

impl Drop for ObsQueue {
    fn drop(&mut self) {
        // SAFETY: header is valid until unmapped below.
        unsafe {
            self.atomic(std::ptr::addr_of_mut!((*self.header()).state)).store(STATE_STOPPING, Ordering::Release);
            UnmapViewOfFile(self.view);
            CloseHandle(self.mapping);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn header_layout_matches_obs() {
        // write_idx, read_idx, state, offsets[3], type, cx, cy -> 36 bytes,
        // then u64 interval aligned to 40, then reserved[8] -> 80 bytes.
        assert_eq!(std::mem::size_of::<super::QueueHeader>(), 80);
        assert_eq!(std::mem::offset_of!(super::QueueHeader, interval), 40);
    }
}
