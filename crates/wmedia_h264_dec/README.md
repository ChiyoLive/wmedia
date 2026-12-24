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

Frames come in display order as `Frame<Yuv420p>`. The decoder returns a picture as soon as the stream guarantees that no later one precedes it, so streams without reordering have no delay. The pixels are those of the decoded picture without a copy. A frame that the application holds keeps its memory. `send` returns `Full` while frames wait to be received.

Decoding starts at an IDR picture, a recovery point, a packet with `random_access` set or an I picture. Earlier packets are skipped without an error. `reset` drops all pictures but keeps the parameter sets, for example to seek.

## Lost and damaged data

Losses do not stop the decoder. Missing macroblocks repeat the last picture. `Frame::damaged` is set on every frame that misses macroblocks or was predicted from such a frame, up to the next IDR picture or completed recovery point. The application decides whether to show these frames. Bit errors that happen to form a valid stream cannot be detected.

## Threads

Without a thread pool everything runs on the calling thread. With the `rayon` feature, set `threads` in `H264DecoderConfig` to `Threads::pool(pool)` to decode several pictures at once. By default there is one for each thread, up to 16. `threads.pictures` sets another number, and zero decodes on the calling thread. The frames are the same for every setting.

A picture waits until the rows that it refers to are ready. Meanwhile its thread takes other work, so sessions can share a small pool, and a caller inside that pool cannot block itself. The cost is latency: `receive` returns `NeedInput` while a picture is unfinished, so a frame can arrive up to `threads.pictures` packets later. Decode live streams with few pictures at once.

## Conformance

The decoder is compared with 204 streams of the [ITU-T H.264.1](https://www.itu.int/rec/T-REC-H.264.1) suite. All 101 streams within the supported features match in every sample. The other 103 are refused with the right reason. 77 of them are interlaced, 19 use another chroma format, 3 slice groups, 2 SP or SI slices and 2 more than 8 bits. Unpack each archive into its own folder and run:

```sh
cargo run --release --locked -p wmedia_h264_dec --features rayon --example conformance -- FOLDER
```

The arguments after the folder select streams by name, the number of threads and a seed. With a seed the program damages the streams at random and only checks that decoding goes on.

## Speed

Frames per second for 1080p streams on a Ryzen 7 3700X (8 cores) under Windows, the better of two runs. The reference is FFmpeg 9.1. FFmpeg used the same number of threads, and neither program wrote the frames.

| Stream | Bitrate at 60 fps | 1 thread | FFmpeg | 4 threads | FFmpeg | 8 threads | FFmpeg |
|---|---|---|---|---|---|---|---|
| NVENC, High | 12.6 Mbps | 108 | 160 | 273 | 373 | 396 | 530 |
| NVENC, High | 36.8 Mbps | 81 | 104 | 128 | 145 | 217 | 241 |
| wmedia, High | 7.8 Mbps | 151 | 236 | 308 | 437 | 520 | 696 |
| x264, Main with CAVLC | 8.4 Mbps | 150 | 274 | 318 | 499 | 550 | 829 |
| x264, High | 4.4 Mbps | 138 | 218 | 288 | 395 | 511 | 647 |
| x264, 5 references, weighted, temporal direct | 3.2 Mbps | 126 | 195 | 307 | 387 | 457 | 577 |

The decoder reaches 55% to 77% of FFmpeg's speed on one thread and 66% to 90% on eight. The output of both is identical for all six streams. Measure your own streams with the `decode` example, which takes a raw stream and a number of threads.

Release builds need thin LTO and one codegen unit in the application's own workspace to reach this speed.
