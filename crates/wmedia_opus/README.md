# wmedia_opus

Opus stream descriptions, an encoder and a decoder with the session interface of `wmedia_core`. There is no platform code and no IO. The codec itself is [rusty-opus](https://github.com/Remade-With-Rust/rusty-opus), which is written in Rust and needs no C compiler. None of its types appear here.

```rust
use wmedia_core::{Audio, Decoder, Encoder, Output, PcmBlock, Session};
use wmedia_opus::{OpusDecoder, OpusEncoder, PRIMING};

let format = Audio {
    sample_rate: 48_000.try_into()?,
    channels: 2.try_into()?,
};
let mut encoder = OpusEncoder::new(format, 96_000)?;
let mut decoder = OpusDecoder::new(format)?;
// One second, interleaved left and right. Any block length works.
for block in vec![0f32; 48_000 * 2].chunks(960) {
    encoder.send(PcmBlock::from_interleaved(format, block).unwrap()).unwrap();
    while let Output::Ready(packet) = encoder.receive()? {
        decoder.send(packet).unwrap();
        let Output::Ready(sound) = decoder.receive()? else {
            panic!("each packet gives one block")
        };
        assert_eq!(sound.frames(), 960);
        // Drop what comes before the input.
        assert!(sound.pts.unwrap().ticks >= -i64::from(PRIMING));
    }
}
encoder.finish()?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Encode

- **Formats.** 48 kHz, mono and stereo, 64 to 510 kbit/s in total. Input is 32-bit float with full scale at ±1.0. Resample other rates first.
- **Output.** Packets of 20 ms without a container. `encoder.stream()` describes them with an `OpusHead`. For RTP, send the packet bytes as the payload.
- **Bitrate.** The rate is nearly constant, about 0.4 kbit/s above the target. Difficult passages get hardly more. A hard start can exceed the target by up to a fifth for a second.
- **Time.** A packet's position is that of the samples that a decoder returns for it. The first one starts 120 samples before the input, which is also the `pre_skip` of the description. After `finish`, the last packet reaches up to 959 samples beyond the input. Neither is marked in the packets.
- **Buffering.** The encoder keeps at most one partial frame plus the unconsumed part of the submitted block. Drain complete packets before sending more.
- **Gaps.** Blocks must follow one another. A block with a position that does not match returns `Error::Discontinuity` and is handed back. Send silence, or drain and reset the session.

Lower bitrates would switch to the speech part of the codec, which has a different delay. They are refused, and so are settings such as redundancy against packet loss.

## Decode

- **Streams.** All modes, bandwidths and frame lengths from 2.5 to 120 ms, with one or two channels. Surround streams are not supported. The stereo output matches the [RFC 8251 test vectors](../wmedia_bench/README.md#follow-the-opus-codec).
- **Output.** You choose mono or stereo at 48 kHz, whatever the stream has. A block has the position of its packet, rounded to a sample. The first `pre_skip` samples of a stream are not removed. The gain of the description is applied.
- **Without a header.** In RTP nothing describes the stream. Create the description with `OpusHead::new(2)`. Packets with one channel also work.
- **Missing packets.** Call `lost` with the missing samples, then send the next packet if you already have it. If that one is speech with a copy of the lost sound, the copy is used. It covers one frame, and what was lost before it is concealed. Otherwise the sound continues and fades to a soft noise, which does not stop by itself. After a loss of more than about 100 ms, play silence instead. With no following packet, `receive` starts concealing immediately. Each call fills at most 120 ms. A long gap costs one counter and at most one following packet. `finish` closes both `send` and `lost`. Drain to `End` and call `reset` to start again.
- **Damaged packets.** `send` hands back what cannot be decoded with `Error::Damaged`. Report it with `lost` and continue. Opus has no checksum, so most damage goes unnoticed and can be loud. Rely on that of the transport.

`PacketInfo::read` reads only the mode, channels and duration. `OpusPacket::parse` also validates all frame boundaries and padding. It lends the compressed frames and reports the bandwidth and whether the first frame signals in-band FEC.

## The library behind it

We use one commit of [our fork](https://github.com/March-mitsuki/rusty-opus/tree/fix-mono-channel-switch). It is version 1.2.2 with two fixes to the decoder, which are proposed in [Remade-With-Rust/rusty-opus#51](https://github.com/Remade-With-Rust/rusty-opus/pull/51):

- Mono output is right when mono and stereo packets alternate. The released version fails six of the twelve test vectors.
- The copy of a lost packet is found in stereo packets, in frames of 40 and 60 ms and in packets with several frames.

Go back to a release once it has both fixes. Keep the commit reachable in the fork until then. The commit is exact, because the tests and [measurements](../wmedia_bench/research/audio/dec/opus.md) belong to it. Before changing it, run `check` and `speed` of the [Opus benchmarks](../wmedia_bench/README.md#follow-the-opus-codec). These properties matter here:

- Mono output of a stereo stream is not always the average of both sides. Like libopus the decoder ignores the inverted phase of a side, so that its sound does not cancel out.
- Its encoder has a delay of 120 samples at these bitrates. The reference encoder has 312.

rusty-opus is under BSD-3-Clause. Keep its `LICENSE` and `NOTICE` with binary distributions. The NOTICE also names the royalty-free patent licenses for Opus.
