# wmedia_audio_file

Decode one audio track from [MediaReader](../wmedia_format/README.md#open-a-file) to planar PCM. The host owns IO, selection, buffering, resampling and playback. No window, audio device or video decoder is required. See the [file example](../wmedia/examples/audio_file.rs).

[File audio kernels](../wmedia_dsp/README.md#file-audio-kernels) convert PCM, reconstruct FLAC and synthesize Layer III and Vorbis samples. PCM conversion is always available here. Each compressed format still requires its decoder feature. The reader and decoder retain the sample clock, preroll, trim and seek state.

| Features on `wmedia` | Available to the application |
|---|---|
| `mp4_demux`, `mkv_demux`, `wave_demux`, `flac_demux`, `mp3_demux`, `ogg_demux` and [others](../wmedia/README.md#containers) | Probe, list tracks, seek and read encoded packets of this container |
| `audio_file` | `audio_file::FileDecoder` with PCM |
| `flac_dec`, `mp3_dec`, `vorbis_dec` | Also decode this codec. Each enables `audio_file` |
| `aac_dec`, `opus_dec` | Also decode this codec, together with `audio_file` |
| `he_aac_dec` | Also decode SBR and parametric stereo (HE-AAC v1 and v2), together with `aac_dec` |

No feature enables a codec or container that it does not name. A track whose decoder is missing returns `Unsupported` with the name of the feature. [Another decoder](#other-decoders) needs none of these features.

```sh
cargo run --release --locked -p wmedia --features audio_file,wave_demux --example audio_file -- speech.wav 24007
cargo run --release --locked -p wmedia --features audio_file,mp4_demux,aac_dec,he_aac_dec --example audio_file -- movie.mp4 24007 2
```

Arguments after the path are an optional sample position relative to file start in the clock of the first PCM block, then a track ID. Without a position the example uses the elapsed-time midpoint, even when the output rate changes. The example reports each track’s original tag and timing, any reason for a disabled track and the declared audio clock. It counts a full pass, seeks in the clock of the first PCM block and plays to the end, then rewinds and repeats. Its read window limit is 64 MiB. An application may allow larger MP4 indexes.

The [Matroska tests](tests/matroska.rs) cover AAC and Opus in MKV and Opus in WebM through `MediaReader`, and the [FLV tests](tests/flv.rs) sound whose times are rounded to milliseconds. Run `cargo test --release --all-features -p wmedia_audio_file --test matroska --test flv -- --include-ignored` with FFmpeg to include mixed video and audio files and MPEG-TS.

## Session contract

1. Supply `MediaReader::new(size)` with the windows requested by `poll`. At `Event::Info`, a probe can stop. A readable description means the container can deliver packets. Call `FileDecoder::new(track, target)` to check decoder support independently of other tracks. `None` starts at the beginning.
2. On `Event::Track` for the chosen ID, use its configuration. On a change, finish and drain the old configuration first. After a seek discard old queues and use the new announcement. `restart(target)` also works for an unchanged configuration. After a discontinuity reset before accepting new data.
3. Submit every `Event::Packet` for that ID, including preroll. `SubmitError::Full` returns the sample unchanged. Drain `receive` until `Output::NeedInput`, then retry. On `Step::End`, call `Session::finish` and drain until `Output::End`. After an error stop this track and reset or recreate the decoder. A structural reader error ends the read operation. Do not synthesize silence for missing packets.
4. Every nonempty `PcmBlock` has a PTS in samples and reports the actual rate and channel count in `media()`. Check it before consuming each block. `frames()` counts samples per channel. `channel(i)` returns planar f32. `speakers(media)` gives the order, or `None` for an unknown layout. Mono stays mono and ordinary stereo is left, right.
5. Rescale `MediaInfo::start` once into the playback clock, add the relative sample position and pass the **same absolute timestamp** to both reader and decoder. Seek after an explicit `scan()` and its next `Event::Info` if required. Rewinding to the origin always works. A target at or past the valid end produces no PCM. For gapless loops keep the downstream resampler alive across passes and round cumulative endpoints only.

## Other decoders

`FileDecoder::with_decoder(track, target, decoder)` takes any `Decoder` that turns the packets of the track into `PcmBlock`. This is how a program plays AAC with the [decoder of Windows](../wmedia_hw/README.md#aac) and without `aac_dec`:

```rust,ignore
let codecs = wmedia::hw::mf::probe()?;
let codec = codecs.iter().find(|c| c.kind == CodecKind::AacDecoder).ok_or("no AAC decoder")?;
let decoder = wmedia::hw::mf::AacDecoder::new(codec)?;
let mut sound = FileDecoder::with_decoder(&track, target, decoder)?;
```

- Trimming, seeks and the delay of HE-AAC work as with the built-in decoders. In our tests both gave the same ranges of samples for AAC-LC and HE-AAC, from the start and after seeks.
- The decoder returns at most one block for each packet, in the same order and with the timestamp of the packet. It may return it later.
- `last_trim` changes in `receive` instead of `send`, and `receive` can return `Output::Pending` if the decoder does. `wait` and `set_waker` reach the decoder.
- If the decoder fails, the error is `Error::Decoder`, and `decoder_error` returns its own error.
- Nothing chooses between this and a built-in decoder. `FileDecoder::new` always uses the built-in one.

## Time and trimming

`last_trim()` describes the most recent decoded block including any empty intersection. At the actual sample rate its range is the packet PTS minus `delay`, followed by the decoded sample count. The kept range intersects this with the file's presentation bounds, the seek target and any packet padding. Empty intersections produce no PCM. **Consume the entire returned block once.** Never apply edits, padding or a codec delay again.

- RIFF/WAVE supports unsigned 8-bit, signed little-endian 16/24/32-bit integer PCM and IEEE Float32, up to eight channels. Integer full scale is a power of two. Float values must be finite. A mask supplies the channel order in extensible WAVE. On a 1,003-frame mono WAV, 40 passes yield 40,120 frames, including each short last block.
- Native FLAC reconstructs constant, verbatim, fixed and linear-predictor subframes, including stereo decorrelation and wasted bits. The file reader verifies per-frame checksums. It does not verify the optional whole-stream MD5. Up to eight channels stay in file order. Beyond stereo the speaker mapping is unknown (a comment can override the default assignment). A [0,4096) block sought to sample 4090 contributes just six frames. The STREAMINFO count is checked against the packets.
- MP3 excludes the Xing/Info metadata frame. A usable LAME-style extension reports encoder delay and padding. The synthesis path retains 529 frames, so the single presentation edit is [delay + 529, decoded − padding + 529). For 40 MPEG-1 frames, delay 576 and padding 1,404, keep [1105,45205) or 44,100 frames. A missing or unusable tag leaves `presentation` unknown. All complete audio frames then remain, with any unknown priming and padding. Never infer a cut from the bit rate. An incomplete bit reservoir is permitted only before the seek target while priming. The file can describe a different interval from the original uncompressed signal. In generated 8, 16 and 22.05 kHz MP3 tests with FFmpeg 9.1 and libmp3lame, both readers retained 529 extra frames. The extension reported delay 47 instead of 576. We follow the file without guessing a second adjustment.
- [Ogg Vorbis](../wmedia_vorbis/README.md) primes the overlap on the first packet. Consecutive 256 and 2048 sample blocks produce 576 frames. If that overlap starts at 44,000 and the last page ends at 44,100, only 100 frames are returned. Negative initial positions are discarded. A seek starts with a full earlier block for overlap.
- Ogg Opus timestamps count at 48 kHz whatever the input rate in OpusHead. The existing decoder applies output gain. The initial granule plus `pre_skip` and the verified end page bound the whole stream. Packet durations come from the TOC. Seeks start at a page with at least 3,840 samples of history, or at the beginning. The [cross-page test](tests/ogg.rs) decodes 51 × 960 frames, keeps [312,48325) and returns 48,013 frames. At relative sample 24,007 it starts at 24,319 and returns 24,006. Two full passes return 96,026. There is no second pre-skip on seek. This applies to Ogg files only.
- Matroska AAC and Opus use the presentation start announced by `MediaReader`. Decode negative timestamps and seek preroll normally. The reader has subtracted `CodecDelay` once and aligned rounded packet times to the codec clock. Do not subtract OpusHead pre-skip again. Negative `DiscardPadding` trims the beginning of a block group, positive padding trims the end. A 48 kHz Opus stream with 51 × 960 samples, 312 samples of delay and 635 of end padding yields [0,48013). Seeking to 24,007 returns 24,006 samples. Preserve genuine gaps. The declared segment duration can include padding or a longer video track. Use the delivered PCM ranges for playback and loops. Without a signaled cut, retain complete AAC units.
- FLV and MPEG-TS sound comes [aligned to the codec clock](../wmedia_format/README.md#open-a-file) from `MediaReader`, too. A file keeps its first time, for example sample 2,208 for sound that starts at 46 ms. FLV signals neither encoder priming nor padding, so complete AAC units remain.
- MP4/M4A uses the edit list as mapped onto packet timestamps by the reader. An empty edit can place the first sound after file start. The duration of an AAC unit can shorten its last block even without an edit. A movie edit extending beyond the samples does not add PCM. An LC unit starting at −100 in a 48 kHz track valid from zero delivers 924 of its 1,024 frames.
- With `he_aac_dec`, use the PCM rate and channels, which may differ from the core. The file decoder subtracts only the extra SBR filter delay (962 output frames at double rate, 481 at core rate) and drains that delay at EOF. For a first doubled unit at zero it keeps [0,1086) of [−962,1086). The next starts at 1086. If in-band SBR is detected later, the first compensated block starts no earlier than the switch. For example, 108,544 frames at 16 kHz end at sample 217,088 on the new 32 kHz clock. A decoder must never return the same 962 samples of time twice. Encoder priming and file edits still apply. For a known producer whose edit already includes this whole filter delay, choose `with_sbr_delay_in_edit()`. The edit duration alone cannot identify such a producer. Without the feature explicit HE configurations return `Unsupported`, while implicit extensions in LC packets leave only the LC core.
- In a build with `aac_dec` and `he_aac_dec`, or with `aac_mf_dec` on `wmedia`, MP4/fMP4 seeks replay a track with declared SBR or with a core at or below 24 kHz from its first packet. The latter may contain implicit extensions. This restores rare PS headers, filter state and channel changes with bounded working memory. Cost can grow linearly with the target, including for low-rate LC. Host cancellation can stop between packets. Ordinary 44.1/48 kHz LC keeps indexed short preroll.
- AAC perceptual noise substitution uses the packet position relative to the presentation start. Replaying or seeking within a track reproduces the same noise without reading all the preceding packets. Other decoders can generate different noise for the same band energies.
- Raw codec and transport sessions retain their original timing. In particular, decoding a packet alone does not apply file edits, and the ordinary AAC `finish()` adds no tail.

## Source and notices

Layer III entropy tables, scalefactors, stereo processing, transforms, filter bank and bit cache are adapted from [mp3dec 0.1.0](https://github.com/raphlinus/mp3dec/tree/cdaaedc5ddff3304b340ef2f16914cc948f32edd/src) (MIT, derived from the CC0 minimp3 implementation). Include [LICENSE-mp3dec](LICENSE-mp3dec) when distributing. The [DSP crate](../wmedia_dsp/LICENSE-mp3dec) carries the same terms for its synthesis kernels. wmedia supplies the native container reader, sample accounting and packet session. The decoder accepts individual Layer III packets and synthesizes f32 without the upstream integer rounding step.
