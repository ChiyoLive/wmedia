# wmedia_format

Append-only, sans-IO recording for fragmented MP4, flat MP4 and FLV. The caller owns IO, scheduling and backpressure. No demuxer, automatic file repair or network protocol is included.

```rust
use wmedia_core::{Packet,Video};
use wmedia_format::{Container,Recording,MuxError};

fn record(packets:&[Packet<Video>])->Result<Vec<u8>,MuxError> {
    let mut mux=Recording::new(Container::FragmentedMp4,None)?;
    let mut output=Vec::new();
    for p in packets {output.extend_from_slice(&mux.video(p)?);}
    output.extend_from_slice(&mux.finish()?);
    Ok(output)
}
```

Append chunks in call order. Send packets from the same source epoch with strictly increasing DTS per track. Missing DTS defaults to PTS. Video PTS may reorder but must be at or after DTS and the first IDR presentation time. Audio uses equal PTS and DTS. Pass the optional stream description of the AAC encoder, or one made with `wmedia_aac`, at construction and interleave `audio` calls in timestamp order. Supply raw AAC-LC access units of 1024 samples at 44.1 or 48 kHz, mono or stereo. The built-in video adapter expects progressive Baseline, Main or High AVC in Annex B with SPS and PPS in the stream description.

The mux waits for a random access picture. Cancellation before it produces no output. The first IDR decode time becomes zero. Preserve its presentation delay for video and audio. Drop whole AAC units beginning before the first IDR presentation time, rounded to the nearest audio sample. Later configuration changes are rejected, so the application can start a new recording. Stopping the mux leaves all other consumers and the encoder running.

- fMP4 writes an initialization segment followed by a complete moof/mdat pair per sample. Keep complete pairs on interrupted writes. Fragment decode times follow the source timestamps. Supply explicit video durations for irregular capture. Missing durations default to the SPS interval.
- Flat MP4 writes one mdat per sample and keeps the index in memory until finish emits moov. Video deltas determine all but the final duration. An edit list preserves the initial audio offset. A later gap in the audio extends the unit before it, so both tracks stay in sync. This layout requires a seekable reader for large files.
- Both MP4 layouts repeat the color tags of the SPS in a `colr` box.
- FLV carries millisecond timestamps, a nonnegative composition delay up to 8,388,607 ms and a 24-bit payload length limit. The `flv` module also exports message body builders for external transports. `flv::avc_payload` takes the composition delay, which streams with B pictures need.

For an external video codec, supply a local `Mp4CodecMapping` to `Recording::mapped_video`. The adapter supplies a complete sample entry and the application supplies ready-to-write MP4 samples with explicit durations. The writer checks entry framing and limits the entry to 16 MiB. The mapping owns codec-specific validation. See the [downstream test](tests/interop.rs) and [recording tests](tests/recording.rs).

Run `cargo test --release --locked -p wmedia_format -- --include-ignored` with external ffprobe and FFmpeg installed to check playback and packet times. The [benchmark](../wmedia_bench/README.md#follow-the-muxers) follows speed, memory and added size.
