# wmedia_vpx_dec

Pure Rust decoders for VP8 and VP9 with 4:2:0 chroma. VP8 has 8 bits per sample, VP9 8 or 10. A second stream can add [transparency](#transparency), as in WebM. Prediction, inverse transforms and the loop filter use [portable vector kernels](../wmedia_dsp/README.md#vp8-and-vp9) for both bit depths. The decoder selects the existing AVX2, NEON or WebAssembly simd128 overrides when available. Operations such as 10-bit VP9 reconstruction use the shared `fearless_simd` base.

The features `vp8_dec` and `vp9_dec` compile one decoder each. Neither is on by default.

VP9 with 12 bits or another chroma format returns `Error::Vp9` with the name of the feature.

```rust
use wmedia_core::{Decoder, Output, Packet, Session, SubmitError, Video};
use wmedia_vpx_dec::{Error, Vp9Decoder};

/// Decode a whole track and count the frames.
fn count(packets: impl IntoIterator<Item = Packet<Video>>) -> Result<usize, Error> {
    let mut decoder = Vp9Decoder::default();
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

Packets are those of WebM and IVF, as the demuxers of [`wmedia_format`](../wmedia_format/README.md) return them. `Vp8Decoder` takes packets of the codec `Vp8`, and `Vp9Decoder` those of [`wmedia_vp9`](../wmedia_vp9/README.md), whose parsing and reference management it shares with the decoders on a GPU.

`Vp8Decoder` returns `Frame<Yuv420p>`. `Vp9Decoder` returns an `AnyFrame`, which is `Yuv420p` for 8 bits and `P010` for 10. Frames with 8 bits are the decoded pictures without a copy. A frame that the application holds keeps its memory. The size can change between frames.

Neither format reorders, so a frame comes out before the next packet is needed. A packet whose picture is not meant to be shown gives no frame.

Decoding starts at a keyframe. Earlier packets are skipped without an error. `reset` drops everything, for example to seek.

## Transparency

WebM stores the alpha as a second stream of the same format, whose luma is the alpha. The demuxer returns it as `Sample::alpha`, next to the packet with the colors. `AlphaDecoder` combines two decoders and returns frames with the layout `Yuva420p`. They share the memory of both decoders.

```rust
use wmedia_core::{AnyFrame, Bytes, Output, Packet, Video};
use wmedia_vpx_dec::{AlphaDecoder, Error, Vp9Decoder};

/// Decode a picture on the calling thread.
fn picture(
    decoder: &mut AlphaDecoder<Vp9Decoder>,
    packet: Packet<Video>,
    alpha: Option<&Bytes>,
) -> Result<Option<AnyFrame>, Error> {
    decoder.send(packet, alpha).expect("all earlier frames were received");
    match decoder.receive()? {
        Output::Ready(frame) => Ok(Some(frame)),
        _ => Ok(None),
    }
}
# let mut decoder = AlphaDecoder::new(Vp9Decoder::default(), Vp9Decoder::default());
# assert!(matches!(decoder.receive(), Ok(Output::NeedInput)));
```

- The colors are not multiplied with the alpha.
- A packet without alpha gives an opaque picture. If the alpha of a packet is lost, the picture is opaque as well and marked as damaged.
- Transparency with 10 bits returns `Error::AlphaDepth`.

## Lost and damaged data

Damage does not stop the decoder. `Frame::damaged` is set on every frame that misses data or depends on such a frame. In VP9 it stays set until the stream resets its probabilities, usually at the next keyframe. The application decides whether to show these frames. Neither format numbers its pictures or has checksums, so a missing packet and most wrong bits cannot be noticed. After a known loss, call `reset` and continue at a keyframe.

## Threads

Without a thread pool everything runs on the calling thread. With the `rayon` feature, set `threads` in the configuration to `Threads::pool(pool)`. Then a picture begins before the ones it refers to are done, and VP9 also reads the columns of tiles of one picture at the same time. The limits, `Pending`, `wait` and the waker work as in the [H.264 decoder](../wmedia_h264_dec/README.md#threads). The frames are the same for every setting. The two decoders of an `AlphaDecoder` can share a pool.

## Conformance

The decoders are compared with the test streams of libvpx. All 62 for VP8 match in every sample. For VP9, 304 of 314 do. The other ten are refused, nine for their chroma format and one for 12 bits. Damaged copies of all streams neither crash nor hang.

```sh
python3 crates/wmedia_bench/tools/common/streams.py sync --set conformance --codec vp8
python3 crates/wmedia_bench/tools/common/streams.py sync --set conformance --codec vp9
python3 crates/wmedia_bench/tools/bench.py video dec vp8 check --set conformance
python3 crates/wmedia_bench/tools/bench.py video dec vp9 check --set conformance
```

## Speed

For each stream and thread count the [speed target](../wmedia_bench/README.md#dual-speed-comparisons) is at least 90% of both libvpx and FFmpeg's built-in decoder on the same host. The notes on [VP8](../wmedia_bench/research/video/dec/vp8.md#speed) and [VP9](../wmedia_bench/research/video/dec/vp9.md#software) compare 1, 4 and 8 threads on x86-64 and Arm and keep the earlier Windows estimates. The speed streams are 8-bit. VP9 with 10 bits has correctness tests only.

## Source

The code follows RFC 6386, the VP9 bitstream specification and libvpx 1.17.0, from which it is ported in part. See [LICENSE-libvpx](LICENSE-libvpx).
