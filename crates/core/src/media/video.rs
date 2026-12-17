//! H.264 over RTP -> Annex-B access units -> openh264 -> I420 -> sinks.

use super::MediaCtx;
use crate::frame::VideoFrame;
use crate::preview;
use openh264::formats::YUVSource;
use std::sync::{atomic::Ordering::Relaxed, Arc, Weak};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use webrtc::media::io::sample_builder::SampleBuilder;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use webrtc::rtp::codecs::h264::H264Packet;
use webrtc::track::track_remote::TrackRemote;

const PREVIEW_INTERVAL: Duration = Duration::from_millis(66);

pub(crate) async fn run(track: Arc<TrackRemote>, pc: Weak<RTCPeerConnection>, ctx: Arc<MediaCtx>) {
    let ssrc = track.ssrc();
    let (tx, rx) = mpsc::unbounded_channel::<bytes::Bytes>();
    let (kf_tx, mut kf_rx) = mpsc::unbounded_channel::<()>();

    let dctx = ctx.clone();
    let decoder = std::thread::Builder::new()
        .name("duosense-h264".into())
        .spawn(move || decode_loop(rx, kf_tx, dctx))
        .expect("spawn decoder");

    // Ask for a key frame right away so decoding starts without waiting.
    let send_pli = |pc: &Weak<RTCPeerConnection>| {
        let pc = pc.clone();
        tokio::spawn(async move {
            if let Some(pc) = pc.upgrade() {
                let _ = pc
                    .write_rtcp(&[Box::new(PictureLossIndication { sender_ssrc: 0, media_ssrc: ssrc })])
                    .await;
            }
        });
    };
    send_pli(&pc);
    let mut last_pli = Instant::now();
    let mut last_seq: Option<u16> = None;

    // Reassembles frames, tolerating reordering and NACK retransmits.
    // Adds at most one frame of delay (it waits for the next frame's first packet).
    let mut builder = SampleBuilder::new(64, H264Packet::default(), 90_000)
        .with_max_time_delay(Duration::from_millis(150));

    loop {
        let pkt = match track.read_rtp().await {
            Ok((pkt, _)) => pkt,
            Err(e) => {
                tracing::debug!("video track ended: {e}");
                break;
            }
        };
        ctx.counters.video_bytes.fetch_add(pkt.payload.len() as u64 + 12, Relaxed);
        let seq = pkt.header.sequence_number;
        if let Some(prev) = last_seq {
            let gap = seq.wrapping_sub(prev);
            if gap > 1 && gap < 1000 {
                ctx.counters.lost.fetch_add((gap - 1) as u64, Relaxed);
            }
            if gap < 0x8000 {
                last_seq = Some(seq);
            }
        } else {
            last_seq = Some(seq);
        }
        builder.push(pkt);
        let mut want_kf = false;
        while let Some(sample) = builder.pop() {
            if sample.prev_dropped_packets > 0 {
                // A frame could not be completed: the decoder needs a key frame.
                want_kf = true;
            }
            if tx.send(sample.data).is_err() {
                break;
            }
        }
        while kf_rx.try_recv().is_ok() {
            want_kf = true;
        }
        if want_kf && last_pli.elapsed() > Duration::from_millis(300) {
            last_pli = Instant::now();
            send_pli(&pc);
        }
    }
    drop(tx);
    let _ = tokio::task::spawn_blocking(move || decoder.join()).await;
}

fn decode_loop(
    mut rx: mpsc::UnboundedReceiver<bytes::Bytes>,
    kf_tx: mpsc::UnboundedSender<()>,
    ctx: Arc<MediaCtx>,
) {
    let mut dec = match openh264::decoder::Decoder::new() {
        Ok(d) => d,
        Err(e) => {
            tracing::error!("cannot create H.264 decoder: {e}");
            return;
        }
    };
    let mut last_preview = Instant::now() - PREVIEW_INTERVAL;
    while let Some(au) = rx.blocking_recv() {
        let t0 = Instant::now();
        let frame = match dec.decode(&au) {
            Ok(Some(yuv)) => {
                let (w, h) = yuv.dimensions();
                VideoFrame::from_strided(
                    w,
                    h,
                    (yuv.y(), yuv.u(), yuv.v()),
                    yuv.strides(),
                    ctx.started.elapsed().as_micros() as u64,
                )
            }
            Ok(None) => continue,
            Err(e) => {
                tracing::debug!("decode error: {e}");
                let _ = kf_tx.send(());
                continue;
            }
        };
        let (mirror, rot) = ctx.settings.get();
        let frame = Arc::new(frame.transformed(mirror, rot));
        let c = &ctx.counters;
        c.decode_us.fetch_add(t0.elapsed().as_micros() as u64, Relaxed);
        c.frames.fetch_add(1, Relaxed);
        c.width.store(frame.width as u32, Relaxed);
        c.height.store(frame.height as u32, Relaxed);
        ctx.sinks.video(&frame);

        if last_preview.elapsed() >= PREVIEW_INTERVAL && ctx.preview.receiver_count() > 0 {
            last_preview = Instant::now();
            if let Some(jpeg) = preview::jpeg(&frame, 640) {
                let _ = ctx.preview.send(Some(Arc::new(jpeg)));
            }
        }
    }
}
