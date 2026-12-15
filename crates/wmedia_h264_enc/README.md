# wmedia_h264_enc

A scalar, pure Rust, intra-only H.264 encoder for 8-bit progressive YUV420P. Each accepted frame immediately produces one Annex B access unit containing SPS, PPS and an IDR slice.

```rust
use wmedia_core::{Encoder, FramePool, Output, Session, TimeBase, Timestamp, Video, Yuv420p};
use wmedia_h264_enc::IntraEncoder;

let size = Video { width: 320.try_into().unwrap(), height: 180.try_into().unwrap() };
let interval = TimeBase::new(1, 30).unwrap();
let clock = TimeBase::new(1, 90_000).unwrap();
let mut encoder = IntraEncoder::new(size, interval, clock, 26).unwrap();
let mut pool = FramePool::<Yuv420p>::new(size, 1).unwrap();
let mut image = pool.try_acquire().unwrap();
for plane in 0..3 {
    image.plane_mut(plane).unwrap().0.fill(if plane == 0 { 16 } else { 128 });
}
let mut frame = image.freeze();
frame.pts = Some(Timestamp { ticks: 1, time_base: interval });
encoder.send(frame).unwrap();
let Output::Ready(packet) = encoder.receive().unwrap() else { panic!() };
assert_eq!(packet.timing.pts, Some(3_000));
assert!(packet.data.starts_with(&packet.stream.codec.init_data));
assert!(packet.flags.random_access);
encoder.finish().unwrap();
assert!(matches!(encoder.receive(), Ok(Output::End)));
```

## P0 constraints

- Even visible dimensions, with edge replication and SPS cropping to cover non-multiple-of-16 sizes. The constructor limits picture dimensions and nominal macroblock rate for level 4.2. Constant QP has no VBV or bitrate enforcement. A signalled level does not guarantee rate conformance.
- QP 0–51, Constrained Baseline, one slice, CAVLC, Intra4×4 vertical/horizontal/DC luma selection, chroma DC prediction, integer transforms and in-loop reconstruction. An oversized or unrepresentable block uses I_PCM. QP 0 is still lossy. Deblocking is disabled in the slice header.
- One output slot. Drain it before sending again or recover the frame from `SubmitError::Full`. PTS maps directly to the configured packet time base. Raw Annex B cannot preserve arbitrary application timestamps by itself.
- Picture buffers are reused. Output bitstreams still allocate. P-frames, rate control, live reconfiguration, SIMD and worker pools are future work.

To compare all three reconstructed planes against a separately installed FFmpeg executable, run the following command from the repository root.

```sh
cargo test --locked --release -p wmedia_h264_enc --test intra -- --include-ignored
```
