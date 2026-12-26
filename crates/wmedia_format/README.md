# wmedia_format

Append-only, sans-IO recording for fragmented MP4, flat MP4 and FLV. The caller owns IO, scheduling and backpressure. No demuxer, automatic file repair or network protocol is included.

```rust
use wmedia_core::{Audio, Packet, Video};
use wmedia_format::{AudioTrack, Container, MuxError, Recording};

fn record(pictures: &[Packet<Video>], sound: &[Packet<Audio>]) -> Result<Vec<u8>, MuxError> {
    let mut mux = Recording::new(Container::Mp4);
    let mut master = AudioTrack::new(sound[0].stream.clone());
    master.name = "Master".into();
    master.default = true;
    let master = mux.add_audio(master)?;
    let mut output = Vec::new();
    let seconds = |ticks: Option<i64>, (num, den): (u32, u32)| {
        ticks.unwrap_or(0) as f64 * f64::from(num) / f64::from(den)
    };
    let mut sound = sound.iter().peekable();
    for p in pictures {
        output.extend_from_slice(&mux.video(p)?);
        // Sound up to the time of this picture.
        let now = seconds(p.timing.dts, p.stream.time_base.ratio());
        while let Some(s) =
            sound.next_if(|s| seconds(s.timing.pts, s.stream.time_base.ratio()) <= now)
        {
            output.extend_from_slice(&mux.audio(master, s)?.into_bytes());
        }
    }
    for s in sound {
        output.extend_from_slice(&mux.audio(master, s)?.into_bytes());
    }
    output.extend_from_slice(&mux.finish()?.data);
    Ok(output)
}
```

Append chunks in call order. Send packets from the same source epoch with strictly increasing DTS per track. Missing DTS defaults to PTS. Video PTS may reorder but must be at or after DTS and the first IDR presentation time. The built-in video adapter expects progressive Baseline, Main or High AVC in Annex B with SPS and PPS in the stream description. Sound tracks take raw AAC-LC access units of 1024 samples at 44.1 or 48 kHz, mono or stereo, with equal PTS and DTS. Within a track the order is required. Across tracks it is a recommendation: interleave the calls roughly by timestamp, so that players of a file need not jump around and an interrupted file has all tracks up to about the same time. The muxer accepts any order.

The mux waits for a random access picture. `started` then returns its decode time, which becomes zero in the file, and its presentation time, before which no sound is heard. Later configuration changes are rejected, so the application can start a new recording. Stopping the mux leaves all other consumers and the encoder running. `finish` without a picture returns `MuxError::NotStarted`.

A rejected call changes nothing, and errors about sound name the track. The `Container` decides what is possible, see `Container::capabilities`:

| | Flat MP4 | Fragmented MP4 | FLV |
|---|---|---|---|
| Sound tracks | many | many | one |
| Add a track | at any time | before the first picture | before the first picture |
| Start and end of the sound | on the sample | whole units | whole units |
| Gap between units | error | keeps its place | keeps its place |
| Track without sound | omitted | stays empty | stays empty |

- fMP4 writes an initialization segment followed by a complete moof/mdat pair per sample. Keep complete pairs on interrupted writes. Fragment decode times follow the source timestamps. Supply explicit video durations for irregular capture. Missing durations default to the SPS interval.
- Flat MP4 writes one mdat per sample and keeps the index in memory until finish emits moov. Video deltas determine all but the final duration. An interrupted file has no index and cannot be played. This layout requires a seekable reader for large files.
- Both MP4 layouts repeat the color tags of the SPS in a `colr` box.
- FLV carries millisecond timestamps, a nonnegative composition delay up to 8,388,607 ms and a 24-bit payload length limit. The `flv` module also exports message body builders for external transports. `flv::avc_payload` takes the composition delay, which streams with B pictures need.

## Sound tracks in flat MP4

`add_audio` and `end_audio` work while the picture goes on. All positions are absolute sample positions on the clock of the packets, at the sample rate of the track. The valid range is `[start, end)`. The mux converts it to file time.

