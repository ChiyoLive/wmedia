//! Single-threaded allocation accounting for one warm and one measured pass.
mod cif;
use allocation_counter::{AllocationInfo, measure};
use clap::Parser;
use std::{hint::black_box, path::PathBuf};
use wmedia_core::{Encoder, FramePool, Output, TimeBase};
use wmedia_h264_enc::{H264Config, H264Encoder, RateControl};

/// Count the allocations of the encoder
#[derive(Parser)]
struct Args {
    /// 300 frames of packed 352x288 I420
    input: PathBuf,
}

fn count<T>(stats: &mut AllocationInfo, f: impl FnOnce() -> T) -> T {
    let mut result = None;
    *stats += measure(|| result = Some(f()));
    result.unwrap()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = cif::read(Args::parse().input)?;
    let tb = TimeBase::new(1, cif::FPS as u32).unwrap();
    println!("mode,phase,allocations,bytes_requested,net_bytes");
    for (name, mode) in [
        ("cqp30", RateControl::Cqp(30)),
        (
            "cbr",
            RateControl::Cbr {
                bitrate: 750_000,
                vbv_size: 1_500_000,
            },
        ),
    ] {
        let mut encoder = H264Encoder::new(
            H264Config {
                keyframe_interval: Some(60),
                ..H264Config::basic(mode)
            },
            cif::size(),
            tb,
            tb,
        )?;
        let mut pool = FramePool::new(cif::size(), 1).unwrap();
        for pass in 0..2 {
            let mut input = AllocationInfo::default();
            let mut send = AllocationInfo::default();
            let mut receive = AllocationInfo::default();
            let mut first = AllocationInfo::default();
            let mut next = AllocationInfo::default();
            let total = measure(|| {
                for (i, src) in source
                    .as_chunks::<{ cif::FRAME_BYTES }>()
                    .0
                    .iter()
                    .enumerate()
                {
                    let frame = count(&mut input, || {
                        let frame = cif::frame(&mut pool, src, (pass * cif::FRAMES + i) as i64);
                        let clone = black_box(frame.clone());
                        assert_eq!(
                            clone.view().plane(0).unwrap().data.as_ptr(),
                            frame.view().plane(0).unwrap().data.as_ptr()
                        );
                        frame
                    });
                    count(&mut send, || encoder.send(frame).unwrap());
                    let Output::Ready(packet) = count(&mut receive, || encoder.receive().unwrap())
                    else {
                        panic!("expected immediate packet");
                    };
                    let clone = count(&mut first, || black_box(packet.clone()));
                    let other = count(&mut next, || black_box(packet.clone()));
                    assert_eq!(clone.data.as_ptr(), packet.data.as_ptr());
                    assert_eq!(other.data.as_ptr(), packet.data.as_ptr());
                }
            });
            if pass == 1 {
                for (phase, info) in [
                    ("input", input),
                    ("send", send),
                    ("receive", receive),
                    ("first_clone", first),
                    ("next_clone", next),
                    ("full_loop", total),
                ] {
                    println!(
                        "{name},{phase},{},{},{}",
                        info.count_total, info.bytes_total, info.bytes_current
                    );
                }
                assert_eq!(input.count_total, 0);
                assert_eq!(receive.count_total, 0);
                assert_eq!(next.count_total, 0);
                if matches!(mode, RateControl::Cqp(_)) {
                    // Output storage, possible escape growth and shared metadata.
                    assert!(total.count_total <= 3 * cif::FRAMES as u64);
                    assert_eq!((total.count_current, total.bytes_current), (0, 0));
                }
            }
        }
    }
    Ok(())
}
