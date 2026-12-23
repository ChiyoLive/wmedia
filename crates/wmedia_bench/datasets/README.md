# Public encoder test corpus

[中文](README.zh.md) · [Recipe](wmedia-bench.csv) · [Generated lock](wmedia-bench.lock.csv) · [Acceptance protocol](../research/protocols/tracks_protocol.md)

Edit only the recipe. For the main corpus, maintainers generate `wmedia-bench.lock.csv` alongside `wmedia-bench.csv` with `process`. Review and commit both files together. The recipe has 21 fields. The lock repeats them and appends 18 measured fields. Git versions the pair. Keep media out of the repository. Private recordings, local paths and arbitrary URLs are excluded.

## Use the checked-in lock

Run from the repository root with uv and Python 3.14. The script uses the standard library. Both `check` and `report` work offline without a cache. Preparation uses system FFmpeg and curl. YouTube also needs yt-dlp. Check source permissions and [platform terms](https://www.youtube.com/static?template=terms) before downloading.

```sh
C=crates/wmedia_bench/tools/corpus.py
uv run --no-sync python "$C" check
uv run --no-sync python "$C" report --split validation
# Only the three source downloads and six 60 Hz regression clips
uv run --no-sync python "$C" sync --split regression --provider xiph --provider wikimedia
uv run --no-sync python "$C" verify --clip camera720
# Inspect two long windows offline before downloading
uv run --no-sync python "$C" report --clip shaka-apex --clip shaka-driving
```

- Commands use this directory by default. Supply a custom recipe after the command or pass `path/name.lock.csv` to a consumer with `name.csv` beside it. Consumers validate the whole pair before filtering. Missing rows, stale recipes, obsolete analysis versions and split leakage fail.
- Filter with `--split`, `--provider`, `--source-quality`, `--category`, `--content-id` or `--clip`. Repeat an option to accept any of its values. Different options must all match. Without filters the command selects all clips, including long YouTube recordings. Even short windows need the entire source video stream on first use. Preview the selection with `report`.
- `sync` downloads missing renditions, prepares missing clips and checks both hashes. Windows and variants share downloads. Only `sync` and `process` use the network. `verify` rechecks the cached source and final pixels offline. A mismatch stops the command and leaves the lock unchanged.
- `process`, `sync` and `verify` use `--root PATH` first, then the `WMEDIA_CORPUS_DIR` environment variable. If unset or empty, the default is `~/.cache/wmedia/corpus/`. This shared cache survives `cargo clean`. Downloads live under `sources/` and prepared inputs under `clips/<pixel_sha256>/<clip_id>.yuv`.
- Changing the cache directory does not migrate files. To reuse an existing cache, copy both `sources/` and `clips/` from `target/corpus/public-v1/` to the new directory or keep using `--root target/corpus/public-v1`.

The 45 locked clips cover 40 distinct content IDs. A full sync takes about 19.3 GB for the sources and 21.8 GB for the prepared clips.

### Motion development extension

The separate [recipe](motion-dev.csv) and [lock](motion-dev.lock.csv) contain four native 120-frame windows at 25 or 50 Hz. They cover foliage during a pan, moving fine detail, crowds and splashing water. The main development inputs already include platform transcodes. These [Xiph sequences](https://media.xiph.org/video/derf/) add camera motion without another platform download. Count three works. Crowd Run and Ducks share one SVT content ID. Check [SVT conditions, section 2](https://media.xiph.org/video/derf/vqeg.its.bldrdoc.gov/HDTV/SVT_MultiFormat/SVT_MultiFormat_v10.pdf) and source permissions. Unspecified licenses remain unknown.

Choose a candidate before scoring these clips. Report them separately as development evidence and keep the frozen denominator unchanged. Check content overlap across recipes manually. The tools validate one recipe at a time.

```sh
B=crates/wmedia_bench
M="$B/datasets/motion-dev.csv"
uv run --no-sync python "$B/tools/corpus.py" check "$M"
uv run --no-sync python "$B/tools/corpus.py" sync "$M" --split dev
uv run --no-sync python "$B/tools/corpus.py" verify "$M" --split dev
```

Pass `--manifest "$M" --split dev` to `tracks.py`, `confirm.py` and `scorecard.py`. With a custom cache, pass the same `--root` to preparation and both runners. Save both sides of a quality run as `MODE-dev.csv` with stderr in `MODE-dev.log`. Assemble the four-clip comparison with `join_quality.py "$R" --manifest "$M" --mode "$MODE"` in its own output directory. The motion manifest contains only development clips and uses its own controls.

### Continuous GOP development windows

The [recipe](gop-dev.csv) and [lock](gop-dev.lock.csv) select seven new, non-overlapping windows from sources already in development. Each covers about 16 continuous seconds, enough for eight streaming or four recording intervals. Start and drain the encoder once per clip. The seven windows contribute 5,200 frames and no new independent works. Keep their results separate from the 31 main and four motion clips.

| Native fps | Frames per window | Clips |
|---|---:|---|
| 60 | 960 | cdef-dance-long, freedoom-long, mini-metro-long, shaka-apex-long |
| 30 | 480 | ileheart-milk-crown-long |
| 30000/1001 | 480 | quizknock-long |
| 25 | 400 | omuomu-long |

Use the motion commands above with `M="$B/datasets/gop-dev.csv"` and a new output directory. Use the original cache to reuse verified source downloads. The lock supplies frame counts, crop and rate. Pass `--manifest "$M" --split dev` to the Live delay probe too. See the [IDR limits](../research/protocols/tracks_protocol.md#keyframe-intervals).

### Animation and screen development check

The [recipe](animation-screen-dev.csv) and [lock](animation-screen-dev.lock.csv) reserve two fresh AOM inputs for a comparison after the candidate settings are fixed. Use the motion procedure above with `M="$B/datasets/animation-screen-dev.csv"` and a separate output directory. Each window takes the first 120 frames at 1920×1080 with the source frame rate and no crop. Report both results separately. Once inspected, treat both clips as development data. The repository distributes metadata only.

- [Glass Half](https://media.xiph.org/video/aomctc/test_set/b1_syn/GlassHalf_1920x1080p_24p_8bit_420_Copyright.txt) by Ton Roosendaal, © Blender Cloud, 24 fps, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
- [Scene Composition 1](https://media.xiph.org/video/aomctc/test_set/b2_scc/SceneComposition_1.txt), © Yu-Chen Sun, 15 fps, [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/).

### Camera development check

The [recipe](camera-dev.csv) and [lock](camera-dev.lock.csv) add four independent AOM camera sequences. Use the motion commands with `M="$B/datasets/camera-dev.csv"` and a new output directory. Each window covers the first 120 frames at native resolution and frame rate. Freeze the candidate before looking at these results, keep them separate from the motion and long-window scores, and count subsequent runs as development. Only metadata is distributed here.

- [Kristen and Sara](https://media.xiph.org/video/aomctc/test_set/a3_720p/KristenAndSara_1280x720_60_Copyright.txt) by Vidyo, 720p60, public domain.
- [Motorcycle](https://media.xiph.org/video/aomctc/test_set/a2_2k/Motorcycle_1920x1080_30fps_8bit_Copyright.txt) by Neil Birkbeck, 1080p30, [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/).
- [Riverbed](https://media.xiph.org/video/aomctc/test_set/a2_2k/Riverbed_1920x1080p25_Copyright.txt) from Taurus Media Technik, 1080p25. The source lists no copyright or restrictions.
- [World Cup](https://media.xiph.org/video/aomctc/test_set/a2_2k/WorldCup_1920x1080_30p_Copyright.txt) by James Leslie Skinner, 1080p30, [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/). The source notice names BY-SA twice but links to BY. This recipe records the named BY-SA terms.

## Selection and isolation

The [frozen comparison](../research/mac/acceptance.md#what-the-held-out-set-showed) used the eight validation inputs once for ZeroLatency and Live. Use archived measurements for review. Keep the six final test inputs sealed until Recording iteration is complete. For new experiments, restrict media operations to `--split dev` or `--split regression`.

| Split | Sources | Use |
|---|---|---|
| regression | Foreman, SuperTux and wiki editing at two sizes, plus two YouTube works at two sizes | Tune and preserve the [original six input gates](../research/protocols/regression_inputs.md). Report platform renditions separately |
| dev | Games, animation, camera programs, live composites and virtual presenters | Explore algorithms and sweep parameters |
| validation | DOTA2, Euro Truck Simulator 2, Life, Debugging, MountainBike, TreesAndGrass, Starward, Pukey Goddess Shot Trick | Compare shortlisted policies |
| test | Minecraft, Witcher 3, Sniper, Spreadsheet, Slides1, WalkingInStreet | Evaluate a fixed release candidate once per holdout version |

Assign each work to one split before selecting recordings or windows. All encoder modes share the assignment. A `content_id` belongs to one `split`. For example, use `minecraft` for Minecraft recordings by different creators. Use one `group_id` per recording, including reuploads, transcodes, windows, crops and other variants. Assign a unique `clip_id` per measurement. The tool checks IDs and identical hashes. Review related works and edited copies manually.

Variants do not increase the independent source count. Report each clip separately, distinguishing native, transformed and platform inputs. Retire a holdout work once its scores inform a decision. Preparation and content analysis never run the encoder under test. The [shortlist](../research/protocols/source_shortlist.md) records initial proposals. Use the locked recipe for actual windows.

### Clip length

Choose duration by measurement. The split controls eligibility for tuning independently of duration.

- Keep 120 frames for fixed regressions and quick comparisons (2 s at 60 fps, 4 s at 30 fps). Keep short AOM excerpts intact. Never loop or duplicate frames to reach a duration.
- For sustained rate control, choose [10–30 continuous seconds](../research/protocols/public_inputs.md). The main manifest’s long windows contain 600 frames (10 s at 60 fps, 20 s at 30 fps). Run once with `--frames 600`, counting startup and drain once. Longer scene transitions or rate steps can use additional windows in the same split.
- Keep the locked playback rate through encoding and measurement. Use `--format 1280x720@25` for `omuomu` and `--format 1920x1080@30000/1001` for `ikiru` and `quizknock`. Report each duration and cadence separately.

The 600-frame development windows cover driving and Apex highlights by the same presenter (`shaka-driving`, `shaka-apex`), game footage with a virtual presenter (`requiem`) and quiet conversation (`ohka-art`). Keep both SHAKA recordings in development. Reserve `pukey-goddess` for validation with a different presenter and layout.

## Maintain the recipe

| Fields | Meaning |
|---|---|
| `clip_id`, `group_id`, `content_id`, `split` | Clip, recording, underlying work and split. Use lowercase letters, digits, hyphens and underscores for IDs |
| `category`, `tags` | One of game, camera, screen, animation, cgi, avatar, composite or synthetic. Optional semicolon-separated labels such as `hud;text` serve analysis only |
| `provider`, `source_id`, `format_id` | Choose a provider and ID below. Only YouTube requires a single numeric format ID |
| `license`, `source_quality` | Declared license identifier or `unknown`, plus compression history as defined below |
| `start_time_ms`, `frame_count` | Native sampling starts at the first video picture, regardless of audio preroll. Round the start in seconds times the sampling rate up to a frame index. Require exactly this many consecutive frames |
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
| `source_width`, `source_height`, `source_fps`, `source_codec`, `source_pixel_format`, `source_bitrate` | ffprobe first video stream dimensions, average frame rate, codec, pixel format and bitrate in bit/s if available |
| `si_mean`, `si_p95`, `ti_mean`, `ti_p95` | Mean and nearest-rank P95 of FFmpeg siti per-frame values. Exclude the first frame from TI. Single frames have zero TI and duplicate ratio |
| `edge_density` | Fraction of luma pixels with Sobel response of at least 64 |
| `duplicate_frame_ratio`, `scene_cut_count` | Fraction of adjacent pairs with all planes byte-identical, and number of cuts detected by FFmpeg scdet at threshold 10 |
| `luma_mean`, `luma_stddev` | Mean and population standard deviation over all luma samples |
| `analysis_version` | Currently 1. Increment and rebuild the entire lock when changing metric definitions |

Analyze the final encoder input using unexpanded luma code values. SI/TI follow the [FFmpeg filter](https://ffmpeg.org/ffmpeg-filters.html#siti) implementation, informed by [ITU-T P.910](https://www.itu.int/epublications/publication/itu-t-p-910-2023-10-subjective-video-quality-assessment-methods-for-multimedia-applications). Use these descriptors for selection and interpret different resolutions and frame rates separately.

[tracks.py](../research/protocols/public_inputs.md#measuring-supplemental-inputs) requires at least 41 frames. All three modes support `--format WIDTHxHEIGHT@FPS` with an integer or exact fraction and the locked `--frames` count. Rebuild the OpenH264 wrapper for native ZeroLatency runs. Bare heights retain the original six-input protocol.

For a [full development sweep](../research/mac/acceptance.md#history), use `--split dev` in place of filenames, geometry and frame counts. The driver reads the lock, checks each prepared pixel hash and uses the exact rate and length. It never downloads media. Set `--root` or `WMEDIA_CORPUS_DIR` to use a custom cache. With `--keep-going`, point failures are written to stderr and the command returns a nonzero status after the sweep.

```sh
uv run python crates/wmedia_bench/tools/tracks.py live quality --split dev --tools aq-tree-b-rdo-angles --keep-going > live.csv 2> live.log
```
