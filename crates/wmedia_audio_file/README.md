# wmedia_audio_file

Decode one audio track from [MediaReader](../wmedia_format/README.md#open-a-file) to planar PCM. The host owns IO, selection, buffering, resampling and playback. No window, audio device or video decoder is required. See the [file example](../wmedia/examples/audio_file.rs).

| Features on `wmedia` | Available to the application |
|---|---|
| `format` | Probe, list tracks, seek and read encoded packets |
| `audio_file` | All of the above plus `audio_file::FileDecoder`, PCM, FLAC, MP3, AAC-LC, Ogg Opus and Ogg Vorbis |
| `audio_file,he-aac` | Also decode SBR and parametric stereo (HE-AAC v1 and v2) |

```sh
cargo run --release --locked -p wmedia --features audio_file --example audio_file -- speech.wav 24007
cargo run --release --locked -p wmedia --features audio_file,he-aac --example audio_file -- movie.mp4 24007 2
```

Arguments after the path are an optional sample position relative to file start in the actual output clock, then a track ID. The example reports each track’s original tag and timing, any reason for a disabled track and the declared audio clock. It counts a full pass, seeks in the clock of the first PCM block and plays to the end, then rewinds and repeats. Its read window limit is 64 MiB. An application may allow larger MP4 indexes.

## Session contract

1. Supply `MediaReader::new(size)` with the windows requested by `poll`. At `Event::Info`, a probe can stop. A readable description means the container can deliver packets. Call `FileDecoder::new(track, target)` to check decoder support independently of other tracks. `None` starts at the beginning.
2. On `Event::Track` for the chosen ID, use its configuration. On a change, finish and drain the old configuration first. After a seek discard old queues and use the new announcement. `restart(target)` also works for an unchanged configuration. After a discontinuity reset before accepting new data.
3. Submit every `Event::Packet` for that ID, including preroll. `SubmitError::Full` returns the sample unchanged. Drain `receive` until `Output::NeedInput`, then retry. On `Step::End`, call `Session::finish` and drain until `Output::End`. After an error stop this track and reset or recreate the decoder. A structural reader error ends the read operation. Do not synthesize silence for missing packets.
4. Every nonempty `PcmBlock` has a PTS in samples and reports the actual rate and channel count in `media()`. Check it before consuming each block. `frames()` counts samples per channel. `channel(i)` returns planar f32. `speakers(media)` gives the order, or `None` for an unknown layout. Mono stays mono and ordinary stereo is left, right.
5. Rescale `MediaInfo::start` once into the playback clock, add the relative sample position and pass the **same absolute timestamp** to both reader and decoder. Seek after an explicit `scan()` and its next `Event::Info` if required. Rewinding to the origin always works. A target at or past the valid end produces no PCM. For gapless loops keep the downstream resampler alive across passes and round cumulative endpoints only.

## Time and trimming

`last_trim()` describes the most recent decoded block including any empty intersection. At the actual sample rate its range is the packet PTS minus `delay`, followed by the decoded sample count. The kept range intersects this with the file's presentation bounds, the seek target and any packet padding. Empty intersections produce no PCM. **Consume the entire returned block once.** Never apply edits, padding or a codec delay again.

- RIFF/WAVE supports unsigned 8-bit, signed little-endian 16/24/32-bit integer PCM and IEEE Float32, up to eight channels. Integer full scale is a power of two. Float values must be finite. A mask supplies the channel order in extensible WAVE. On a 1,003-frame mono WAV, 40 passes yield 40,120 frames, including each short last block.
- Native FLAC reconstructs constant, verbatim, fixed and linear-predictor subframes, including stereo decorrelation and wasted bits. The file reader verifies per-frame checksums. It does not verify the optional whole-stream MD5. Up to eight channels stay in file order. Beyond stereo the speaker mapping is unknown (a comment can override the default assignment). A [0,4096) block sought to sample 4090 contributes just six frames. The STREAMINFO count is checked against the packets.
- MP3 excludes the Xing/Info metadata frame. A usable LAME-style extension reports encoder delay and padding. The synthesis path retains 529 frames, so the single presentation edit is [delay + 529, decoded − padding + 529). For 40 MPEG-1 frames, delay 576 and padding 1,404, keep [1105,45205) or 44,100 frames. A missing or unusable tag leaves `presentation` unknown. All complete audio frames then remain, with any unknown priming and padding. Never infer a cut from the bit rate. An incomplete bit reservoir is permitted only before the seek target while priming. The file can describe a different interval from the original uncompressed signal. In generated 8, 16 and 22.05 kHz MP3 tests with FFmpeg 9.1 and libmp3lame, both readers retained 529 extra frames. The extension reported delay 47 instead of 576. We follow the file without guessing a second adjustment.
- [Ogg Vorbis](../wmedia_vorbis/README.md) primes the overlap on the first packet. Consecutive 256 and 2048 sample blocks produce 576 frames. If that overlap starts at 44,000 and the last page ends at 44,100, only 100 frames are returned. Negative initial positions are discarded. A seek starts with a full earlier block for overlap.
- Ogg Opus timestamps count at 48 kHz whatever the input rate in OpusHead. The existing decoder applies output gain. The initial granule plus `pre_skip` and the verified end page bound the whole stream. Packet durations come from the TOC. Seeks start at a page with at least 3,840 samples of history, or at the beginning. The [cross-page test](tests/ogg.rs) decodes 51 × 960 frames, keeps [312,48325) and returns 48,013 frames. At relative sample 24,007 it starts at 24,319 and returns 24,006. Two full passes return 96,026. There is no second pre-skip on seek. This applies to Ogg files only.
- MP4/M4A uses the edit list as mapped onto packet timestamps by the reader. An empty edit can place the first sound after file start. The duration of an AAC unit can shorten its last block even without an edit. A movie edit extending beyond the samples does not add PCM. An LC unit starting at −100 in a 48 kHz track valid from zero delivers 924 of its 1,024 frames.
- With `he-aac`, use the PCM rate and channels, which may differ from the core. The file decoder subtracts only the extra SBR filter delay (962 output frames at double rate, 481 at core rate) and drains that delay at EOF. For a first doubled unit at zero it keeps [0,1086) of [−962,1086). The next starts at 1086. Encoder priming and file edits still apply. For a known producer whose edit already includes this whole filter delay, choose `with_sbr_delay_in_edit()`. The edit duration alone cannot identify such a producer. Without the feature explicit HE configurations return `Unsupported`, while implicit extensions in LC packets leave only the LC core.
- In a build with `he-aac`, MP4/fMP4 seeks replay a track with declared SBR or with a core at or below 24 kHz from its first packet. The latter may contain implicit extensions. This restores rare PS headers, filter state and channel changes with bounded working memory. Cost can grow linearly with the target, including for low-rate LC. Host cancellation can stop between packets. Ordinary 44.1/48 kHz LC keeps indexed short preroll.
- Raw codec and transport sessions retain their original timing. In particular, decoding a packet alone does not apply file edits, and the ordinary AAC `finish()` adds no tail.

## Source and notices

Layer III entropy tables, scalefactors, stereo processing, transforms, filter bank and bit cache are adapted from [mp3dec 0.1.0](https://github.com/raphlinus/mp3dec/tree/cdaaedc5ddff3304b340ef2f16914cc948f32edd/src) (MIT, derived from the CC0 minimp3 implementation). Include [LICENSE-mp3dec](LICENSE-mp3dec) when distributing. wmedia supplies the native container reader, sample accounting and packet session. The decoder accepts individual Layer III packets and synthesizes f32 without the upstream integer rounding step.
