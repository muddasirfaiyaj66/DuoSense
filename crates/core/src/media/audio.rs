//! Opus over RTP -> 48 kHz mono f32 -> sinks.

use super::{rms_db, MediaCtx, AUDIO_RATE};
use std::sync::{atomic::Ordering::Relaxed, Arc};
use webrtc::track::track_remote::TrackRemote;

pub(crate) async fn run(track: Arc<TrackRemote>, ctx: Arc<MediaCtx>) {
    let mut dec = match opus::Decoder::new(AUDIO_RATE, opus::Channels::Mono) {
        Ok(d) => d,
        Err(e) => {
            tracing::error!("cannot create Opus decoder: {e}");
            return;
        }
    };
    // 120 ms is the largest Opus frame.
    let mut pcm = vec![0f32; (AUDIO_RATE as usize / 1000) * 120];
    let mut last_seq: Option<u16> = None;
    loop {
        let pkt = match track.read_rtp().await {
            Ok((p, _)) => p,
            Err(e) => {
                tracing::debug!("audio track ended: {e}");
                break;
            }
        };
        let seq = pkt.header.sequence_number;
        if let Some(prev) = last_seq {
            let gap = seq.wrapping_sub(prev);
            if gap == 0 || gap > 0x8000 {
                continue; // duplicate or late packet: drop it
            }
            // Conceal up to 3 lost packets so the output keeps its timing.
            for _ in 1..gap.min(4) {
                ctx.counters.lost.fetch_add(1, Relaxed);
                if let Ok(n) = dec.decode_float(&[], &mut pcm[..960], false) {
                    ctx.sinks.audio(&pcm[..n]);
                }
            }
        }
        last_seq = Some(seq);
        ctx.counters.audio_bytes.fetch_add(pkt.payload.len() as u64 + 12, Relaxed);
        ctx.counters.audio_packets.fetch_add(1, Relaxed);
        if pkt.payload.is_empty() {
            continue;
        }
        match dec.decode_float(&pkt.payload, &mut pcm, false) {
            Ok(n) => {
                let out = &pcm[..n];
                ctx.counters.level_db.store(rms_db(out).to_bits(), Relaxed);
                ctx.sinks.audio(out);
            }
            Err(e) => tracing::debug!("opus decode error: {e}"),
        }
    }
}
