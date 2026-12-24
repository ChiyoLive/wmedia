# wmedia_h264_dec

A pure Rust H.264 decoder for progressive video with 8 bits per sample and 4:2:0 chroma. It covers the Baseline, Main and High profiles: I, P and B pictures, CAVLC and CABAC, the 8×8 transform, scaling lists, weighted prediction, PCM, several slices and long-term references. Prediction, transforms and deblocking use AVX2 on supported x86-64 processors and portable code elsewhere. On little-endian AArch64 the deblocking filter has NEON kernels.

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

Frames come in display order as `Frame<Yuv420p>`. The decoder returns a picture as soon as the stream guarantees that no later one precedes it, so streams without reordering have no delay. The pixels are those of the decoded picture without a copy. A frame that the application holds keeps its memory. `send` returns `Full` while frames wait to be received or all threads are busy.

Decoding starts at an IDR picture, a recovery point, a packet with `random_access` set or an I picture. Earlier packets are skipped without an error. `reset` drops all pictures but keeps the parameter sets, for example to seek.

## Lost and damaged data

Losses do not stop the decoder. Missing macroblocks repeat the last picture. `Frame::damaged` is set on every frame that misses macroblocks or was predicted from such a frame, up to the next IDR picture or completed recovery point. The application decides whether to show these frames. Bit errors that happen to form a valid stream cannot be detected.

## Threads

Without a thread pool everything runs on the calling thread. With the `rayon` feature, set `threads` in `H264DecoderConfig` to `Threads::pool(pool)` to decode several pictures at once. By default there is one for each thread, up to 16. `threads.pictures` sets another number, and zero decodes on the calling thread. The frames are the same for every setting.

With a pool no call blocks. `receive` returns `Pending` while threads work on the next frame. Then send more packets until `send` returns `Full`, and wait for progress with the waker of `set_waker` or with `H264Decoder::wait`. NVENC sessions work the same way. For a live stream wait at once, so that the frame does not have to wait for the next packet. After `finish`, receive until `End`.

```rust
use std::time::Duration;
use wmedia_core::{Decoder, Output, Packet, Video};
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

## Conformance

The decoder is compared with 204 streams of the [ITU-T H.264.1](https://www.itu.int/rec/T-REC-H.264.1) suite. All 101 streams within the supported features match in every sample. The other 103 are refused with the right reason. 77 of them are interlaced, 19 use another chroma format, 3 slice groups, 2 SP or SI slices and 2 more than 8 bits.

```sh
python3 crates/wmedia_bench/tools/common/streams.py sync --set conformance
python3 crates/wmedia_bench/tools/video/dec/decode.py check --set conformance
```

With `--damage SEED` the second command damages the streams at random and only checks that decoding goes on.

## Speed

Frames per second for 1080p streams on a Ryzen 7 3700X (8 cores) under Windows, the median of three runs. The reference is FFmpeg 9.1 with the same number of threads.

| Stream | Bitrate | 1 thread | FFmpeg | 8 threads | FFmpeg |
|---|---|---|---|---|---|
| Game, x264 | 9.6 Mbps | 119 | 178 | 640 | 876 |
| Game, x264 with CAVLC | 10.5 Mbps | 136 | 228 | 713 | 1055 |
| Game, NVENC | 13.3 Mbps | 101 | 152 | 480 | 664 |
| Game, NVENC | 39.8 Mbps | 68 | 92 | 319 | 376 |
| Game, wmedia | 7.6 Mbps | 136 | 216 | 710 | 949 |
| Animation at 30 fps, x264 | 1.2 Mbps | 164 | 282 | 788 | 1079 |

On average that is 64% of FFmpeg's speed on one thread and 74% on eight. The decoder needs 30% to 60% more CPU time and about a third less memory. The [notes](../wmedia_bench/research/video/dec/h264.md) have all points, and the [harness](../wmedia_bench/README.md#follow-the-decoders) repeats the measurement.

Release builds need thin LTO and one codegen unit in the application's own workspace to reach this speed.
