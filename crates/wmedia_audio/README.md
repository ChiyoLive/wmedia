# wmedia_audio

AAC written in Rust: an encoder for AAC-LC, and a decoder for AAC-LC and optionally HE-AAC with up to eight channels. It also mixes surround sound to stereo. Resampling is planned. Opus is in [wmedia_opus](../wmedia_opus/README.md). Device management and mixing belong to the application.

The encoder and decoder share a [DCT-IV plan](../wmedia_dsp/README.md#dct-iv-rotations) using `fearless_simd` for rotations and FFT butterflies. Single transforms keep the handwritten AVX2 rotations on supported x86-64 CPUs. [Audio kernels](../wmedia_dsp/README.md#audio-kernels) handle windowing, overlap-add, gain, stereo, spectral quantization and prediction products. The decoder and encoder keep their own history and bitstream decisions. Stereo downmix uses only the shared sample operations when no codec is enabled.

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

The AAC filter banks share the reusable [DCT-IV plan](../wmedia_dsp/README.md#dct-iv-rotations) with other audio transforms. SBR and PS remain behind `he_aac_dec`. The decoder manages filter memory, windows, envelopes and delay. [HE-AAC kernels](../wmedia_dsp/src/he_aac/mod.rs) process QMF slots and independent frequency bands only when both decoder features are active.

## Decode AAC

The feature `aac_enc` compiles the encoder and `aac_dec` the decoder for AAC-LC. Neither is on by default. Add `he_aac_dec` to `aac_dec` to compile SBR and parametric stereo for HE-AAC v1 and v2. It has no effect alone. The names are the same on `wmedia_audio` and the `wmedia` facade. The encoder always produces AAC-LC.

Without `he_aac_dec`, the first packet whose AudioSpecificConfig announces HE-AAC returns `Error::Unsupported`. For streams described as AAC-LC the decoder skips fill elements and plays the LC core at its own sample rate and channel count. Stream descriptions remain readable with [wmedia_aac](../wmedia_aac/README.md).

For [file playback](../wmedia_audio_file/README.md), `AacDecoder::extension_delay()` reports the additional SBR delay in actual output samples. `finish_with_tail()` drains that delay so the file layer can compensate it. Ordinary `Session::finish()` keeps the existing access-unit count. Use one finishing method per session.

Cargo combines features requested by dependencies. `--all-features` also enables HE-AAC. Check the application build with `cargo tree -e features -i wmedia_audio`. Review the [patent notice](../../README.md#license-and-intellectual-property) before distribution.

```rust
use wmedia_aac::AudioSpecificConfig;
use wmedia_audio::{aac::{AacDecoder, Error}, downmix_to_stereo};
use wmedia_core::{Audio, Decoder, Output, Packet, PcmBlock, Session, SubmitError};

/// Decode packets of one stream to stereo.
fn decode(packets: Vec<Packet<Audio>>) -> Result<Vec<PcmBlock>, Error> {
    let mut decoder = AacDecoder::new();
    let mut sound = Vec::new();
    for packet in packets {
        let config = AudioSpecificConfig::read(&packet.stream.codec.init_data)
            .map_err(Error::Description)?;
        match decoder.send(packet) {
            // Leave damaged packets out and continue.
            Err(SubmitError::Failed(_, Error::Damaged)) => continue,
            Err(SubmitError::Failed(_, e)) => return Err(e),
            result => assert!(result.is_ok(), "each block is taken at once"),
        }
        while let Output::Ready(block) = decoder.receive()? {
            sound.push(downmix_to_stereo(&block, &config.speakers()).unwrap_or(block));
        }
    }
    Ok(sound)
}
```

- **Streams.** AAC-LC from 7.35 to 96 kHz and HE-AAC with an output of up to 96 kHz, mono to 7.1, also with a program config element. HE-AAC v1 adds the high frequencies (SBR), and v2 also makes stereo out of one channel (parametric stereo). Packets are raw access units with an AudioSpecificConfig in the stream description, as in MP4. Remove ADTS headers first.
- **Not supported.** AAC Main, SSR, LTP, the low delay and error resilient types, xHE-AAC, height speakers and frames of 960 samples. The first packet returns `Error::Unsupported`, or `Error::Description` if the description already cannot be read.
- **Output.** One block of 1024 samples for each packet, or 2048 with SBR, with the position of the packet. Channels have the order of WAV files. `AudioSpecificConfig::speakers` tells which ones are present.
- **Start and end.** The decoder does not remove samples that only prepare it, or those beyond the end. The container knows how many there are. SBR delays the sound by another 962 samples of its output rate, and the blocks do not account for that either.
- **HE-AAC without an announcement (with `he_aac_dec`).** Some streams describe only AAC-LC and have the extension in the packets. The blocks then have twice the sample rate, and stereo for v2, from the first packet with the data. Read the format from `PcmBlock::media`. This works for a core rate of up to 24 kHz. Above that the extension must be announced, or only the AAC-LC part plays.
- **Reset.** A decoder can reuse its transform tables, windows and scratch buffers across streams. Reset clears pending output, timestamps, overlap and all other stream state.
- **Damaged packets.** `send` hands them back with `Error::Damaged`, and the next one can follow. The gap is not filled. AAC has no checksum by itself, so some damage goes unnoticed.
- **Perceptual noise substitution.** Raw sessions keep a continuous noise generator. For timestamped file packets, `AacDecoder::with_noise_origin(ticks)` derives the noise in each access unit from its core sample position relative to the presentation start. Seeking with the usual filter bank preroll reproduces the samples. Moving both the origin and the packets by the same edit leaves the sound unchanged.
- **Accuracy.** The decoder uses floating point and stays within the limits of the ISO conformance streams. Parametric stereo is the baseline version, which ignores phase differences.

See the [benchmark](../wmedia_bench/README.md#follow-the-aac-decoder) for the speed next to FFmpeg.

## Mix surround sound to stereo

`downmix_to_stereo` takes a block and its speakers. The center and the surround channels are added 3 dB quieter, as in ITU-R BS.775, and the low-frequency channel is left out. **The level is not reduced**, so that dialogue stays as loud as in the original. If all channels of a 5.1 block are loud, samples can reach 2.4 times full scale. Turn them down or use a limiter before you convert to integers.

## Third-party code

The tables, block switching, thresholds and noise shaping of the encoder and the SBR and parametric stereo tools of the decoder adapt parts of libxaac under Apache-2.0. The [module documentation](src/aac/mod.rs) lists the files. Keep [LICENSE-libxaac](LICENSE-libxaac) with source and binary distributions. A copyright license does not grant patent rights, see the [project README](../../README.md).