- **Before the first picture** `audio` returns `NotStarted` and takes nothing. Keep the packets, and the end of a track, and send them once `started` returns a value.
- **Start.** `first_valid_sample` says where the sound of the track begins. For a new encoder that is the position of its first input sample, and the packet 1024 samples earlier is its priming. For an encoder that runs already, choose the sample and send the units from at least 1024 samples before it. The mux never subtracts priming on its own. The start is the latest of `first_valid_sample`, the first picture and the first packet.
- **Preroll.** An AAC decoder needs the unit before the one it plays. `Trimmed` units end before the start. The mux keeps the last one and writes it with the first valid unit, hidden by an edit list. If it is missing, the sound keeps its place and nothing fails. The first `1024 - preroll` valid samples are then incomplete, and `Content::Sound` reports `preroll`.
- **End.** Send all units that cover the end, then call `end_audio`. Further units of a shared encoder may already be there. Whole units after the end leave the index, and the last one is cut on the sample. An end after the last unit is `EndNotCovered`, so the missing units can still follow. This also holds before the first valid unit, for example if a short sound still waits in its encoder. To give up a track whose sound never came, end it at its first valid sample. Without a call the track ends with its last unit.
- **No access control.** Sound that the valid range cuts off is still in the `mdat` boxes of the file, whole units as well as parts. Do not rely on it to keep sound out of a recording. Do not send units that must not be recorded.
- **Gaps.** Units follow one another. A unit more than one sample off returns `Discontinuity` with the expected and the actual position. The expected position counts from the first unit, so rounding by one sample never adds up. Send encoded silence for a pause.
- **Names and default.** Names are UTF-8 and may repeat. At most one track is marked as the default. If none is, or if it has no sound, the first track with sound becomes the default. `finish` returns all tracks with their valid range or the reason why they are omitted. Without any sound the file has only the picture.

A position in the file is rounded once, to the nearest microsecond. With the sample of slack above, a sound is never more than one sample and half a microsecond off its place.

FFmpeg 9.1 plays the start of each track on the exact sample. It finds the end only if the first unit of the track, with its preroll, starts at the start of the file or earlier. The index is right in all cases, and an application that knows the duration of the track can cut the sound itself.

- **The first unit starts within the first 1024 samples of the file.** FFmpeg can stop too early, by as many samples as the unit starts after the file. B pictures delay the first picture and lead to this. With two pictures of delay at 60 per second and a new encoder, the last 576 valid samples (12 ms) can be missing. Add silence at the end if every sample counts.
- **It starts later.** FFmpeg plays the last unit whole, which is up to 1023 samples too much. If a shared encoder goes on after the end, this is its real sound at full level.

Other players and editors have not been tested.

## Limits

The final index of flat MP4 is one box of at most 4 GiB. It takes 32 bytes for each picture and 12 for each unit of sound. At 60 pictures per second that is 480 hours with one track of 48 kHz and 58 hours with 33 tracks. Media offsets are 64-bit, for sound up to 256 TiB. A packet beyond a limit returns `Limit`, and the recording can still be finished.

The index needs 24 bytes of memory for each picture and 8 for each unit of sound while recording. `finish` builds the whole box in memory and frees the table of each track once it is written. The [benchmark](../wmedia_bench/README.md#follow-the-muxers) follows speed, memory in both phases and added size.

## External codecs and tests

For an external video codec, supply a local `Mp4CodecMapping` to `Recording::mapped_video`. The adapter supplies a complete sample entry and the application supplies ready-to-write MP4 samples with explicit durations. The writer checks entry framing and limits the entry to 16 MiB. The mapping owns codec-specific validation. See the [downstream test](tests/interop.rs).

Run `cargo test --release --locked -p wmedia_format -- --include-ignored` with external ffprobe and FFmpeg installed to check playback and packet times. The [recording tests](tests/recording.rs) cover all containers, the [multi-track tests](tests/multitrack.rs) read the index independently and compare decoded sound with its source.
