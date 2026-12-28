# wmedia_opus

Opus packets and synchronous encoder and decoder sessions for [wmedia_core](../wmedia_core/README.md). The codec is maintained here in safe Rust. It has no platform code, C library, worker thread or file I/O.

The feature `opus_enc` compiles the encoder and `opus_dec` the decoder. Each uses the [audio kernels](../wmedia_dsp/README.md#audio-kernels) in `wmedia_dsp` for sample conversion, SILK prediction, CELT pitch and band processing, and transforms. Neither is on by default. Without them you still get stream descriptions, packet inspection and reframing without pulling in `wmedia_dsp` or `fearless_simd`.

Callers use `wmedia_dsp::opus::pitch_xcorr` without selecting an instruction set. The kernel uses the same `fearless_simd` algorithm with and without hardware vectors. It computes the final one to three lags directly.

The encoder estimates stereo width from [channel energies and cross products](../wmedia_dsp/src/opus/portable/pcm.rs) in groups of four frames. It keeps the smoothing state and channel decisions in the session. A partial final group does not affect this estimate.

At complexity 7 and above, the encoder uses [portable analysis kernels](../wmedia_dsp/src/opus/portable/analysis.rs) for downmixing, windowing, cepstral projections and the neural network's matrix products. The encoder owns the analysis history, model weights, activation functions and decisions. Downmixing clips the sum of the two channels before averaging them.

## A voice call

```rust
use wmedia_core::{Audio, Decoder, Encoder, Output, PcmBlock, Session};
use wmedia_opus::{Fec, OpusDecoder, OpusEncoder, OpusEncoderConfig};

let format = Audio {
    sample_rate: 48_000.try_into()?,
    channels: 1.try_into()?,
};
let mut config = OpusEncoderConfig::voice(24_000);
config.fec = Fec::On;
config.packet_loss_percent = 10;
config.dtx = true;
config.max_packet_bytes = Some(1_200);
let mut encoder = OpusEncoder::with_config(format, config)?;
let mut decoder = OpusDecoder::new(format)?;
assert_eq!(encoder.lookahead(), 312);

// Two 10 ms capture blocks supply a 20 ms packet.
for _ in 0..2 {
    let block = PcmBlock::from_interleaved(format, &[0.; 480]).unwrap();
    encoder.send(block).unwrap();
}
let Output::Ready(packet) = encoder.receive()? else { panic!() };
assert_eq!(packet.timing.pts, Some(-312));
assert_eq!(packet.timing.duration, Some(960));
decoder.send(packet).unwrap();
let Output::Ready(block) = decoder.receive()? else { panic!() };
assert_eq!(block.frames(), 960);
assert_eq!(decoder.final_range(), encoder.final_range());

// Apply feedback without resetting the clock or the prediction history.
encoder.set_bitrate(32_000)?;
encoder.set_packet_loss_percent(5)?;
encoder.finish()?;
while let Output::Ready(packet) = encoder.receive()? {
    decoder.send(packet).unwrap();
    while let Output::Ready(_block) = decoder.receive()? {}
}
decoder.finish()?;
assert!(matches!(decoder.receive()?, Output::End));
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Choose an encoder

| Constructor | Bitrate in bit/s | Modes | Delay at 48 kHz |
|---|---:|---|---:|
| `OpusEncoder::new(format, bitrate)` | 64,000–510,000 | CELT, 20 ms | 120 samples |
| `OpusEncoderConfig::low_delay(bitrate)` | 6,000–510,000 | CELT | 120 samples |
| `OpusEncoderConfig::voice(bitrate)` | 6,000–510,000 | SILK, Hybrid or CELT, speech hint | 312 samples |
| `OpusEncoderConfig::audio(bitrate)` | 6,000–510,000 | SILK, Hybrid or CELT, automatic signal detection | 312 samples |

Pass a configuration to `OpusEncoder::with_config`. These are total rates across channels. A packet needs a budget of at least three bytes, so 2.5 ms needs at least 9,600 bit/s. Use mono or stereo at 48 kHz and resample other inputs first. Nominal full scale is ±1.0. Samples are limited to ±8.0 and NaN becomes silence.

- Choose 2.5, 5, 10, 20, 40, 60, 80, 100 or 120 ms per packet. The shortest two durations use CELT. Long packets can contain several frames. The RTP timestamp increment is `frame_duration.samples()` per channel.
- All presets start at 20 ms with constrained VBR and complexity 10. Lower complexity trades coding efficiency for CPU time. `BitrateMode::Variable` allows larger fluctuations. Constrained VBR bounds short-term CELT fluctuations. Low-delay sessions can reuse up to two frame budgets saved during digital silence on the next attack. `Constant` rounds the target to a whole number of bytes and pads packets. DTX can still produce short packets.
- The payload limit takes priority over the target rate. Subtract transport, extension and security overhead before setting `max_packet_bytes`. Allow at least four bytes per 20 ms or shorter frame. A very small budget can lead to concealed audio.
- Use `reconfigure` to change settings atomically for the next packet. An invalid update leaves the previous configuration in force. Change packet duration only with no buffered input. The application determines the delay and stays fixed. `reset` starts a new timeline at the current settings.
- Submit contiguous blocks of any length. A timestamp gap returns the block with `Error::Discontinuity`. Send silence to fill the gap or drain and reset. Drain after each submission. On `SubmitError::Full` the caller keeps the input and can retry after receiving output. The encoder keeps one partial frame and a cursor into the last accepted block.
- Packet positions include the delay in `encoder.lookahead()` and `OpusHead::pre_skip`. The first PTS is that many samples before the input. After `finish` drain to `End`. The last packet extends less than one packet beyond the input. A file writer needs the source length to trim the tail.

## RTP and loss

For [RTP](https://www.rfc-editor.org/rfc/rfc7587.html) send the bytes of one packet as the payload. The application owns negotiation, sequence numbers, timestamps, reordering and playout. Use a 48 kHz clock for every coded bandwidth. When there is no container header, `OpusHead::new(2)` describes a stream that can carry either channel count. For mono-only negotiation choose mono coding. When a receiver must mix stereo output down to mono, `decoder.set_phase_inversion(false)` can prevent cancellation in intensity stereo bands. A mono decoder already disables phase inversion.

The encoder starts with FEC and DTX off. Set `fec` and report a realistic `packet_loss_percent` to request in-band redundancy. Actual copies depend on the rate, mode and voice activity. `Fec::VoiceOnly` lets music remain in CELT. `OpusPacket::has_fec` reports the signal in the first compressed frame. It cannot promise coverage for all channels and subframes. With discontinuous transmission, keep polling for refresh packets and keep the RTP clock advancing over suppressed packets. A long packet can contain both empty and coded frames. Even if `encoder.in_dtx()` is true, check that `view.frames().all(|f| f.is_empty())` before suppressing a packet.

Report a gap with `decoder.lost(samples)` in multiples of 120 samples per channel. For example, 20 ms is 960 samples. Choose when to drain.

- If the following packet is available, call `send` before `receive`. The decoder tries in-band FEC for the last missing frame when there is a usable copy. Otherwise it continues PLC with the previous mode and bandwidth. Waiting for a successor can cost one packet interval.
- If the playout deadline has arrived, `receive` immediately uses packet loss concealment (PLC). Before the first packet this yields silence. A long loss fades to comfort noise, with each call producing at most 120 ms. The session tracks the remaining duration and keeps at most one following packet.
- After each block use `decoder.last_source()` to distinguish a packet, a FEC attempt and PLC. A missing interval keeps the prior stream gain. Before the clock starts, a queued successor with a timestamp anchors the gap.
- Drain the gap and the following packet in order. After `finish` both `send` and `lost` reject input until `reset`. Draining to `End` is permanent until then.

## Decode and inspect

Choose mono or stereo output at 48 kHz independently of the stream. SILK, Hybrid and CELT packets can switch bandwidth and channel count. A mono decoder ignores phase inversion, so its result can differ from averaging a stereo decode. Blocks carry packet positions rounded to samples. The caller trims the pre-skip and end padding. The decoder limits extreme peaks to ±8.0 before applying `OpusHead::output_gain`. A playback device may still need a limiter.

`PacketInfo::read` reads the mode, channel count and duration. `OpusPacket::parse` validates framing and padding without allocating. Use `frames` to borrow the compressed frames, `join` to combine compatible packets up to 120 ms, `select` to split at frame boundaries and `write_padded` for a fixed payload size. Reframing discards existing padding and extensions. Opus has no payload checksum. On `Error::Damaged` report the missing duration and continue. Use transport integrity checks to catch damaged packets with valid framing.

This crate supports a single mono or stereo stream. Surround mappings, DRED and neural extensions are outside this implementation.

## Sources and verification

The algorithms and tables are adapted from kodecs-opus 0.3.1 and libopus 1.6.1. wmedia maintains the controls, session integration, framing, loss handling and rate control here. Keep the [BSD terms](./LICENSE-Opus) and [attribution](./NOTICE) with distributions containing the codec.

See the [benchmark commands](../wmedia_bench/README.md#follow-the-opus-codec), [encoder measurements](../wmedia_bench/research/audio/enc/opus.md) and [decoder checks](../wmedia_bench/research/audio/dec/opus.md). Each speed test targets at least 90% of both direct libopus calls and FFmpeg's libopus codec thread on the same host. The final entropy range checks the coded decisions. Audio quality and packet loss recovery require separate tests.
