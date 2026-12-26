# wmedia_audio

Audio codecs. The first one is an AAC-LC encoder written in Rust. Resampling and AAC decoding are planned. Opus is in [wmedia_opus](../wmedia_opus/README.md). Device management and mixing belong to the application.

## Encode AAC-LC

```rust
use wmedia_audio::aac::AacEncoder;
use wmedia_core::{Audio, Encoder, Output, PcmBlock, Session};

let format = Audio {
    sample_rate: 48_000.try_into().unwrap(),
    channels: 2.try_into().unwrap(),
};
let mut encoder = AacEncoder::new(format, 128_000).unwrap();
let mut packets = Vec::new();
let mut input = vec![0f32; 48_000 * 2].into_iter();
loop {
    match encoder.receive().unwrap() {
        Output::Ready(packet) => packets.push(packet),
        Output::NeedInput => {
            // Interleaved left and right. Any block length works.
            let block: Vec<f32> = input.by_ref().take(960).collect();
            if block.is_empty() {
                encoder.finish().unwrap();
            } else {
                encoder.send(PcmBlock::from_interleaved(format, &block).unwrap()).unwrap();
            }
        }
        Output::End => break,
        Output::Pending => unreachable!("the encoder is synchronous"),
    }
}
assert_eq!(packets[0].timing.pts, Some(-1024));
assert_eq!(packets.len(), 48);
```

- **Formats.** 44.1 and 48 kHz, mono and stereo, 24 to 256 kbit/s per channel. Input is 32-bit float with full scale at ±1.0.
- **Output.** Raw access units of 1024 samples with a two-byte AudioSpecificConfig, as the muxers in `wmedia_format` expect. `encoder.stream()` describes them for a muxer. Add ADTS headers yourself where a transport needs them, as the [benchmark](../wmedia_bench/src/audio/enc/aac.rs) does.
- **Time.** A packet's position is that of the samples a decoder returns for it. The first packet therefore starts 1024 samples before the input, only once for each session. After `finish`, the last packet reaches up to 1023 samples beyond the input. Neither is marked in the packets. Give a muxer the position of the first input sample as `first_valid_sample`, and the position after the last one to `end_audio`. A recording that joins a running encoder passes the sample where it wants to begin and at least one packet that ends before it. Beyond those 1024 samples the encoder needs the next 1600, which adds 33 ms at 48 kHz.
- **Gaps.** Blocks must follow one another. A block with a position that does not match returns `Error::Discontinuity` and is handed back. Send silence, or drain and reset the session.
- **Bitrate.** The rate varies inside the decoder buffer that the standard defines. The average stays at the target or below it. Quiet passages use less and are not padded.

The encoder uses block switching, temporal noise shaping, mid/side stereo and a psychoacoustic model. Scalefactors come from a shortest-path search over measured bits and noise. It does not use perceptual noise substitution, intensity stereo or HE-AAC. Floating-point library functions differ between platforms, so streams are not guaranteed to be identical bit by bit across them.

See the [benchmark](../wmedia_bench/README.md#follow-the-aac-encoder) for speed and measured noise against other encoders.

## Third-party code

The tables, block switching, thresholds and noise shaping adapt parts of libxaac under Apache-2.0. The [module documentation](src/aac/mod.rs) lists the files. Keep [LICENSE-libxaac](LICENSE-libxaac) with source and binary distributions. A copyright license does not grant patent rights, see the [project README](../../README.md).
