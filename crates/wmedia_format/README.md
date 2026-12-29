# wmedia_format

Read MP4, fragmented MP4, QuickTime MOV, Matroska, WebM, MPEG-TS, FLV, RIFF/WAVE, native FLAC, MP3 and single-stream Ogg. Record fragmented MP4, flat MP4 and FLV. [Write MPEG-TS](#write-mpeg-ts-for-live-transport) for live transport. The caller owns IO, scheduling and backpressure. An interrupted flat MP4 can be [recovered](#recover-a-flat-mp4) from a journal.

Each container has a feature and none is on by default: `mp4_demux`, `mkv_demux`, `flv_demux`, `mpeg_ts_demux`, `wave_demux`, `flac_demux`, `mp3_demux`, `ogg_demux`, `mp4_mux`, `flv_mux` and `mpeg_ts_mux`. `mp4_demux` includes fMP4 and MOV, `mkv_demux` WebM. A file whose container is not enabled returns `Unsupported` with the name of the feature. `Container` lists only the enabled writers.

## Open a file

`MediaReader` recognizes a file by its content, tells what is in it, and seeks. Supply the file size and a byte window covering each requested range. A probe can stop after the first `Event::Info` without creating a decoder.

```rust
use std::{ops::Range, time::Duration};
use wmedia_core::{Bytes, Timestamp};
use wmedia_format::demux::{Event, MediaReader, SeekState, Step};

type Failure = Box<dyn std::error::Error>;

/// Show what a file contains and read it from a time on.
fn play(
    size: u64,
    from: Timestamp,
    mut read: impl FnMut(Range<u64>) -> std::io::Result<Bytes>,
    mut emit: impl FnMut(Event),
) -> Result<Option<Duration>, Failure> {
    let mut file = MediaReader::new(size);
    let (mut offset, mut window) = (0, Bytes::new());
    let mut length = None;
    let mut started = false;
    loop {
        match file.poll(offset, &window)? {
            Step::Read(range) => {
                offset = range.start;
                window = read(range)?;
            }
            Step::Event(Event::Info) => {
                let info = file.info().unwrap();
                length = info.duration.map(|d| d.duration());
                for track in &info.tracks {
                    println!("{} {:?} {:?}", track.id, track.kind, track.name);
                }
                // Only to learn about the file, return here.
                if info.seek == SeekState::NeedsScan {
                    // Reads the whole file, so ask the user first.
                    file.scan()?;
                } else if !started {
                    file.seek(from)?;
                    started = true;
                }
            }
            Step::Event(event) => emit(event),
            Step::End => return Ok(length),
        }
    }
}
```

- **Tracks.** `MediaInfo::tracks` lists all of them. One that cannot be read has `Description::Unsupported` with the reason, and the others stay usable. Name, language, enabled and default flag, group, first time, duration, rotation and frame rate are `None` where the file does not tell them. `TrackInfo::track` has the codec, size, sample rate, channels and `presentation`, the valid range in ticks of the track.
- **Duration.** `Length::precision` says whether it comes from the samples (`Exact`), from a field of the file (`Declared`), or was calculated (`Estimated`). It counts from `MediaInfo::start`, the first valid time on the clock of the packets.
- **Seek.** `seek` works while `MediaInfo::seek` is `Ready`. Going to the start always works, so any file can be looped. With `NeedsScan` the file has no index, and `scan` makes one if the application asks for it. The new `Event::Info` also brings the exact duration.
- **Reads.** A request can be one MP4 sample or a 64 KiB read-ahead window. From a disk or network read at least 256 KiB from its start on, up to the end of the file. The media information of an MP4 needs its whole movie index at once, including embedded metadata such as cover art. The reader skips image decoding. Use `MediaReader::with_mp4` and a host window limit for large indexes.
- **After a seek** all tracks are announced again. A picture track starts with the last random access picture at or before the time, and sound with what its decoder needs before that picture: one extra AAC unit, two for possible SBR, 200 ms for packetized Opus. With `aac_dec` and `he_aac_dec`, MP4 and fMP4 start AAC tracks with declared SBR or core rates up to 24 kHz at the beginning to recover infrequent in-band extension headers. This can take time proportional to the target position. Reset the decoders, decode everything, and leave out what ends before the wanted time. A track that has ended by then delivers nothing. `presentation` and `discard_padding_ns` stay in force, also in a loop.

| File | Duration | Index |
|---|---|---|
| Ogg Opus, Vorbis | `Exact` from granules and pre-skip | Explicit scan for page anchors |
| MP3 | `Declared` by Xing/Info, otherwise unknown, `Exact` after scan | Integral constant frame sizes from Info, otherwise explicit scan |
| Native FLAC | `Declared` in STREAMINFO or unknown, `Exact` after scan | SEEKTABLE if available, otherwise explicit frame scan |
| RIFF/WAVE | `Exact` for PCM | Direct sample offsets from `fmt ` and `data` |
| MP4, MOV, M4A | `Exact` | The movie index at the start or the end |
| fMP4 | `Declared` with `mehd` or `sidx`, otherwise `Exact` | `mfra` at the end, otherwise a `sidx` for the whole file, otherwise a scan that reads the header of each fragment |
| MKV, WebM | `Declared` with the `Duration` element, otherwise unknown until a scan | Cues before the media or where a SeekHead names them, otherwise a scan of block headers and complete Opus laces |
| FLV | `Estimated` from the last tags, otherwise `Declared` by `onMetaData`, `Exact` after a scan | The keyframe table in `onMetaData` if its last place is right, otherwise a scan that reads the header of each tag |
| MPEG-TS | Always `Estimated` from the times at both ends | None. A seek halves the file until it is near the time, and then goes back to a key picture |

For [audio playback](../wmedia_audio_file/README.md) select one ID. `TrackInfo::codec_tag` preserves the MP4 sample entry FourCC or WAVE format tag even for an unsupported codec. Display the tag alongside `Description::Unsupported` to show the actual FourCC (such as `alac`) or hexadecimal WAVE tag. A partial signature of WAVE, Ogg, FLAC or ID3 returns `Error::Truncated`. An empty file or unrecognized data returns `Error::Unsupported`. In flat MP4 the audio span intersects the edit with the sample table. The original mapped edit stays on `Track`. WAVE reads one PCM track in blocks of up to 1,024 frames, skipping unknown chunks and their pad bytes by offset (65,536 chunks maximum). WAVE is available through `MediaReader` only. RF64, AIFF and Monkey's Audio return `Unsupported`.

For Matroska AAC and Opus, `MediaReader` preserves negative decode input and announces a `Track::presentation` lower bound. An open end uses `i64::MAX`. Packet PTS already includes the subtraction of [CodecDelay](https://www.rfc-editor.org/rfc/rfc9559.html#section-11.2). Seeking includes the track's `SeekPreRoll` and the decoder's required history. Pass every selected packet to [FileDecoder](../wmedia_audio_file/README.md#time-and-trimming) and give it the same seek target. The standalone `MatroskaDemuxer` retains container timing.

Matroska, WebM and FLV round the time of each packet, mostly to 1 ms. An MPEG-TS made from FLV or RTMP can still have that rounding. A unit of AAC at 48 kHz lasts 21⅓ ms, so rounded times leave gaps and overlaps between units that belong together. `MediaReader` therefore puts AAC and Opus back on the codec sample count:

- **Without a gap** packets follow each other exactly. The tolerance is up to two ticks of `TimestampScale` in Matroska, and 2 ms in FLV and TS.
- **A larger step** is a real gap and starts a new run. The run stays on the sample grid of the first packet if that is within one tick (1 ms) of its time, and otherwise starts exactly at its time. A clock that drifts against the samples is followed in such steps.
- **A seek** uses the same rule, also for the packets that it reads and leaves out, so it gives the same positions as reading from the start. The reader remembers up to 4,096 observed gaps per track, and `scan()` of Matroska and FLV finds all of them.
- **An exception** is a seek across a gap that has not been read, if the packets do not last whole ticks. AAC can then be off by up to two ticks, and Opus with packets of 2.5 ms in rare cases by one packet.

Sound of FLV has a time base of nanoseconds here, like in Matroska, and pictures have milliseconds. A mapping of your own keeps its times. The standalone `FlvDemuxer` and `MpegTsDemuxer` retain container timing.

Single-stream Ogg checks page sequence, continuation flags, serial and CRC before delivery. [RFC 3533](https://www.rfc-editor.org/rfc/rfc3533.html) pages are bounded by 65,307 bytes. The probe reads headers and the first completed audio page plus at most that much at the end for the final granule. A compressed packet may span pages (1 MiB maximum). Comment bodies are discarded while reading their pages (16 MiB packet limit). An explicit scan reads the stream, keeping up to 65,536 page anchors. Multiplexed or chained streams are unsupported. For [Opus](https://www.rfc-editor.org/rfc/rfc7845.html) use 48 kHz timestamps and the supplied presentation bounds.

For [Vorbis](../wmedia_vorbis/README.md) the reader checks identification, comment signature and setup. The codec initialization is the 30-byte identification packet immediately followed by the setup packet. A packet's duration is a quarter of the sum of the two adjacent block sizes, zero for the primer. The final granule can shorten the last overlap. The sparse index records the preceding block size as well as the page and sample positions. The first packet after a seek primes the decoder again.

MP3 reads MPEG-1, 2 and 2.5 Layer III with constant or changing bit rates. It skips up to 64 leading [ID3v2 tags](https://id3.org/id3v2.4.0-structure) and a trailing ID3v1 tag by length, checks protected side information and rejects free format or changes of rate or channel count. The 100 entries of a Xing table are approximate byte positions. For those files use `scan()` to get exact sample addresses. The scan has the same memory bound as FLAC. The reader starts sufficiently early for the bit reservoir and synthesis history. [FileDecoder](../wmedia_audio_file/README.md#time-and-trimming) applies the gapless edit.

Native FLAC uses [RFC 9639](https://www.rfc-editor.org/rfc/rfc9639.html). The reader skips pictures by byte offset, accepts at most 65,536 metadata blocks and seek points each and checks sample positions, header CRC-8 and frame CRC-16. Each packet contains a full frame (limit 4 MiB), with the 34-byte STREAMINFO body as initialization. `FlacHeader::read` exposes its subframe offset and coding. A scan stores roughly one point per second, thinning the index at 65,536 points (1 MiB). It reads compressed bytes without allocating decoded samples. A malformed seek table or inconsistent offset is an error.

An index that cannot be read counts as none. One that names wrong places gives an error after the seek, and the file can still be read from its start. A scan of a recording that was interrupted ends with the last complete part, and reading that file ends with `Error::Truncated` after the last packet. In Matroska a track without a language is English by definition and gives `eng`, and `und` gives `None`. FLV has no durations, so the last packet counts as long as the one before. A new sequence header of FLV counts from its place on. A seek knows those that a scan found or that were read before. A file with a keyframe table needs no scan, so there a seek can miss one in a part that was never read.

The clocks of FLV and MPEG-TS overflow after 49 days and 26.5 hours, and the packets count on. `MediaReader` cannot know of a jump of the clock inside a TS file. If the time goes back so far that the duration makes no sense, the duration is `None` and `seek` only goes to the start. A smaller jump makes the duration wrong and a seek can miss its time. `Event::Discontinuity` tells of damage and of announced jumps while reading, not of a seek. Reset the decoder there. In a TS with several picture tracks the first one decides where a seek goes. An fMP4 whose fragments do not say when they start can only be read from its start.

## Read a container

The reader of each format also works alone, for live input and for its own settings. Choose a reader for the container and route `Event::Packet` by `sample.track`. Each `Event::Track` announces an input track or a new configuration. Its `AnyStream` and the following `AnyPacket` values share the same `Arc<StreamDesc<_>>`. Keep a packet as long as needed, including across later configuration changes. The track number is local to the input. A recording assigns its own `TrackId`.

```rust
use wmedia_core::{AnyPacket, Bytes};
use wmedia_format::demux::{Error, Event, FlvDemuxer, MatroskaDemuxer, Mp4Demuxer, MpegTsDemuxer};

fn route(event: Event) {
    if let Event::Packet(sample) = event {
        match sample.packet {
            AnyPacket::Video(p) => println!("video {} {:?}", sample.track, p.timing.pts),
            AnyPacket::Audio(p) => println!("audio {} {:?}", sample.track, p.timing.pts),
        }
    }
}

fn mp4_or_mov(file: &Bytes) -> Result<(), Error> {
    Mp4Demuxer::read(file, route)
}

fn mkv_or_webm(chunks: impl IntoIterator<Item = Bytes>) -> Result<(), Error> {
    let mut reader = MatroskaDemuxer::new();
    for bytes in chunks {
        reader.push(bytes, route)?;
    }
    reader.finish(route)
}

fn flv(chunks: impl IntoIterator<Item = Bytes>) -> Result<(), Error> {
    let mut reader = FlvDemuxer::new();
    for bytes in chunks {
        reader.push(bytes, route)?;
    }
    reader.finish(route)
}

fn transport(chunks: impl IntoIterator<Item = Bytes>) -> Result<(), Error> {
    let mut reader = MpegTsDemuxer::new();
    for bytes in chunks {
        reader.push(&bytes, route)?;
    }
    reader.finish(route)
}
```

All timestamps and durations are integer ticks in the packet's `stream.time_base`. Times can be negative. `None` means unknown. Decode in the order delivered for each track. Check `flags.random_access` when joining or resuming video. Handle `Event::Unsupported` for an unmapped track and keep reading the others. After an input error, reset or replace the reader.

| Input | Built-in mappings | Timing and positioning |
|---|---|---|
| MP4, MOV, fMP4 | H.264, HEVC, VP8, VP9, AV1, AAC, Opus | Track timescales, signed composition offsets and simple edits. `seek` works in flat files once the movie index is available. |
| MKV, WebM | H.264, HEVC, VP8, VP9, AV1, AAC, Opus | Nanoseconds with `CodecDelay` applied. Video DTS is unknown. `seek` returns an absolute byte offset using Cues already received, or `None`. |
| MPEG-TS | H.264 and HEVC in Annex B, AAC in ADTS | 188, 192 and 204 byte packets. Video uses the unwrapped 90 kHz program clock. Each raw AAC packet uses the core sample clock. |
| FLV | H.264 and AAC. Enhanced tags also support HEVC, VP8, VP9, AV1 and Opus | Milliseconds, signed composition offsets and 32-bit timestamp rollover. No per-packet duration. |

H.264 and HEVC packets from MP4, Matroska and FLV use length prefixes with the original `avcC` or `hvcC` record. The TS reader splits pictures across PES boundaries and publishes the active parameter sets. An ADTS header becomes an `AudioSpecificConfig` shared by successive raw AAC units. A mapping describes compressed data. Decoding depends on the decoder you choose.

### Range reads and streaming

MP4 needs a known input size. To read a distant `moov` or skip an `mdat` without buffering the entire file, provide the requested windows. The application may read ahead. Retained packets share the input `Bytes`.

```rust
use std::ops::Range;
use wmedia_core::Bytes;
use wmedia_format::demux::{Event, Mp4Demuxer, Step};

fn read_movie(
    size: u64,
    mut read: impl FnMut(Range<u64>) -> std::io::Result<Bytes>,
    mut emit: impl FnMut(Event),
) -> Result<(), Box<dyn std::error::Error>> {
    let mut movie = Mp4Demuxer::new(size);
    let (mut offset, mut window) = (0, Bytes::new());
    loop {
        match movie.poll(offset, &window)? {
            Step::Read(range) => {
                offset = range.start;
                window = read(range)?;
            }
            Step::Event(event) => emit(event),
            Step::End => return Ok(()),
        }
    }
}
```

- **MP4** keeps the index of a flat file as it is in the file and decodes one sample at a time, so the memory is the size of the index: about 9 MiB for each hour of our recordings with one sound track and 70 MiB with 33. The number of samples has no limit of its own. An index above 1 GiB, or what `with_index_limit` says, returns `Error::Limit` before it is requested. A fragment is limited to 64 MiB of metadata and 4,194,304 samples. `Error::Unsupported` means a representation that the reader does not know, and `Invalid` or `Truncated` a damaged file. An edit may include leading silence and one span at normal speed. Decode preroll, then trim to `Track::presentation` in track ticks. `Mp4Demuxer` alone reads fragmented input from start to end, and `MediaReader` also seeks. External data references, encrypted entries and complex edits are unsupported.
- **Matroska** accepts arbitrary chunks of one segment, including live input of unknown length. It splits Xiph, fixed and EBML lacing and restores stripped headers. A SimpleBlock or BlockGroup may be up to 64 MiB. After seeking, resume at the returned offset and decode preroll. Keep `Sample::alpha` alongside the color packet when present. [`AlphaDecoder`](../wmedia_vpx_dec/README.md#transparency) takes both. Apply `discard_padding_ns` to the decoded output. Laced alpha, dynamic `CodecState` and encrypted tracks are unsupported.
- **MPEG-TS** selects the first program by default. `with_program` chooses a program number, `programs` lists the PAT and `select_program` switches at the next PMT. `Event::Discontinuity` reports transport loss and program changes. Drop affected decoder state and wait for a random access point. Input may come from a file, a TS segment or a transport supplied by the application. The reader handles up to 64 elementary streams per program. It does not parse playlists or open network connections. ADTS with in-band channel layout or several raw data blocks per frame is unsupported.
- **FLV** accepts one video track (1) and one audio track (2). The reader checks the file header and each trailing `PreviousTagSize`, skips metadata and empty AAC sequence headers, and buffers at most one incomplete tag body (up to 16 MiB minus one byte). A new sequence header can change the description. If the dimensions are in the bitstream, the reader waits for the first key frame. Filtered tags and enhanced multitrack packets report `Event::Unsupported` on the affected track. Pass a complete FLV byte stream, including the file header. The reader does not run an RTMP session.

### Add a mapping

Call `with_video_mapping` or `with_audio_mapping` on a reader before feeding input. The application chooses its adapters per instance.

- MP4 uses `Mp4CodecMapping` with a four-byte sample entry type. The same adapter can record and read a private codec. See the [round trip](tests/interop.rs).
- Matroska uses `MatroskaCodecMapping` with a CodecID. The adapter receives the entire TrackEntry payload and supplies the stream description for an unlaced frame.
- TS uses `MpegTsCodecMapping` with a PMT stream type. A factory receives the descriptor loop and time base for each PID. If the PMT marks a known PID as private PES, use `with_private_stream_type` to select a parser. For example, `with_private_stream_type(0x1100, 0x0f)` selects ADTS AAC for that PID only. The parser consumes `PesInput` fragments and emits typed packets. See the [private PES test](tests/demux_ts.rs).
- FLV uses `FlvCodecMapping` with a four-bit codec number or a four-byte FourCC. The adapter receives the complete sequence-start tag body. For a legacy codec without a sequence header it receives the first coded tag body. See the [mapping tests](tests/demux_flv.rs).

### Source and notices

The readers are maintained in this crate. The FLV reader follows Adobe's FLV file format and [Enhanced RTMP v2](https://github.com/veovera/enhanced-rtmp/blob/main/docs/enhanced/enhanced-rtmp-v2.md). The following Rust sources were adapted under MIT. Retain the three notices in distributions.

| Source revision | Adapted parts | Notice |
|---|---|---|
| [mp4-rust 0.14.0](https://github.com/alfg/mp4-rust/tree/18f1718b70955e2982f81b9827aa396b533c4fbc) | Boxes, sample entries and tables, fragments | [MIT](LICENSE-mp4-rust) |
| [matroska-demuxer 0.8.3](https://github.com/hasenbanck/matroska-demuxer/tree/11c7d04e8a51863a8759e6b0893b88db813bd671) | EBML values, block and lace parsing | [MIT](LICENSE-matroska-demuxer) |
| [mpeg2 0.1.0](https://github.com/Streetblock/mpeg2-rs/tree/a901b554078cdd9b9d4777eadbbfde4a4d125c43) | Synchronization, transport packets, PAT, PMT, PES and clocks | [MIT](LICENSE-mpeg2) |

## Record a container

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
    let end = mux.finish()?;
    output.extend_from_slice(&end.data);
    if let Some(patch) = end.patch {
        output[patch.offset as usize..][..patch.data.len()].copy_from_slice(&patch.data);
    }
    Ok(output)
}
```

Append chunks in call order. Send packets from the same source epoch with strictly increasing DTS per track. Missing DTS defaults to PTS. Video PTS may reorder but must be at or after DTS and the first IDR presentation time. The built-in video adapter expects progressive Baseline, Main or High AVC in Annex B with SPS and PPS in the stream description. Sound tracks take raw AAC-LC access units of 1024 samples at 44.1 or 48 kHz, mono or stereo, with equal PTS and DTS. Within a track the order is required. Across tracks it is a recommendation: interleave the calls roughly by timestamp, so that players of a file need not jump around and an interrupted file has all tracks up to about the same time. The muxer accepts any order.

The mux waits for a random access picture. `started` then returns its decode time, which becomes zero in the file, and its presentation time, before which no sound is heard. Later configuration changes are rejected, so the application can start a new recording. Stopping the mux leaves all other consumers and the encoder running. `finish` without a picture returns `MuxError::NotStarted`.

`finish` returns up to two things. First append `data`, and make the file durable. Then write `patch` over the bytes at its position, which keeps the length of the file. If the patch is lost, the file is still complete.

| | `data` | `patch` | Without the patch |
|---|---|---|---|
| Flat MP4 | `moov` with the index of all samples | 16 bytes that put all samples into one `mdat` | Players read each of the small `mdat` boxes first. FFmpeg took 3.3 s instead of 0.5 s to open two hours with 33 sound tracks. |
| Fragmented MP4 | `mfra` with places to seek to | 20 bytes, `mehd` with the duration | The duration is unknown until all fragments have been read. |
| FLV | nothing | nothing | |

A rejected call changes nothing, and errors about sound name the track. The `Container` decides what is possible, see `Container::capabilities`:

| | Flat MP4 | Fragmented MP4 | FLV |
|---|---|---|---|
| Sound tracks | many | many | one |
| Add a track | at any time | before the first picture | before the first picture |
| Start and end of the sound | on the sample | whole units | whole units |
| Gap between units | error | keeps its place | keeps its place |
| Track without sound | omitted | stays empty | stays empty |
| Journal for a recovery | yes | not needed | no |

- fMP4 writes an initialization segment followed by a complete moof/mdat pair per sample. Keep complete pairs on interrupted writes. The index at the end has each keyframe and about one unit per second of every sound track, with 19 bytes in the file and 16 in memory for each entry. An hour with 33 sound tracks takes about 2.3 MB. Fragment decode times follow the source timestamps. Supply explicit video durations for irregular capture. Missing durations default to the SPS interval.
- Flat MP4 writes one mdat per sample and a `free` box of 16 bytes before them, which the patch replaces. It keeps the index in memory until finish emits moov. Video deltas determine all but the final duration. An interrupted file has no index and can only be played after a [recovery](#recover-a-flat-mp4). This layout requires a seekable reader for large files.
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
    let end = mux.finish()?;
    media.write_all(&end.data)?;
    media.sync_all()?;
    if let Some(patch) = end.patch {
        media.seek(SeekFrom::Start(patch.offset))?;
        media.write_all(&patch.data)?;
        media.sync_all()?;
    }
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
    media.seek(SeekFrom::Start(recovered.patch.offset))?;
    media.write_all(&recovered.patch.data)?;
    media.sync_all()?;
    Ok(())
}
```

- **Checkpoint.** It covers everything written until then. First make the first `media` bytes of the media file durable, then append `journal` and make it durable too. A crash loses what came after the last checkpoint, so its interval is the most that can be lost. One or two seconds is a good choice. If writing fails, stop the recording and recover it. Store a last checkpoint before `finish`, then nothing is lost if the index does not reach the disk.
- **Session.** Choose 16 random bytes for each recording. Both files start with them, in the MP4 as a `uuid` box that players skip, and `RecoverError::Session` refuses files that do not belong together. Without a journal the output has no such box.
- **What is checked.** All of the journal, the start of the media file and the media since the last checkpoint. If that media is missing or damaged, the checkpoint before is tried, and so on. Damage in older media is not looked for.
- **Result.** `Recovery` only plans. It returns where to cut the file, what to append, the patch, the sound tracks, the playing time and what was lost. For the same steps the file is the same as after a normal `finish`. A recovery can be repeated, also if it was interrupted itself, and it accepts a file whose patch is already written, in full or in part. In that case the new patch is not optional, because the old one still describes the file before it was cut. Tracks without an end then end with their last unit.
- **Memory.** With `keep_index: false` the index is only in the journal, and memory does not grow while recording. Such a recording always ends like a recovery: store a last checkpoint, drop the `Recording` and use `Recovery`. `finish` returns `MuxError::Journal`. `Recovery` needs the whole journal and index in memory.
- **What cannot be recovered.** A recording without a checkpoint that has a picture returns `RecoverError::Nothing`. With B pictures the last few pictures can lack one that is shown between them. A recovered recording cannot go on.

The journal is a private binary format, and only this crate reads it. All of it is append-only:

| Part | Bytes | Content |
|---|---:|---|
| File header | 32 | `wmjournl`, version 1, session, CRC-32 |
| Block for each checkpoint | 28 and events | Sequence, length of the media, CRC-32 of the media since the block before, length of the events, events, CRC-32 |

The events are tracks, the start with the sample entry, each packet with its size and the ends of tracks. A unit of sound takes 3 bytes, or 4 from track 128 on, and a picture about 7. Offsets follow from the sizes. An unknown version returns `RecoverError::Version`.

## Write MPEG-TS for live transport

`MpegTsMuxer` writes one program with at most one H.264 and one AAC-LC track, for SRT and similar transports. It needs the feature `mpeg_ts_mux`. It is not a `Recording`: it neither waits for a picture nor moves any time.

```rust
use wmedia_core::{Audio, Bytes, Packet, Video};
use wmedia_format::{MpegTsMuxer, MuxError};

fn send(
    pictures: &[Packet<Video>],
    sound: &[Packet<Audio>],
    mut transport: impl FnMut(Bytes),
) -> Result<(), MuxError> {
    // An encoder has this description in `stream()` before its first packet.
    let (video, audio) = (&pictures[0].stream, &sound[0].stream);
    let mut ts = MpegTsMuxer::new(Some(video), Some(audio))?;
    // A live application calls these as its encoders deliver.
    for packet in sound {
        transport(ts.audio(packet)?);
    }
    for packet in pictures {
        transport(ts.video(packet)?);
    }
    Ok(())
}
```

- **Output.** Each call returns whole packets of 188 bytes and holds nothing back, so there is no end to write. SRT in live mode takes up to 1316 bytes at a time by default, which is seven packets.
- **Input.** Pictures are H.264 in Annex B with SPS and PPS in the stream description. Sound is raw AAC-LC of 1024 samples in a standard channel layout and sample rate, with equal PTS and DTS. The muxer adds an ADTS header to each unit of sound, and an access unit delimiter to pictures without one.
- **Times.** They are only converted to 90 kHz, never moved. Packets of several muxers that share a clock can be compared in the output. A negative time is an error. The first unit of an AAC encoder is 1024 samples before its first input, so do not begin the shared clock at zero. About one second is a good start, because it also leaves room for the program clock. In the output the time starts again at zero after 26.5 hours, which receivers expect.
- **Order.** Decode times must increase within a track, and B pictures are possible. The program clock is 400 ms behind the decode times. If one track is delivered later than that after the other, receivers may drop it.
- **Joining.** The tables come before each keyframe and at least each half second, also for sound alone. A keyframe gets the parameter sets if it has none. If no picture comes, the clock goes on with the sound.
- **Start.** Pictures before the first keyframe return no bytes, and sound does not wait for it. After a lost connection make a new muxer and request a keyframe, so that the receiver gets everything at once.
- **Changes.** A keyframe can begin another picture size or other parameter sets. Another configuration of the sound returns `ConfigurationChanged` and needs a new muxer.

HEVC, Opus, HE-AAC, several programs and a constant bitrate are not supported.

## Limits

The final index of flat MP4 is one box of at most 4 GiB. It takes 32 bytes for each picture and 12 for each unit of sound. At 60 pictures per second that is 480 hours with one track of 48 kHz and 58 hours with 33 tracks. Media offsets are 64-bit, for sound up to 256 TiB. A packet beyond a limit returns `Limit`, and the recording can still be finished.

The index needs 24 bytes of memory for each picture and 8 for each unit of sound while recording. `finish` builds the whole box in memory and frees the table of each track once it is written. The [benchmark](../wmedia_bench/README.md#follow-the-muxers) follows speed, memory in both phases and added size.

## External codecs and tests

For an external video codec, supply a local `Mp4CodecMapping` to `Recording::mapped_video`. The adapter supplies a complete sample entry and the application supplies ready-to-write MP4 samples with explicit durations. The writer checks entry framing and limits the entry to 16 MiB. The mapping owns codec-specific validation. See the [downstream test](tests/interop.rs).

Run `cargo test --release --locked --all-features -p wmedia_format -- --include-ignored` with external ffprobe and FFmpeg installed to check playback and packet times. The [MPEG-TS tests](tests/mux_ts.rs) check every packet with a parser of their own and then with our reader and FFmpeg. The [demuxer tests](tests/demux_interop.rs) generate short synthetic streams and compare packets, timestamps and flags with ffprobe. The [reader tests](tests/media/main.rs) seek to many places of each kind of file and compare what follows with reading from the start. The [recording tests](tests/recording.rs) cover all containers, the [multi-track tests](tests/mp4/multitrack.rs) read the index independently and compare decoded sound with its source. The [recovery tests](tests/mp4/recovery.rs) cut and damage both files at every kind of place and kill a process that records.

The AAC end tests check the edit list, track and media durations, each unit's duration and the indexed bytes against the input. These checks are exact. For playback the tests accept an exact cut or one of the [observed last-unit boundaries](#playback-at-the-end-of-an-aac-track). They check the decoded sample count before comparing the audible part with the source. To see each difference in samples, run

```sh
cargo test --release --locked --all-features -p wmedia_format --test mp4 -- --include-ignored --nocapture multitrack
```
