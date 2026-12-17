//! Small JPEG previews for the desktop UI.

use crate::frame::VideoFrame;

/// Downscale (nearest) to at most `max_w` wide and JPEG-encode.
pub fn jpeg(f: &VideoFrame, max_w: usize) -> Option<Vec<u8>> {
    if f.width == 0 || f.height == 0 {
        return None;
    }
    let step = f.width.div_ceil(max_w).max(1);
    let (w, h) = (f.width / step, f.height / step);
    let cw = f.width.div_ceil(2);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for dy in 0..h {
        let sy = dy * step;
        for dx in 0..w {
            let sx = dx * step;
            let y = f.y[sy * f.width + sx] as f32 - 16.0;
            let ci = (sy / 2) * cw + sx / 2;
            let u = f.u[ci] as f32 - 128.0;
            let v = f.v[ci] as f32 - 128.0;
            let c = 1.164 * y;
            rgb.push((c + 1.596 * v).clamp(0.0, 255.0) as u8);
            rgb.push((c - 0.392 * u - 0.813 * v).clamp(0.0, 255.0) as u8);
            rgb.push((c + 2.017 * u).clamp(0.0, 255.0) as u8);
        }
    }
    let mut out = Vec::new();
    let enc = jpeg_encoder::Encoder::new(&mut out, 70);
    enc.encode(&rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn encodes() {
        let f = crate::frame::VideoFrame::blank(1280, 720);
        let j = super::jpeg(&f, 640).unwrap();
        assert_eq!(&j[..2], &[0xFF, 0xD8]);
    }
}
