# wmedia_format

Append-only, sans-IO recording for fragmented MP4, flat MP4 and FLV. The caller owns IO, scheduling and backpressure. An interrupted flat MP4 can be [recovered](#recover-a-flat-mp4) from a journal. No demuxer or network protocol is included.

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
| Journal for a recovery | yes | not needed | no |

- fMP4 writes an initialization segment followed by a complete moof/mdat pair per sample. Keep complete pairs on interrupted writes. Fragment decode times follow the source timestamps. Supply explicit video durations for irregular capture. Missing durations default to the SPS interval.
- Flat MP4 writes one mdat per sample and keeps the index in memory until finish emits moov. Video deltas determine all but the final duration. An interrupted file has no index and can only be played after a [recovery](#recover-a-flat-mp4). This layout requires a seekable reader for large files.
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

### Playback at the end of an AAC track

The MP4 index gives the last AAC unit its exact duration. A player can still output all 1024 samples. In the multi-track tests FFmpeg aligned the start correctly, but the end depended on the player.

- **FFmpeg 6.1.1, 7.1.1 and 8.0.1** played the whole last unit even for a track starting at zero. For example, a cut at sample 300001 left 993 valid samples in the last unit and playback returned 300032 samples.
- **FFmpeg 9.1** respected the cut when the first packet, including preroll, started at or before file time zero. For a later start it played the last unit whole or stopped early by the offset of that first packet when the resulting end fell inside the last unit. Two pictures of delay at 60 fps put the first packet at sample 1600 − 1024 = 576 at 48 kHz. A player can then omit 576 valid samples (12 ms).

For an exact cut, decode the complete units including preroll and apply the indexed range to the PCM. Trimming a player's output cannot restore missing samples. Up to 1023 extra samples can contain real sound from a shared encoder. Other players and editors have not been tested.

## Recover a flat MP4

`Recording::with_journal` keeps what the index needs in a second file, the journal. After a crash, `Recovery` makes the index from it. The media is neither encoded again nor copied.

```rust
use std::{fs::File, io::{self, Read, Seek, SeekFrom, Write}};
use wmedia_core::{Packet, Video};
use wmedia_format::{Container, Journal, Recording, Recovery};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn record(pictures: &[Packet<Video>], session: [u8; 16], media: &mut File, journal: &mut File) -> Result<()> {
    let settings = Journal { session, keep_index: true };
    let mut mux = Recording::new(Container::Mp4).with_journal(settings)?;
    for second in pictures.chunks(60) {
        for p in second {
            media.write_all(&mux.video(p)?)?;
        }
        let point = mux.checkpoint()?;
        // The order counts.
        media.sync_data()?;
        journal.write_all(&point.journal)?;
        journal.sync_data()?;
    }
    media.write_all(&mux.finish()?.data)?;
    Ok(())
}

fn recover(media: &mut File, journal: &mut File) -> Result<()> {
    let mut bytes = Vec::new();
    journal.read_to_end(&mut bytes)?;
    let mut recovery = Recovery::new(&bytes, media.metadata()?.len())?;
    while let Some(range) = recovery.next_read() {
        let mut part = vec![0; (range.end - range.start) as usize];
        media.seek(SeekFrom::Start(range.start))?;
        media.read_exact(&mut part)?;
        recovery.check(&part)?;
    }
    let recovered = recovery.finish()?;
    media.set_len(recovered.media)?;
    media.seek(SeekFrom::Start(recovered.media))?;
    media.write_all(&recovered.data)?;
    media.sync_all()?;
    Ok(())
}
```

- **Checkpoint.** It covers everything written until then. First make the first `media` bytes of the media file durable, then append `journal` and make it durable too. A crash loses what came after the last checkpoint, so its interval is the most that can be lost. One or two seconds is a good choice. If writing fails, stop the recording and recover it. Store a last checkpoint before `finish`, then nothing is lost if the index does not reach the disk.
- **Session.** Choose 16 random bytes for each recording. Both files start with them, in the MP4 as a `uuid` box that players skip, and `RecoverError::Session` refuses files that do not belong together. Without a journal the output has no such box.
- **What is checked.** All of the journal, the start of the media file and the media since the last checkpoint. If that media is missing or damaged, the checkpoint before is tried, and so on. Damage in older media is not looked for.
- **Result.** `Recovery` only plans. It returns where to cut the file, what to append, the sound tracks, the playing time and what was lost. For the same steps the file is the same as after a normal `finish`. A recovery can be repeated, also if it was interrupted itself. Tracks without an end then end with their last unit.
- **Memory.** With `keep_index: false` the index is only in the journal, and memory does not grow while recording. Such a recording always ends like a recovery: store a last checkpoint, drop the `Recording` and use `Recovery`. `finish` returns `MuxError::Journal`. `Recovery` needs the whole journal and index in memory.
- **What cannot be recovered.** A recording without a checkpoint that has a picture returns `RecoverError::Nothing`. With B pictures the last few pictures can lack one that is shown between them. A recovered recording cannot go on.

The journal is a private binary format, and only this crate reads it. All of it is append-only:

| Part | Bytes | Content |
|---|---:|---|
| File header | 32 | `wmjournl`, version 1, session, CRC-32 |
| Block for each checkpoint | 28 and events | Sequence, length of the media, CRC-32 of the media since the block before, length of the events, events, CRC-32 |

The events are tracks, the start with the sample entry, each packet with its size and the ends of tracks. A unit of sound takes 3 bytes, or 4 from track 128 on, and a picture about 7. Offsets follow from the sizes. An unknown version returns `RecoverError::Version`.

## Limits

The final index of flat MP4 is one box of at most 4 GiB. It takes 32 bytes for each picture and 12 for each unit of sound. At 60 pictures per second that is 480 hours with one track of 48 kHz and 58 hours with 33 tracks. Media offsets are 64-bit, for sound up to 256 TiB. A packet beyond a limit returns `Limit`, and the recording can still be finished.

The index needs 24 bytes of memory for each picture and 8 for each unit of sound while recording. `finish` builds the whole box in memory and frees the table of each track once it is written. The [benchmark](../wmedia_bench/README.md#follow-the-muxers) follows speed, memory in both phases and added size.

## External codecs and tests

For an external video codec, supply a local `Mp4CodecMapping` to `Recording::mapped_video`. The adapter supplies a complete sample entry and the application supplies ready-to-write MP4 samples with explicit durations. The writer checks entry framing and limits the entry to 16 MiB. The mapping owns codec-specific validation. See the [downstream test](tests/interop.rs).

Run `cargo test --release --locked -p wmedia_format -- --include-ignored` with external ffprobe and FFmpeg installed to check playback and packet times. The [recording tests](tests/recording.rs) cover all containers, the [multi-track tests](tests/mp4/multitrack.rs) read the index independently and compare decoded sound with its source. The [recovery tests](tests/mp4/recovery.rs) cut and damage both files at every kind of place and kill a process that records.

The AAC end tests check the edit list, track and media durations, each unit's duration and the indexed bytes against the input. These checks are exact. For playback the tests accept an exact cut or one of the [observed last-unit boundaries](#playback-at-the-end-of-an-aac-track). They check the decoded sample count before comparing the audible part with the source. To see each difference in samples, run

```sh
cargo test --release --locked -p wmedia_format --test mp4 -- --include-ignored --nocapture multitrack
```
