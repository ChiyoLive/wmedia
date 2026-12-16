# Public encoder test corpus

[中文](README.zh.md) · [Main manifest](v1.csv) · [YouTube supplement](youtube.csv) · [Acceptance protocol](../results/tracks_protocol.md)

Publish manifests, preparation tools and measurements. Every clip must have a public source. The tool rejects private recordings, local paths, raw input providers and arbitrary URLs. Downloaded media and per-clip locks stay under the ignored `target/corpus/public-v1/` directory.

## Reproduce the regression suite

Use uv with Python 3.14, curl and FFmpeg from the repository root. The baseline uses FFmpeg 7.1.1. Allow about 1.7 GB for three downloads and six prepared clips.

```sh
C=crates/wmedia_bench/tools/corpus.py
uv run --no-sync python "$C" check
uv run --no-sync python "$C" sync regression
uv run --no-sync python "$C" verify camera720
```

Only `sync` and `fetch` access the network. Run `sync` per split. It downloads each rendition once and rechecks existing clips on subsequent runs. Use `--root PATH` before the subcommand to isolate a new version.

| Split | Main sources | Use |
|---|---|---|
| regression | Foreman, SuperTux and wiki editing at two sizes | Tune and preserve the [six original input gates](../results/mac_protocol.md) |
| dev | Future independent public sources | Explore algorithms and sweep parameters |
| validation | DOTA2, Euro Truck Simulator 2, Life, Debugging, MountainBike, TreesAndGrass | Compare shortlisted policies |
| test | Minecraft, Witcher 3, Sniper, Spreadsheet, Slides1, WalkingInStreet | Evaluate a fixed release candidate once per holdout version |

The regression sources and pixels are pinned. The other 12 candidates from the [Xiph AOM archive](https://media.xiph.org/video/aomctc/test_set/) have checked Y4M headers and await full preparation and freezing. Allow about 4.85 GB for downloads and 4.48 GB for decoded clips. Each is 120 frames. Choose [public 10–30 second program excerpts](../results/native_inputs.md) separately to evaluate sustained rate control.

Group by original work before selecting windows. Reuploads, transcodes, different windows and geometric variants share one `group_id` and `split` across providers and encoder modes. The tool checks source IDs and identical hashes. Review edited copies manually. Move validation sources used for tuning into development in the next version. Retire a holdout group once its scores inform a decision. Count variants as one independent source. Report each clip and separate native, transformed and platform-transcoded inputs. Freeze the manifest, encoder commit, configuration and reference versions before scoring.

## CSV fields

| Fields | Meaning |
|---|---|
| `clip_id`, `group_id`, `split` | Unique clip name, original work and intended use |
| `category`, `tags` | One of game, camera, screen, animation, cgi, avatar, composite or synthetic. Optional semicolon-separated labels such as `hud;text` are for analysis only |
| `provider`, `source_id` | Validated pair from the table below. The script builds the URL on a fixed host |
| `format_id`, `license` | One numeric format ID required only for YouTube. Record the stated license identifier or `unknown` |
| `start_time_ms`, `frame_count` | Round the start in seconds times the sampling rate up to a frame index. Require exactly this many consecutive frames |
| `sample_fps`, `fps` | Leave the former blank for strict native cadence. Set it to resample before selecting frames. The latter is encoder playback rate. Both support fractions such as `60000/1001` |
| `crop`, `rotate`, `scale` | Optional even `x:y:width:height` from the top left, then clockwise rotation by 0, 90, 180 or 270 degrees, then scaling to the requested dimensions using none, lanczos, bilinear or bicubic |
| `width`, `height`, `pixel_format` | Final encoder input. Require positive even dimensions and progressive yuv420p. Autorotation is disabled. With `scale=none` dimensions must match after cropping and rotation |
| `source_sha256`, `pixel_sha256` | SHA-256 of the full download and all final packed Y, U, V frames respectively. Both are required when frozen |

For a portrait variant of a 1920×1080 frame, use `crop=320:180:1280:720`, `rotate=90`, `scale=lanczos`, `width=360` and `height=640`. Keep the source group, assign a new clip name and clear the variant's pixel hash before preparation. Variants can exercise subtitle edges, vertical motion and dimensions that require macroblock padding.

| Provider | Example source ID |
|---|---|
| xiph | `foreman_cif.y4m` or `twitch/CSGO.y4m` |
| wikimedia | Original Commons title such as [SuperTux_level_1_all_coins_run.webm](https://commons.wikimedia.org/wiki/File:SuperTux_level_1_all_coins_run.webm) or [Editing_a_table_using_the_visual_editor.webm](https://commons.wikimedia.org/wiki/File:Editing_a_table_using_the_visual_editor.webm) |
| aom | Archive path such as `b1_syn/DOTA2_1920x1080_60_8bit_420.y4m` |
| youtube | Eleven-character video ID such as `HiV4mL3h-eg` |

Respect source permissions and [platform terms](https://www.youtube.com/static?template=terms). For authorized YouTube downloads install yt-dlp and select `--manifest crates/wmedia_bench/datasets/youtube.csv`. The four clips retain historical pixel hashes. The proposed format IDs await download verification. Review changed renditions as a new version if the pixels differ.

## Prepare and freeze

```sh
uv run --no-sync python "$C" fetch aom-dota2
uv run --no-sync python "$C" prepare aom-dota2
# Prepare all splits in the main manifest before freezing
uv run --no-sync python "$C" freeze target/corpus/frozen.csv
uv run --no-sync python "$C" --manifest target/corpus/frozen.csv check --frozen
uv run --no-sync python "$C" --manifest target/corpus/frozen.csv verify aom-dota2
```

`prepare` reads the download cache and writes `clips/CLIP/CLIP.yuv` and `lock.json`. The lock records the recipe, hashes, time base, color metadata and FFmpeg version. Timestamps must be within 1 ms or a quarter frame, whichever is smaller. `freeze` rechecks all clips and writes a new CSV for review. Use `check --frozen` for manifest completeness and `verify` for actual pixels before measuring.

[tracks.py](../results/native_inputs.md#measuring-supplemental-inputs) accepts at least 41 frames at 30 or 60 Hz. Use the printed `--format` for Live and Recording. For ZeroLatency omit `--format` and use the original six regression inputs.
