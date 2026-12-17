//! Raw I420 video frames and the mirror/rotate transforms.

use serde::{Deserialize, Serialize};

/// A decoded frame in planar I420 (YUV 4:2:0), tightly packed (stride = width).
#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    /// Microseconds since the stream started (decode time on this machine).
    pub pts_us: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rotation {
    #[default]
    #[serde(rename = "0")]
    R0,
    #[serde(rename = "90")]
    R90,
    #[serde(rename = "180")]
    R180,
    #[serde(rename = "270")]
    R270,
}

impl Rotation {
    pub fn from_degrees(d: u16) -> Self {
        match d % 360 {
            90 => Self::R90,
            180 => Self::R180,
            270 => Self::R270,
            _ => Self::R0,
        }
    }
    pub fn degrees(self) -> u16 {
        match self {
            Self::R0 => 0,
            Self::R90 => 90,
            Self::R180 => 180,
            Self::R270 => 270,
        }
    }
    pub fn next(self) -> Self {
        Self::from_degrees(self.degrees() + 90)
    }
}

impl VideoFrame {
    pub fn chroma_dims(&self) -> (usize, usize) {
        (self.width.div_ceil(2), self.height.div_ceil(2))
    }

    /// Build from strided planes (as decoders hand them out).
    pub fn from_strided(
        width: usize,
        height: usize,
        (y, u, v): (&[u8], &[u8], &[u8]),
        (sy, su, sv): (usize, usize, usize),
        pts_us: u64,
    ) -> Self {
        let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
        let copy = |src: &[u8], stride: usize, w: usize, h: usize| {
            let mut out = Vec::with_capacity(w * h);
            for row in 0..h {
                out.extend_from_slice(&src[row * stride..row * stride + w]);
            }
            out
        };
        Self {
            width,
            height,
            y: copy(y, sy, width, height),
            u: copy(u, su, cw, ch),
            v: copy(v, sv, cw, ch),
            pts_us,
        }
    }

    /// Apply a horizontal mirror and then a clockwise rotation.
    pub fn transformed(&self, mirror: bool, rot: Rotation) -> VideoFrame {
        if !mirror && rot == Rotation::R0 {
            return self.clone();
        }
        let (cw, ch) = self.chroma_dims();
        let (y, w, h) = transform_plane(&self.y, self.width, self.height, mirror, rot);
        let (u, ..) = transform_plane(&self.u, cw, ch, mirror, rot);
        let (v, ..) = transform_plane(&self.v, cw, ch, mirror, rot);
        VideoFrame { width: w, height: h, y, u, v, pts_us: self.pts_us }
    }

    /// A mid-grey frame used when no phone is streaming.
    pub fn blank(width: usize, height: usize) -> Self {
        let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
        Self { width, height, y: vec![16; width * height], u: vec![128; cw * ch], v: vec![128; cw * ch], pts_us: 0 }
    }

    /// Interleave chroma into NV12 (Y plane followed by UV pairs).
    pub fn to_nv12(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.y.len() + self.u.len() * 2);
        out.extend_from_slice(&self.y);
        for (u, v) in self.u.iter().zip(self.v.iter()) {
            out.push(*u);
            out.push(*v);
        }
        out
    }

    /// Nearest-neighbour scale (keeps it cheap; used for output size matching).
    pub fn scaled(&self, w: usize, h: usize) -> VideoFrame {
        if w == self.width && h == self.height {
            return self.clone();
        }
        let (scw, sch) = self.chroma_dims();
        let (dcw, dch) = (w.div_ceil(2), h.div_ceil(2));
        let scale = |src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize| {
            let mut out = Vec::with_capacity(dw * dh);
            for dy in 0..dh {
                let sy = dy * sh / dh;
                let row = &src[sy * sw..sy * sw + sw];
                for dx in 0..dw {
                    out.push(row[dx * sw / dw]);
                }
            }
            out
        };
        VideoFrame {
            width: w,
            height: h,
            y: scale(&self.y, self.width, self.height, w, h),
            u: scale(&self.u, scw, sch, dcw, dch),
            v: scale(&self.v, scw, sch, dcw, dch),
            pts_us: self.pts_us,
        }
    }
}

impl VideoFrame {
    /// Scale (bilinear) to fit inside `ow` x `oh` keeping the aspect ratio,
    /// with black bars. Used for fixed-size virtual camera outputs.
    pub fn letterboxed(&self, ow: usize, oh: usize) -> VideoFrame {
        if self.width == ow && self.height == oh {
            return self.clone();
        }
        let scale = (ow as f64 / self.width as f64).min(oh as f64 / self.height as f64);
        let dw = (((self.width as f64 * scale) as usize) & !1).clamp(2, ow);
        let dh = (((self.height as f64 * scale) as usize) & !1).clamp(2, oh);
        let (x0, y0) = (((ow - dw) / 2) & !1, ((oh - dh) / 2) & !1);
        let mut out = VideoFrame::blank(ow, oh);
        let (scw, sch) = self.chroma_dims();
        let ocw = ow.div_ceil(2);
        resize_bilinear(&self.y, self.width, self.height, &mut out.y, ow, x0, y0, dw, dh);
        resize_bilinear(&self.u, scw, sch, &mut out.u, ocw, x0 / 2, y0 / 2, dw / 2, dh / 2);
        resize_bilinear(&self.v, scw, sch, &mut out.v, ocw, x0 / 2, y0 / 2, dw / 2, dh / 2);
        out.pts_us = self.pts_us;
        out
    }
}

