# wmedia_h264_dec

A pure Rust H.264 decoder for progressive video with 8 bits per sample and 4:2:0 chroma. It covers the Baseline, Main and High profiles: I, P and B pictures, CAVLC and CABAC, the 8×8 transform, scaling lists, weighted prediction, PCM, several slices and long-term references. Prediction, transforms and deblocking use AVX2 on supported x86-64 processors. Little-endian AArch64 has NEON prediction and deblocking kernels. The [portable block kernels](../wmedia_dsp/src/h264/portable/blocks.rs) use `fearless_simd` and share the encoder’s prediction filters and transform arithmetic.

The decoder supplies scaling lists and quantization parameters to the [shared DC transforms](../wmedia_dsp/README.md#h264-coefficient-arithmetic). Luma DC reconstruction rounds the final shift. Chroma DC reconstruction truncates toward negative infinity. Both paths preserve 32-bit wraparound when scaling damaged levels.

Interlaced video, more than 8 bits, other chroma formats, slice groups, slices in arbitrary order, data partitions and SP and SI slices return `Error::Unsupported` with the name of the feature.

```rust
use wmedia_core::{Decoder, Output, Packet, Session, SubmitError, Video};
use wmedia_h264_dec::{Error, H264Decoder};

/// Decode a whole track and count the frames.
fn count(packets: impl IntoIterator<Item = Packet<Video>>) -> Result<usize, Error> {
    let mut decoder = H264Decoder::default();
    let mut frames = 0;
    for packet in packets {
        match decoder.send(packet) {
            Ok(()) => {}
            Err(SubmitError::Failed(_, error)) => return Err(error),
            Err(_) => unreachable!("every frame is received before the next packet"),
        }
        while let Output::Ready(frame) = decoder.receive()? {
            // `frame` has the planes, the timestamp and the colour description.
            frames += usize::from(!frame.damaged);
        }
    }
    decoder.finish()?;
    while let Output::Ready(frame) = decoder.receive()? {
        frames += usize::from(!frame.damaged);
    }
    Ok(frames)
}
# assert_eq!(count([]), Ok(0));
```

## Input and output

Each packet holds one access unit, either as Annex B or length-prefixed with an `avcC` record in the stream description. `wmedia_h264::AccessUnits` splits a raw stream into such packets. Parameter sets may come from the description or from the packets, and the picture size can change at any keyframe.

Frames come in display order as `Frame<Yuv420p>`. A stream that signals zero reordering needs no reordering delay. When the stream leaves this unspecified, the decoder can have to wait for the full buffer allowed by its level even if it contains no B pictures. The [measurements](../wmedia_bench/research/video/dec/h264.md) include this delay.

The pixels are those of the decoded picture without a copy. A frame that the application holds keeps its memory. `send` returns `Full` when the number of pictures in progress reaches the configured limit or too many frames wait to be received.

Decoding starts at an IDR picture, a recovery point, a packet with `random_access` set or an I picture. Earlier packets are skipped without an error. `reset` drops all pictures but keeps the parameter sets, for example to seek.

## Lost and damaged data

Losses do not stop the decoder. Missing macroblocks repeat the last picture. `Frame::damaged` is set on every frame that misses macroblocks or was predicted from such a frame, up to the next IDR picture or completed recovery point. The application decides whether to show these frames. Bit errors that happen to form a valid stream cannot be detected.

## Threads

Without a thread pool everything runs on the calling thread. With the `rayon` feature, set `threads` in `H264DecoderConfig` to `Threads::pool(pool)` to decode several pictures at once. By default the decoder can schedule one picture per worker plus one extra picture per four workers, up to 16 pictures. A pool of eight workers can have ten pictures in progress. The extra work keeps workers busy when a picture needs data from a reference. With input queued as quickly as possible this can increase memory use and the number of packets accepted before a frame comes out. Set `threads.pictures` to an explicit limit to control buffering, or to zero to decode on the calling thread. The frames are the same for every setting.

With a pool no call blocks. `receive` returns `Pending` while threads work on the next frame. Then send more packets until `send` returns `Full`, and wait for progress with the waker of `set_waker` or with `wait`. Decoders and encoders on a GPU work the same way. For a live stream wait at once, so that the frame does not have to wait for the next packet. After `finish`, receive until `End`.

```rust
use std::time::Duration;
use wmedia_core::{Decoder, Output, Packet, Session, Video};
use wmedia_h264_dec::{Error, H264Decoder};

/// Decode a packet of a live stream and show its frames as soon as possible.
fn show(decoder: &mut H264Decoder, packet: Packet<Video>) -> Result<(), Error> {
    decoder.send(packet).expect("all earlier frames were received");
    loop {
        match decoder.receive()? {
            Output::Ready(frame) => println!("{:?}", frame.pts),
            Output::Pending => _ = decoder.wait(Duration::from_secs(1)),
            Output::NeedInput | Output::End => return Ok(()),
        }
    }
}
```

A picture waits until the rows that it refers to are ready. Meanwhile its thread takes other work, so sessions can share a small pool. A thread of that pool may call the decoder too, but has to use `wait` instead of a waker, because it helps with the work.

Each picture keeps two rows of macroblock syntax. The decoder saves the last unfiltered scanline of each component for intra prediction and deblocks the row immediately. Other pictures can then read all but the four luma and two chroma lines that the next deblocking pass may still change. Motion and samples needed by other pictures stay with the reference.

## Conformance

The decoder is compared with 204 streams of the [ITU-T H.264.1](https://www.itu.int/rec/T-REC-H.264.1) suite. All 101 streams within the supported features match in every sample. The other 103 are refused with the right reason. 77 of them are interlaced, 19 use another chroma format, 3 slice groups, 2 SP or SI slices and 2 more than 8 bits.

```sh
python3 crates/wmedia_bench/tools/common/streams.py sync --set conformance
python3 crates/wmedia_bench/tools/bench.py video dec h264 check --set conformance
```

With `--damage SEED` the second command damages the streams at random and only checks that decoding goes on.

## Speed

### GCP software measurements

On five locked 1080p streams, all 30 combinations of stream, CPU and thread count reached 90% of FFmpeg 7.1.1. Each cell shows the geometric mean speed relative to FFmpeg on the same Linux machine before and after the row, prediction, filtering and CABAC changes. We used the median of three alternating rounds per point on 2026-12-26.

| CPU | 1 thread | 4 threads | 8 threads |
|---|---:|---:|---:|
| AMD EPYC 7B13, 4 cores with SMT | 72.2% → 94.1% | 78.9% → 105.5% | 69.9% → 98.0% |
| Google Axion, 8 Neoverse V2 cores | 82.7% → 108.9% | 90.5% → 125.1% | 94.2% → 134.8% |

The slowest relative result was 92.33% on EPYC with one thread. The [research notes](../wmedia_bench/research/video/dec/h264.md#software-on-gcp) give the individual results, CPU time, buffering costs and checks on other streams. The five speed streams all use CABAC.

### Apple Silicon

On Apple M1 under macOS, all 15 combinations of the same streams and thread counts reached 90% of native FFmpeg 7.1.1. Geometric mean speed was 96.4% with one thread, 112.2% with four and 103.1% with eight. The lowest result was 92.24% on `bunny-60` with one thread. See the [M1 measurements](../wmedia_bench/research/video/dec/h264.md#software-on-apple-m1) for the timing procedure, CPU time and live latency.

### Earlier Windows measurements

These measurements predate the row and motion changes. Each entry is the median fps of three runs of a 1080p stream on a Ryzen 7 3700X (8 cores) under Windows. The reference was FFmpeg 9.1 with the same number of threads.

| Stream | Bitrate | 1 thread | FFmpeg | 8 threads | FFmpeg |
|---|---|---|---|---|---|
| Animation at 60 fps | 7.3 Mbps | 127 | 205 | 494 | 681 |
| Camera at 30 fps | 10.6 Mbps | 79 | 119 | 367 | 557 |
| Camera at 30 fps | 42.3 Mbps | 42 | 55 | 223 | 283 |
| Shooter at 30 fps | 5.0 Mbps | 112 | 200 | 529 | 906 |
| Building game at 60 fps | 11.8 Mbps | 103 | 157 | 454 | 598 |

In this earlier run the decoder averaged 65% of FFmpeg's speed on one thread and 70% on eight. It needed 25% to 85% more CPU time and about a third less memory.

The [benchmark harness](../wmedia_bench/README.md#follow-the-decoders) documents the procedure. For comparable release builds use thin LTO and one codegen unit in the application's own workspace.
