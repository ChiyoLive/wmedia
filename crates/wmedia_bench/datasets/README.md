# Public test corpus

[中文](README.zh.md) · [Recipe](av.enc.csv) · [Generated lock](av.enc.lock.csv) · [Encoded streams](#encoded-streams) · [Acceptance protocol](../research/video/enc/protocols/tracks_protocol.md)

Choose a table by what the program under test receives. All three cover pictures and sound.

| File | Contents | Tool |
|---|---|---|
| `av.enc.csv`, `av.enc.lock.csv` | Clips, the input of encoders | `tools/common/corpus.py` |
| `av.dec.csv`, `av.dec.lock.csv` | Encoded streams, the input of decoders | `tools/common/streams.py` |
| `av.file.csv`, `av.file.lock.csv` | [Complete files](#complete-files) for discovery, seeking and playback | `tools/common/files.py` |

The three pairs follow the same rules.

- **A person writes the recipe `*.csv`.** It says where the data comes from and labels it, and nothing else.
- **A script writes the lock `*.lock.csv`.** Everything that can be calculated belongs there, such as hashes and frame counts. Never edit it by hand. `process` generates it, and both files are reviewed and committed together.
- **Anybody can prepare the data with only the recipe and the scripts.** Each row names its own source, and everybody can download that source from the internet. Do not point to a local file or to a row of another table, and do not add data that only you can make, such as a stream from your own encoder.
- **A provider and an ID name the source, not a URL.** The scripts build the URL from them. To use another website, add it to the providers in `tools/common/corpus_manifest.py`.
- **Keep one pair per input type.** Use `av.enc.csv` for clips, `av.dec.csv` for packets and `av.file.csv` for whole files. Do not create another CSV for a topic, platform or experiment.

Git versions the tables. Keep media, private recordings and local paths out of the repository.

The next sections describe the clips. [Encoded streams](#encoded-streams) have their own section. The recipe of the clips has 22 fields. Its lock repeats them and appends 22 measured fields. One clip can have both pictures and sound. The [`media`](#pictures-and-sound) column says which tests a clip is for. To run only some clips, [pick them on the command line](#pick-clips-for-a-run).

## Use the checked-in lock

Run from the repository root with uv and Python 3.14. The script uses the standard library. Both `check` and `report` work offline without a cache. Preparation uses system FFmpeg and curl. YouTube also needs yt-dlp. Check source permissions and [platform terms](https://www.youtube.com/static?template=terms) before downloading.

```sh
C=crates/wmedia_bench/tools/common/corpus.py
uv run --no-sync python "$C" check
uv run --no-sync python "$C" report --split validation
# Only the three source downloads and six 60 Hz regression clips
uv run --no-sync python "$C" sync --split regression --provider xiph --provider wikimedia
uv run --no-sync python "$C" verify --clip camera720
# Inspect two long windows offline before downloading
uv run --no-sync python "$C" report --clip shaka-apex --clip shaka-driving
```

- Commands use this directory by default. For local trials you can supply a custom recipe after the command or pass `path/name.lock.csv` to a consumer with `name.csv` beside it. Consumers validate the whole pair before filtering. Missing rows, stale recipes, obsolete analysis versions and split leakage fail.
- Filter with `--split`, `--media`, `--provider`, `--source-quality`, `--category`, `--content-id` or `--clip`. Repeat an option to accept any of its values. Different options must all match. `--media video` and `--media audio` both include clips marked `both`, and the option is given once. Without filters the command selects all clips, including long YouTube recordings. Even short windows need the entire source video stream on first use. Preview the selection with `report`.
- `sync` downloads missing renditions, prepares missing clips and checks both hashes. Windows and variants share downloads. Only `sync` and `process` use the network. `verify` rechecks the cached source and final pixels offline. A mismatch stops the command and leaves the lock unchanged.
- `process`, `sync` and `verify` use `--root PATH` first, then the `WMEDIA_CORPUS_DIR` environment variable. If unset or empty, the default is `~/.cache/wmedia/corpus/`. This shared cache survives `cargo clean`. Downloads live under `sources/` and prepared inputs under `clips/<pixel_sha256>/<clip_id>.yuv` or `clips/<audio_sha256>/<clip_id>.f32`.
- Changing the cache directory does not migrate files. To reuse an existing cache, copy both `sources/` and `clips/` from `target/corpus/public-v1/` to the new directory or keep using `--root target/corpus/public-v1`.

The 115 locked clips cover 90 distinct content IDs. There are 104 clips with pictures and 11 with sound. A full sync takes about 41 GB for the sources and 88 GB for the prepared clips. The sound clips alone take about 0.5 GB.

## Pictures and sound

| `media` | Prepared input | Used by |
|---|---|---|
| `video` | yuv420p pictures | The video tools |
| `audio` | Interleaved stereo 32-bit float at 48 kHz | [tools/audio](../tools/audio/enc/) |
| `both` | Both files, covering the same moment | Either kind of tool, and tests of audio/video sync |

- Video tools skip `audio` clips and audio tools skip `video` clips. A tool that needs sync takes only `both`.
- For `audio`, leave `sample_fps`, `crop`, `rotate`, `scale`, `width`, `height`, `fps` and `pixel_format` blank. `frame_count` counts sample frames at 48 kHz, so 20 seconds are `960000`.
- For `both`, `start_time_ms` and `frame_count` keep their video meaning. The first sample belongs to the first selected picture, whichever stream starts first in the file. Missing sound at the start is filled with silence. `sample_fps` must be blank.
- Sound comes from the first audio stream, with one or two channels. Mono goes to both channels, 3 dB quieter in each. Resampling uses integers, so the hash does not depend on the CPU. Sound that is already stereo at 48 kHz stays unchanged.
- Audio quality tests need `original` or `lossless` sources. A FLAC file alone does not prove that. Treble that stops at a sharp edge, often near 16 kHz, points to an earlier MP3 or AAC version. `source_quality` describes the pictures of a `both` clip.
- There is no sync test yet and no clip marked `both`. The format is ready for them.

## Encoded streams

[`av.dec.csv`](av.dec.csv) lists the inputs of decoder tests. [`av.dec.lock.csv`](av.dec.lock.csv) is its lock. The downloads are in `sources/` of the same cache, the prepared streams in `streams/<stream_sha256>.<codec>`. For sound the right outputs are there too, as `<output_sha256>.s16` and `<mono_sha256>.s16`, for AAC as `<output_sha256>.s24`.

```sh
S=crates/wmedia_bench/tools/common/streams.py
python3 "$S" check                            # compare both tables, works offline
python3 "$S" sync                             # prepare all streams. Downloads about 6.2 GB
python3 "$S" sync --set conformance --stream AUD_MW_E
python3 "$S" sync --codec h265                 # only one format, 0.8 GB
```

| `set`, `codec` | Contents | Right output |
|---|---|---|
| `conformance`, `h264` | All 204 streams of the ITU-T H.264.1 suite | The pictures of the suite |
| `conformance`, `h265` | All 147 streams of the first version of the ITU-T H.265.1 suite, in the profiles Main and Main 10 | What FFmpeg decodes, confirmed by the MD5 of the suite |
| `conformance`, `vp8` | 62 streams from the test data of libvpx | What FFmpeg decodes with libvpx, confirmed by the MD5 of each picture |
| `conformance`, `vp9` | 314 streams from the test data of libvpx, in all profiles | What FFmpeg decodes, confirmed by the MD5 of each picture |
| `conformance`, `av1` | 242 streams from the test data of libaom, in the profile Main | The same |
| `conformance`, `opus` | The 12 [test vectors](https://opus-codec.org/testvectors/) of RFC 8251, 330 seconds in total. They cover all modes, bandwidths and frame lengths, and are also timed | The samples of the suite, which has them for a stereo and for a mono decoder. A sample may differ by one step of 16 bits for stereo and two for mono, because decoders round differently |
| `conformance`, `aac` | 228 streams of the ISO/IEC 14496-26 suite: AAC-LC from 8 to 96 kHz with up to 7.1 channels, HE-AAC v1 and v2 | The waves of the suite, within the limits of the standard. Streams with substituted noise (`al18`, `al19`) are compared by their energy |
| `speed`, `h264` | Five 1080p streams, 480 pictures each: animation, camera at 10 and 40 Mbps, and two games | What FFmpeg decodes |
| `speed`, `h265` | Three streams of the same camera clip, 480 pictures each: 1080p with 8 bits at 10 Mbps, 1080p with 10 bits at 40 Mbps, and 4K with 10 bits at 120 Mbps | What FFmpeg decodes |
| `speed`, `vp8` | Two 8-bit games, 480 pictures each, 1920×1080 and 1280×716 | FFmpeg with libvpx |
| `speed`, `vp9` | 1080p with 8 bits. One 480-picture game and one 263-picture camera stream at 41 Mbps | FFmpeg with libvpx |
| `speed`, `av1` | Three streams, 480 pictures each: the same clip with 10 bits in 1080p at 10 Mbps and 4K at 40 Mbps, and a camera clip in 1080p with 8 bits at 4 Mbps | What FFmpeg decodes |
| `speed`, `aac` | Four more streams of the ISO suite, AAC-LC 5.1 and HE-AAC in stereo, 5.1 and v2, and 60 seconds of sound from each of two game recordings | The waves of the suite. For the recordings what FFmpeg decodes at each check, for `minetest-aac-44k` by its energy |

`train-40m` is [RN5004](https://commons.wikimedia.org/wiki/File:RN5004.webm) by よこくさ, [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/). `manuscript-4m` is [A Rare Glimpse At The NYPL's Sylvia Plath Treasures](https://commons.wikimedia.org/wiki/File:A_Rare_Glimpse_At_The_NYPL%27s_Sylvia_Plath_Treasures.webm) by Gothamist, [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/).

The three game streams reuse development sources. Copy video packets from the preceding keyframe into IVF and keep the original dimensions. The start in the recipe is a seek target, so these windows can overlap the encoder clips. They give no independent validation evidence.

| ID | Source | Seek | License |
|---|---|---:|---|
| `freedoom-vp8` | [Freedoom by CapoFantasma97](https://commons.wikimedia.org/wiki/File:Freedoom_-_Short_gameplay.webm) | 19 s | CC BY-SA 4.0 |
| `mini-metro-vp8` | [Mini Metro by Dinosaur Polo Club](https://commons.wikimedia.org/wiki/File:Mini_Metro-_Three_minutes_on_Hong_Kong.webm) | 83 s | CC BY 3.0 |
| `zero-ad-vp9` | [0 A.D. by PantheraLeo1359531](https://commons.wikimedia.org/wiki/File:0_A.D._-_Gameplay-Test_15052019_Full-HD.webm) | 30 s | CC BY-SA 4.0 |

The following fields describe each recipe.

| Fields | Meaning |
|---|---|
| `stream_id` | Unique name. The conformance streams keep the names of the suite |
| `set` | `conformance` tests correctness. `speed` is also timed |
| `codec` | `h264`, `h265`, `vp8`, `vp9`, `av1`, `aac` or `opus`. VP8, VP9 and AV1 are stored as IVF files, and Opus in the form of its suite, with the length and the final range coder state before each packet. AAC is stored as the AudioSpecificConfig and the packets, each with its length before it as 32 bits, big-endian. It also tells pictures from sound |
| `needs` | A feature that a decoder may lack, such as `picture_size` for sizes that GPUs do not take but software does. It must then refuse the stream. All other streams must decode exactly |
| `provider`, `source_id`, `format_id`, `license` | The source, as for the [clips](#maintain-the-recipe) |
| `members` | Only for a zip or tar.gz archive. The file name of the stream inside, then after a vertical bar that of the right output, if there is one. It has the pictures, or their MD5 as text. Opus needs two, for a stereo and for a mono decoder. AAC has the waves of all channels in the order of our decoder, and for the ISO suite they come from the second archive `referencesWav.zip` |
| `start_time_ms`, `frame_count` | Only to use a part of the source. The part starts at the last keyframe at or before this time and has this many pictures, or packets for sound. Packets are copied, never encoded again |

The size, profile and pixel format are not in the table, because the stream itself tells them. `process` measures the other fields of the lock:

| Generated fields | Calculation |
|---|---|
| `frames` | Pictures decoded by ffprobe, or by the selected FFmpeg decoder for IVF so hidden frames and extra spatial layers count correctly. For sound, samples per channel of the right output, or 1024 for each packet of an AAC excerpt. Blank if FFmpeg does not support the stream either |
| `stream_sha256` | SHA-256 of the prepared stream |
| `output_sha256` | SHA-256 of what a right decoder returns, for video the visible planes of all pictures in output order, for Opus stereo with 16 bits, for AAC all channels interleaved with 24 bits. It never comes from our own decoder. If the suite has only an MD5, FFmpeg decodes the stream, and `process` fails unless the MD5 of its pictures is that of the suite. Blank where the suite has no pictures, which is allowed only together with `needs`, and for a part of an AAC file. FFmpeg decodes that at each check, because its floating-point output differs between machines |
| `mono_sha256` | Only for Opus. SHA-256 of what a mono decoder should return. It has two sides as well, and their average counts. It is not the average of the stereo output if a side has an inverted phase |

To add a stream, write its row and run `process --stream NAME`. It needs FFmpeg and ffprobe and leaves the other rows of the lock as they are. New formats use the same tables with another `codec`.

## Complete files

The file reader gets **exactly the bytes of the original file**, including tags, covers, padding, edits, indexes and all tracks. One row identifies one file. Extracting one member of a public archive is allowed. Never concatenate, trim, normalize, resample, transcode or remux it. A different extension or a new seek target is another test of the same row. Generate short boundary cases, pairs of containers with identical packets and damaged inputs in tests. Keep their construction and expected results with the test code.

### File recipe, version 1

Use UTF-8 CSV with this exact header.

```csv
file_id,group_id,content_id,split,provider,source_id,format_id,member,license,tags
```

| Fields | Meaning |
|---|---|
| `file_id` | Unique stable ID. Use lower-case letters, numbers, underscores and hyphens for IDs and tags. Start with a letter or number. |
| `group_id`, `content_id` | Recording including all its versions, then underlying work. Reuse the IDs and split of the [clip recipe](#maintain-the-recipe) when the source is shared. |
| `split` | `dev` for development or `regression` for known problems. Keep `validation` and `test` closed to routine runs, even when named directly. |
| `provider`, `source_id`, `format_id`, `member` | Use the provider registry. Leave unused fields empty. One archive member identifies one complete file. Use an unambiguous member name. |
| `license`, `tags` | License identifier or `unknown`, then optional distinct labels separated by semicolons. A tag such as `cover` helps select cases. It never decides the expected result. |

Check the complete pair before selection. One recording belongs to one work, one work to one split. Check source keys and full file hashes against the clip lock. For archives distinguish members, even if they share a URL. Reject duplicates in the file table. The decoder table has no work IDs or splits. Check shared sources and hashes where possible and review related encodes by hand. Reusing a public vector or recording gives no independent holdout evidence.

### File lock, version 1

Repeat the recipe columns and append the following fields in order. The analysis version changes when a measurement changes meaning. Keep integer ticks or reduced rational seconds. Never fill in unknown values with zero. Use empty CSV fields and JSON `null` for unknowns.

| Fields | Meaning |
|---|---|
| `file_sha256`, `file_bytes` | SHA-256 and size of the complete input, after archive extraction. |
| `container`, `media` | Recognize by bytes. For example, M4A is MP4. Use `audio`, `video` or `both` based on timed tracks. |
| `audio_tracks`, `video_tracks`, `other_tracks`, `attachments` | Count each stream once, including formats wmedia cannot play. Attached pictures and attachment streams go in the last column. |
| `start`, `duration`, `index` | Probe observations in seconds and independently confirmed index type if known. Neither the presence of an index nor a probe's reported length proves accurate seeking or sample counts. |
| `tracks_json` | Ordered array of streams, each with kind, codec, stream ordinal, container ID where available, profile, time base, start and duration in ticks, language and disposition. For sound keep rate, channels, layout and known bit depth. Probe observations can differ from the codec core and PCM output. |
| `reference_json` | Independent checks keyed by stream ordinal. For lossless audio store the sample frame count, representation and hash of interleaved samples in source channel order at the source rate. Leave checks without a reliable reference out. |
| `analysis_version` | `1` for these rules. JSON fields use sorted keys, compact separators and no non-finite values. |

**Acceptance.** Keep capability, errors, read ranges, first valid PCM, scan, seek, memory and speed in results. Check each track independently. Compare lossless samples after conversion to planar f32. Use official vectors or known marker positions and per-codec tolerances for lossy sound. Never make the output of the decoder under test a permanent reference. Use its sequential output to check random access, replay and window boundaries separately. Count sample frames per channel. Intersect the decoded block, the valid range and the seek target as half-open intervals in the output clock. Never trim from an estimated duration. Report unavailable checks separately from passes.

Only explicit preparation may download media. Share the existing [cache](#use-the-checked-in-lock), including sources already fetched for encoding or decoding. Check the size and hash of every selected file before measuring. Offline inspection of the tables needs no media.

The first dev set has 20 sound files, two MP4 files with both tracks (including a late audio start) and one video-only WebM. The 23 files occupy 33,664,661 bytes. Four have attached pictures. Sources include [Mozilla](https://github.com/mozilla/gecko-dev/tree/5836a062726f715fda621338a17b51aff30d0a8c/dom/media/test), [Web Platform Tests](https://github.com/web-platform-tests/wpt/tree/4ad746aa56904f76f7ae069c404c66de1e30564d/media), [three sound effects and their credits](https://github.com/ArtskydJ/test-audio#credits), [Martijn van Beurden's FLAC test files](https://github.com/ietf-wg-cellar/flac-test-files), VCSL and the ISO AAC suite. The repository contains only metadata. Check the individual terms before redistribution.

```sh
F=crates/wmedia_bench/tools/common/files.py
uv run --no-sync python "$F" check
uv run --no-sync python "$F" report --media both
uv run --no-sync python "$F" sync --split dev --media audio
uv run --no-sync python "$F" verify --file speech-wav --file bipbop-late
```

Select at least one file or split for media access. `--media audio` and `--media video` include mixed files. Combine with `--codec` to require that codec on the matching track. Use `--media both` for mixed files only. Repeat filters to include alternatives. `sync` hard-links each verified source into `files/<file_sha256>`, copying when necessary. For maintainers, `process --file ID` updates one record and `process --split dev` rebuilds this set (FFmpeg and ffprobe n9.1-63-g97bfcd7fe3). It hashes lossless interleaved little-endian f32 and identifies FLAC seek tables by metadata block. Unknown indexes stay blank.

## Pick clips for a run

Preparation uses `corpus.py --clip` and `streams.py --stream`. Every [benchmark](../tools/bench.py) uses repeatable `--input ID`. Raw clips can also be selected with `--split dev` or `--split regression`. Encoded streams use `--set speed` or `--set conformance`. If you specify both names and a group, every name must belong to the group. The runner verifies only the selected inputs and refuses an empty selection. Routine measurements exclude holdouts. Historical reports need no media cache.

```sh
B=crates/wmedia_bench
uv run --no-sync python "$B/tools/common/corpus.py" sync --clip shields --clip ducks
python3 "$B/tools/bench.py" video enc h264 quality --mode live --input shields --input ducks
python3 "$B/tools/bench.py" video enc h264 screen --mode live --input shields --input ducks --output target/live-pair
python3 "$B/tools/bench.py" audio enc aac check --input synthetic
```

To choose by content, list the candidates with `corpus.py report` and its filters, such as `--category camera`. State which clips a result covers. Two pass counts are comparable only if they use the same clips. A partial run cannot certify a whole split.

## Public encoder comparison

The `comparison` split is reserved for [the H.264 study](../research/video/enc/protocols/encoder_comparison.md) of frozen encoders. Keep these measurements out of preset tuning and release acceptance.

The main set has 28 distinct works from Wikimedia Commons. The first tag assigns each to one of seven groups of four. The recipe preserves dimensions and frame cadence. Each window covers about 10 seconds, for a total of 8,890 pictures. Nineteen clips are 1080p and nine are 720p. Eighteen are platform renditions and ten are other lossy sources. Scores measure loss relative to these decoded inputs. Two additional windows, `dean-baker-extended` and `wing-it-extended`, cover 40 seconds each without overlap. Count them separately when measuring parallelism across GOPs.

```sh
C=crates/wmedia_bench/tools/common/corpus.py
uv run --no-sync python "$C" report --split comparison
uv run --no-sync python "$C" sync --split comparison
uv run --no-sync python "$C" verify --split comparison
```

Allow 4.4 GB for the 28 source files and 26.8 GB for all 30 I420 windows. Preparation needs VP8, VP9 and AV1 software decoding. See the [works, credits and licenses](../research/video/enc/protocols/encoder_comparison.md#sources). Only the recipe, lock and measurements belong in Git.

## Notes on some development clips

### Long windows

Seven clips whose names end in `-long` each cover about 16 continuous seconds, enough for eight streaming or four recording intervals. They come from recordings that already have a short clip in dev and do not overlap it. They add 5,200 frames and no new works. The encoder starts and drains once per clip. See the [IDR limits](../research/video/enc/protocols/tracks_protocol.md#keyframe-intervals).

| Native fps | Frames per window | Clips |
|---|---:|---|
| 60 | 960 | cdef-dance-long, freedoom-long, mini-metro-long, shaka-apex-long |
| 30 | 480 | ileheart-milk-crown-long |
| 30000/1001 | 480 | quizknock-long |
| 25 | 400 | omuomu-long |

### Game camera motion

The video development set grew from 38 to 50 clips. The 12 additional windows cover eight games, including three new works. Each uses 600 consecutive frames at native 1920×1080 and 60 fps. We inspected the source motion and previews before encoding. Windows from the same recording do not overlap. Count them separately for regression checks and group them by `content_id` when assessing generalization.

| Game | Clip IDs | What to compare |
|---|---|---|
| CS:GO | `csgo-turn`, `csgo-hold` | Rapid view changes and a steadier view with a fixed HUD |
| 0 A.D. | `zero-ad-pan`, `zero-ad-base` | Map scrolling and a mostly stationary base |
| CarX Street | `carx-drift`, `carx-start` | Drifting and accelerating with a third-person camera |
| GTA V | `shaka-driving-chase`, `shaka-driving-turn` | Driving and turning under a live overlay |
| Apex Legends | `shaka-apex-combat` | Combat, camera movement and a face camera |
| Freedoom | `freedoom-turn` | First-person turns in corridors |
| EXVS | `exvs-combat` | Moving targets, particles and camera changes |
| Total War: Pharaoh | `pharaoh-battle` | A camera moving across a battle |

The [Xiph CS:GO recording](https://media.xiph.org/video/derf/twitch/y4m/CSGO.y4m) is about 11.2 GB and shared by both windows. See the [recording and underlying rights notice](https://media.xiph.org/video/derf/twitch/copyright.txt). The recipe leaves its overall license and compression history unknown. [Total War's gameplay showcase](https://commons.wikimedia.org/wiki/File:Total_War-_PHARAOH_-_High_Tide_Gameplay_Showcase.webm) is [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/). The [CarX Street recording](https://www.youtube.com/watch?v=YyB8VM0QyWA) uses video-only rendition 299 with unknown license. The other five games reuse existing development sources. Store only the recipe and lock in Git.

See the [motion measurements](../research/video/enc/common/motion_search.md#game-camera-motion) for the independent horizontal displacement check. SI and TI in the lock do not measure displacement.

### Sources and licenses

The clips below use the first 120 frames or a 120-frame window at the native size and rate. The repository distributes metadata only.

- Blue Sky, Shields, Crowd Run and Ducks are [Xiph sequences](https://media.xiph.org/video/derf/) with camera motion and fine detail. Crowd Run and Ducks share one SVT content ID. Check [SVT conditions, section 2](https://media.xiph.org/video/derf/vqeg.its.bldrdoc.gov/HDTV/SVT_MultiFormat/SVT_MultiFormat_v10.pdf) and the source permissions. Unspecified licenses remain unknown.
- [Glass Half](https://media.xiph.org/video/aomctc/test_set/b1_syn/GlassHalf_1920x1080p_24p_8bit_420_Copyright.txt) by Ton Roosendaal, © Blender Cloud, 24 fps, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
- [Scene Composition 1](https://media.xiph.org/video/aomctc/test_set/b2_scc/SceneComposition_1.txt), © Yu-Chen Sun, 15 fps, [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/).
- [Kristen and Sara](https://media.xiph.org/video/aomctc/test_set/a3_720p/KristenAndSara_1280x720_60_Copyright.txt) by Vidyo, 720p60, public domain.
- [Motorcycle](https://media.xiph.org/video/aomctc/test_set/a2_2k/Motorcycle_1920x1080_30fps_8bit_Copyright.txt) by Neil Birkbeck, 1080p30, [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/).
- [Riverbed](https://media.xiph.org/video/aomctc/test_set/a2_2k/Riverbed_1920x1080p25_Copyright.txt) from Taurus Media Technik, 1080p25. The source lists no copyright or restrictions.
- [World Cup](https://media.xiph.org/video/aomctc/test_set/a2_2k/WorldCup_1920x1080_30p_Copyright.txt) by James Leslie Skinner, 1080p30, [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/). The source notice names BY-SA twice but links to BY. This recipe records the named BY-SA terms.

### Sound clips

Long recordings use their loudest 20 seconds on a 20-second grid. `tears-dialogue` is a stretch of film dialogue instead, and the instrument samples start at the beginning. The windows were fixed before any encoder ran on them.

| Split | Clips |
|---|---|
| dev | sintel-sound, bunny-sound, goldberg-piano, flag-nebula, triangle-roll, harpsichord |
| validation | tears-sound, tears-dialogue, beethoven-quartet, los-polacos, tambourine-roll |

- [Sintel](https://durian.blender.org/), [Big Buck Bunny](https://peach.blender.org/) and [Tears of Steel](https://mango.blender.org/), © Blender Foundation, soundtracks from [media.xiph.org](https://media.xiph.org/), [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/).
- [Open Goldberg Variations](https://archive.org/details/OpenGoldbergVariations), Variation 1, played by Kimiko Ishizaka, [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/).
- [Flag Nebula](https://archive.org/details/AdhesionNewFolder) by Adhesion from the album New Folder, [CC BY 2.5](https://creativecommons.org/licenses/by/2.5/).
- [Los Polacos](https://archive.org/details/OrquestaDePerros-RolesYOficios) by Orquesta de Perros from the album Roles y Oficios, [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/).
- Beethoven, String Quartet No. 6, first movement, by the Musopen String Quartet, from the [Musopen collection](https://archive.org/details/MusopenCollectionAsFlac), public domain.
- Triangle, harpsichord and tambourine from the [Versilian Community Sample Library](https://github.com/sgossner/VCSL), CC0 1.0.

There is no game recording with lossless sound yet. The loud film scenes stand in for it.

## Selection and isolation

The [frozen comparison](../research/video/enc/mac/acceptance.md#what-the-held-out-set-showed) used the eight validation inputs once for ZeroLatency and Live. Use archived measurements for review. Keep the six final test inputs sealed until Recording iteration is complete. For tuning, restrict media operations to `--split dev` or `--split regression`.

| Split | Sources | Use |
|---|---|---|
| regression | Foreman, SuperTux and wiki editing at two sizes, plus two YouTube works at two sizes | Tune and preserve the [original six input gates](../research/video/enc/protocols/regression_inputs.md). Report platform renditions separately |
| dev | Games, animation, camera programs, live composites and virtual presenters | Explore algorithms and sweep parameters |
| comparison | Calls, desktop applications, action games, games with interfaces, animation, detailed footage and composites | Compare frozen encoders with `study` |
| validation | DOTA2, Euro Truck Simulator 2, Life, Debugging, MountainBike, TreesAndGrass, Starward, Pukey Goddess Shot Trick | Compare shortlisted policies |
| test | Minecraft, Witcher 3, Sniper, Spreadsheet, Slides1, WalkingInStreet | Evaluate a fixed release candidate once per holdout version |

Assign each work to one split before selecting recordings or windows. All encoder modes share the assignment. A `content_id` belongs to one `split`. For example, use `minecraft` for Minecraft recordings by different creators. Use one `group_id` per recording, including reuploads, transcodes, windows, crops and other variants. Assign a unique `clip_id` per measurement. The tool checks IDs and identical hashes. Review related works and edited copies manually.

Variants do not increase the independent source count. Report each clip separately, distinguishing native, transformed and platform inputs. Retire a holdout work once its scores inform a decision. Preparation and content analysis never run the encoder under test. The [shortlist](../research/video/enc/protocols/source_shortlist.md) records initial proposals. Use the locked recipe for actual windows.

### Clip length

Choose duration by measurement. The split controls eligibility for tuning independently of duration.

- Keep 120 frames for fixed regressions and quick comparisons (2 s at 60 fps, 4 s at 30 fps). Keep short AOM excerpts intact. Never loop or duplicate frames to reach a duration.
- For sustained rate control, choose [10–30 continuous seconds](../research/video/enc/protocols/public_inputs.md). Several dev clips contain 600 frames (10 s at 60 fps, 20 s at 30 fps). Run once with `--frames 600`, counting startup and drain once. Longer scene transitions or rate steps can use additional windows in the same split.
- Keep the locked playback rate through encoding and measurement. Use `--format 1280x720@25` for `omuomu` and `--format 1920x1080@30000/1001` for `ikiru` and `quizknock`. Report each duration and cadence separately.

The 600-frame development windows cover driving and Apex highlights by the same presenter (`shaka-driving`, `shaka-apex`), game footage with a virtual presenter (`requiem`) and quiet conversation (`ohka-art`). Keep both SHAKA recordings in development. Reserve `pukey-goddess` for validation with a different presenter and layout.

## Maintain the recipe

| Fields | Meaning |
|---|---|
| `clip_id`, `group_id`, `content_id`, `split` | Clip, recording, underlying work and split. Use lowercase letters, digits, hyphens and underscores for IDs |
| `media` | `video`, `audio` or `both`. See [pictures and sound](#pictures-and-sound) |
| `category`, `tags` | With a picture, one of game, camera, screen, animation, cgi, avatar, composite or synthetic. For `audio`, one of music, speech, percussion, game, composite or synthetic. Optional semicolon-separated labels such as `hud;text` serve analysis only |
| `provider`, `source_id`, `format_id` | Choose a provider and ID below. Only YouTube requires a single numeric format ID |
| `license`, `source_quality` | Declared license identifier or `unknown`, plus compression history as defined below |
| `start_time_ms`, `frame_count` | Native sampling starts at the first video picture, regardless of audio preroll. Round the start in seconds times the sampling rate up to a frame index. Require exactly this many consecutive frames. For `audio` both count from the first sample |
| `sample_fps`, `fps` | Leave the first blank for strict native cadence. Set it to resample before selecting frames. The second is encoder playback rate. Both accept fractions |
| `crop`, `rotate`, `scale` | Optional even `x:y:width:height` from the top left, then clockwise rotation by 0, 90, 180 or 270 degrees, then scaling with none, lanczos, bilinear or bicubic |
| `width`, `height`, `pixel_format` | Final progressive yuv420p input. Even dimensions of at least 4. Autorotation is disabled. With `scale=none` dimensions must match after cropping and rotation |

Choose `original` for confirmed uncompressed originals, `lossless` for verified lossless preservation of the original pixels, `lossy` for known lossy encodes, `platform` for platform transcodes and `unknown` for uncertain histories. A Y4M extension alone cannot establish compression history.

| Provider | Example source ID |
|---|---|
| xiph | `foreman_cif.y4m` or `twitch/CSGO.y4m` |
| wikimedia | Original Commons title such as [SuperTux_level_1_all_coins_run.webm](https://commons.wikimedia.org/wiki/File:SuperTux_level_1_all_coins_run.webm) or [Editing_a_table_using_the_visual_editor.webm](https://commons.wikimedia.org/wiki/File:Editing_a_table_using_the_visual_editor.webm) |
| aom | [Archive](https://media.xiph.org/video/aomctc/test_set/) path such as `b1_syn/DOTA2_1920x1080_60_8bit_420.y4m` |
| youtube | Eleven-character video ID such as `HiV4mL3h-eg` |
| xiph-film | Soundtrack of an open film on [media.xiph.org](https://media.xiph.org/), such as `sintel/sintel-master-st.flac` |
| archive | [Internet Archive](https://archive.org/) item and file, FLAC or WAV for sound, MP4 or MKV for streams. Uploaders declare the license, so confirm that the uploader is the artist or label |
| vcsl | WAV path in the [Versilian Community Sample Library](https://github.com/sgossner/VCSL), pinned to one commit |
| itu | Archive of the [H.264.1 suite](https://www.itu.int/wftp3/av-arch/jvt-site/draft_conformance/) such as `AVCv1/AUD_MW_E.zip`. For streams |
| blender | Path on [download.blender.org](https://download.blender.org/) below `demo/movies/`. For streams |
| libvpx, libaom | File in the test data of the project. The list of MD5 values next to it is downloaded too. For streams |
| opus | Archive with the [Opus test vectors](https://opus-codec.org/testvectors/), `opus_testvectors-rfc8251.tar.gz`. For streams |
| iso | The archive `compressedMp4.zip` of the [AAC conformance streams](https://standards.iso.org/iso-iec/14496/-26/ed-2/en/). Only the files in `members` are downloaded, not the whole archive. For streams |
| jellyfin-test | File in the [Jellyfin test videos](https://repo.jellyfin.org/test-videos/). For streams |
| jellyfin | File in the [Jellyfish mirror](https://repo.jellyfin.org/archive/jellyfish/media/) such as `jellyfish-40-mbps-hd-h264.mkv`. For streams |

Commons titles may also end in `.flac` or `.wav`.

## Update the lock

Maintainers also need ffprobe. The analysis baseline uses FFmpeg 7.1.1. Timestamps must be within 1 ms or a quarter frame, whichever is smaller.

```sh
# Update or add a clip, retaining other matching locked rows
uv run --no-sync python "$C" process --clip camera720
# Generate the initial lock or rebuild after an analysis version change
uv run --no-sync python "$C" process
uv run --no-sync python "$C" check
```

Only `process` writes the lock. It reuses source downloads and decodes and analyzes the selected clips again. The complete file must pass validation before atomic replacement. Review sources, hash changes and group assignments. Never edit measured values by hand.

| Generated fields | Calculation |
|---|---|
| `source_sha256`, `pixel_sha256` | SHA-256 over the full download and all final packed Y, U, V frames respectively |
| `audio_sha256` | SHA-256 over the prepared sound |
| `source_audio_codec`, `source_sample_rate`, `source_channels` | ffprobe first audio stream |
| `source_width`, `source_height`, `source_fps`, `source_codec`, `source_pixel_format`, `source_bitrate` | ffprobe first video stream dimensions, average frame rate, codec, pixel format and bitrate in bit/s if available |
| `si_mean`, `si_p95`, `ti_mean`, `ti_p95` | Mean and nearest-rank P95 of FFmpeg siti per-frame values. Exclude the first frame from TI. Single frames have zero TI and duplicate ratio |
| `edge_density` | Fraction of luma pixels with Sobel response of at least 64 |
| `duplicate_frame_ratio`, `scene_cut_count` | Fraction of adjacent pairs with all planes byte-identical, and number of cuts detected by FFmpeg scdet at threshold 10 |
| `luma_mean`, `luma_stddev` | Mean and population standard deviation over all luma samples |
| `analysis_version` | Currently 1. Increment and rebuild the entire lock when changing metric definitions |

Fields for a missing picture or missing sound stay blank.

Analyze the final encoder input using unexpanded luma code values. SI/TI follow the [FFmpeg filter](https://ffmpeg.org/ffmpeg-filters.html#siti) implementation, informed by [ITU-T P.910](https://www.itu.int/epublications/publication/itu-t-p-910-2023-10-subjective-video-quality-assessment-methods-for-multimedia-applications). Use these descriptors for selection and interpret different resolutions and frame rates separately.

[`bench.py video enc h264 sweep`](../research/video/enc/protocols/public_inputs.md#measuring-supplemental-inputs) requires at least 41 frames. All three modes support `--format WIDTHxHEIGHT@FPS` with an integer or exact fraction and the locked `--frames` count. Use the OpenH264 wrapper for ZeroLatency Baseline. Bare heights retain the original six-input protocol.

For a [full development sweep](../research/video/enc/mac/acceptance.md#history), use `--split dev` in place of filenames, geometry and frame counts. The driver reads the lock, checks each prepared pixel hash and uses the exact rate and length. It never downloads media. Set `--root` or `WMEDIA_CORPUS_DIR` to use a custom cache. With `--keep-going`, point failures are written to stderr and the command returns a nonzero status after the sweep.

```sh
uv run python crates/wmedia_bench/tools/bench.py video enc h264 sweep live quality --split dev --tools aq-tree-b-rdo-angles --keep-going > live.csv 2> live.log
```