/// Bilinear resize of `src` (sw x sh) into the `dw` x `dh` rectangle at
/// (`dx0`, `dy0`) of `dst` (row stride `dstride`). 16.16 fixed point.
#[allow(clippy::too_many_arguments)]
fn resize_bilinear(src: &[u8], sw: usize, sh: usize, dst: &mut [u8], dstride: usize, dx0: usize, dy0: usize, dw: usize, dh: usize) {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return;
    }
    let fx = ((sw as u64) << 16) / dw as u64;
    let fy = ((sh as u64) << 16) / dh as u64;
    for y in 0..dh {
        let sy = ((y as u64 * fy) + (fy >> 1)).saturating_sub(1 << 15);
        let y0 = ((sy >> 16) as usize).min(sh - 1);
        let y1 = (y0 + 1).min(sh - 1);
        let wy = (sy & 0xffff) as u32;
        let r0 = &src[y0 * sw..y0 * sw + sw];
        let r1 = &src[y1 * sw..y1 * sw + sw];
        let drow = &mut dst[(dy0 + y) * dstride + dx0..(dy0 + y) * dstride + dx0 + dw];
        for (x, d) in drow.iter_mut().enumerate() {
            let sx = ((x as u64 * fx) + (fx >> 1)).saturating_sub(1 << 15);
            let x0 = ((sx >> 16) as usize).min(sw - 1);
            let x1 = (x0 + 1).min(sw - 1);
            let wx = (sx & 0xffff) as u32;
            let top = r0[x0] as u32 * (65536 - wx) + r0[x1] as u32 * wx;
            let bot = r1[x0] as u32 * (65536 - wx) + r1[x1] as u32 * wx;
            let v = ((top as u64 >> 8) * (65536 - wy) as u64 + (bot as u64 >> 8) * wy as u64) >> 24;
            *d = v as u8;
        }
    }
}

fn transform_plane(src: &[u8], w: usize, h: usize, mirror: bool, rot: Rotation) -> (Vec<u8>, usize, usize) {
    let (nw, nh) = match rot {
        Rotation::R90 | Rotation::R270 => (h, w),
        _ => (w, h),
    };
    let mut dst = vec![0u8; w * h];
    for sy in 0..h {
        let row = &src[sy * w..sy * w + w];
        for (sx0, &px) in row.iter().enumerate() {
            let sx = if mirror { w - 1 - sx0 } else { sx0 };
            let (dx, dy) = match rot {
                Rotation::R0 => (sx, sy),
                Rotation::R90 => (h - 1 - sy, sx),
                Rotation::R180 => (w - 1 - sx, h - 1 - sy),
                Rotation::R270 => (sy, w - 1 - sx),
            };
            dst[dy * nw + dx] = px;
        }
    }
    (dst, nw, nh)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 3x2 plane:
    // 1 2 3
    // 4 5 6
    const P: [u8; 6] = [1, 2, 3, 4, 5, 6];

    #[test]
    fn rotations() {
        assert_eq!(transform_plane(&P, 3, 2, false, Rotation::R90), (vec![4, 1, 5, 2, 6, 3], 2, 3));
        assert_eq!(transform_plane(&P, 3, 2, false, Rotation::R180), (vec![6, 5, 4, 3, 2, 1], 3, 2));
        assert_eq!(transform_plane(&P, 3, 2, false, Rotation::R270), (vec![3, 6, 2, 5, 1, 4], 2, 3));
        assert_eq!(transform_plane(&P, 3, 2, true, Rotation::R0), (vec![3, 2, 1, 6, 5, 4], 3, 2));
    }

    #[test]
    fn frame_transform_and_nv12() {
        let f = VideoFrame::blank(4, 2);
        let r = f.transformed(true, Rotation::R90);
        assert_eq!((r.width, r.height), (2, 4));
        assert_eq!(r.u.len(), 2);
        assert_eq!(f.to_nv12().len(), 4 * 2 * 3 / 2);
        assert_eq!(f.scaled(8, 4).y.len(), 32);
    }

    #[test]
    fn letterbox_portrait_into_landscape() {
        let mut f = VideoFrame::blank(720, 1280);
        f.y.iter_mut().for_each(|p| *p = 200);
        let o = f.letterboxed(1280, 720);
        assert_eq!((o.width, o.height), (1280, 720));
        assert_eq!(o.y[360 * 1280 + 640], 200, "centre is picture");
        assert_eq!(o.y[360 * 1280 + 10], 16, "sides are black bars");
        assert_eq!(o.u.len(), 640 * 360);
        let same = VideoFrame::blank(1280, 720).letterboxed(1280, 720);
        assert_eq!(same.y.len(), 1280 * 720);
    }

    #[test]
    fn strided_copy() {
        let y = [1, 2, 9, 3, 4, 9];
        let u = [7, 9];
        let v = [8, 9];
        let f = VideoFrame::from_strided(2, 2, (&y, &u, &v), (3, 2, 2), 0);
        assert_eq!(f.y, vec![1, 2, 3, 4]);
        assert_eq!((f.u[0], f.v[0]), (7, 8));
    }
}
