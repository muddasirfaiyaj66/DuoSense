//! The "Waiting for your phone" card shown while no phone is streaming.

use duosense_core::VideoFrame;
use std::sync::Arc;

static PNG: &[u8] = include_bytes!("../assets/placeholder.png");

pub(crate) fn frame(w: usize, h: usize) -> Arc<VideoFrame> {
    let f = decode().unwrap_or_else(|| VideoFrame::blank(1280, 720));
    Arc::new(f.letterboxed(w, h))
}

fn decode() -> Option<VideoFrame> {
    let mut dec = png::Decoder::new(PNG);
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let ch = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => return None,
    };
    Some(rgb_to_i420(&buf, info.width as usize, info.height as usize, ch))
}

/// BT.601 limited range, matching what H.264 decoders hand out.
pub(crate) fn rgb_to_i420(rgb: &[u8], w: usize, h: usize, ch: usize) -> VideoFrame {
    let mut f = VideoFrame::blank(w, h);
    let cw = w.div_ceil(2);
    for y in 0..h {
        for x in 0..w {
            let p = &rgb[(y * w + x) * ch..];
            let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
            f.y[y * w + x] = (16.0 + 0.257 * r + 0.504 * g + 0.098 * b).round().clamp(0.0, 255.0) as u8;
            if y % 2 == 0 && x % 2 == 0 {
                f.u[(y / 2) * cw + x / 2] = (128.0 - 0.148 * r - 0.291 * g + 0.439 * b).round().clamp(0.0, 255.0) as u8;
                f.v[(y / 2) * cw + x / 2] = (128.0 + 0.439 * r - 0.368 * g - 0.071 * b).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    f
}

#[cfg(test)]
mod tests {
    #[test]
    fn placeholder_decodes() {
        let f = super::frame(1280, 720);
        assert_eq!((f.width, f.height), (1280, 720));
        // The card is dark with bright text: mostly low luma, some high.
        assert!(f.y.iter().any(|&p| p > 200));
        assert!(f.y.iter().filter(|&&p| p < 40).count() > f.y.len() / 2);
    }
}
