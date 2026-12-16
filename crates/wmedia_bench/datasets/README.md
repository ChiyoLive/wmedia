# H.264 input selection

[中文](README.zh.md) · [Draft manifest](v1.csv) · [Acceptance protocol](../results/tracks_protocol.md)

The first 16 clips have pinned I420 hashes. The next 12 rows propose independent sources from the [Xiph AOM archive](https://media.xiph.org/video/aomctc/test_set/). Their Y4M headers were checked. The inputs still need full preparation and review. The selection borrows the natural, synthetic and screen categories from [AOM common test conditions](https://aomedia.org/docs/CWG-F384o_AV2_CTC_v8.pdf). It is a custom subset.

| Split | Sources | Use |
|---|---|---|
| regression | Foreman, SuperTux and wiki editing at two sizes, six local captures, two YouTube works at two sizes | Reproduce history and tune. Preserve the [old six input gates](../results/mac_protocol.md) |
| dev | Future development footage | Explore algorithms and sweep parameters freely |
| validation | DOTA2, Euro Truck Simulator 2, Life, Debugging, MountainBike, TreesAndGrass | Compare shortlisted policies with the baseline |
| test | Minecraft, Witcher 3, Sniper, Spreadsheet, Slides1, WalkingInStreet | Evaluate a fixed release candidate once per holdout version |

Group by the original work or recording session **before** choosing clips. Reuploads, alternative encodes, different crops, resolutions and time ranges stay together. Reuse the same group across providers. Check provenance manually. The script detects repeated source IDs and identical hashes but cannot recognize edited copies. Keep one assignment across all encoder modes. A validation source used for tuning moves to development on the next version. Retire a test group as soon as its scores inform a decision. An open manifest is a procedural holdout. A separate maintainer can keep the final manifest private when stronger separation is needed.

The AOM selections are 120 consecutive frames each, two seconds at 60 Hz or four seconds at 30 Hz. They cannot establish sustained rate control. Add independent 10–30 second native composite streams with HUD, camera and scene changes before judging Live generalization. Preserve the [capture guidelines](../results/native_inputs.md). Report camera originals, resampled diagnostics, compressed platform inputs and local captures separately. Keep one setting per mode and report every clip. Freeze the encoder commit, configuration, source manifest and reference versions before scoring.

## Usage

From the repository root use Python 3.14 through uv. The tool uses the standard library. FFmpeg with the showinfo filter prepares media. Remote acquisition is optional and uses curl or an installed yt-dlp executable. No network access occurs during check, prepare, freeze or verify.

```sh
B=crates/wmedia_bench
C="$B/tools/corpus.py"
uv run --no-sync python "$C" check
uv run --no-sync python "$C" prepare camera720 --input target/rdo/camera720.yuv
uv run --no-sync python "$C" verify camera720
```

Use [the original preparation instructions](../results/mac_protocol.md) for legacy I420 files. Local recordings and previously obtained YouTube copies also use `prepare CLIP --input PATH`. Run `prepare` once per clip. Each remote fetch is explicit and downloads one complete source. The twelve proposed Y4M sources total about 4.85 GB before extraction. Keep source files and local locks outside Git.

```sh
uv run --no-sync python "$C" fetch aom-dota2
uv run --no-sync python "$C" prepare aom-dota2
# After preparing all selected unpinned clips
uv run --no-sync python "$C" freeze target/corpus/frozen.csv
uv run --no-sync python "$C" --manifest target/corpus/frozen.csv check --frozen
uv run --no-sync python "$C" --manifest target/corpus/frozen.csv verify aom-dota2
```

For authorized YouTube downloads, `fetch CLIP --format-id ID` selects one numeric video format. Use the actual available ID for the required rendition. Never assume a given ID or a stable platform transcode. Follow [YouTube's terms](https://www.youtube.com/static?template=terms) and the source permissions. An existing local copy needs no download. A different pixel hash requires review and a new dataset version.

## Manifest and cache

- `clip_id` names a measurement. `group_id` identifies the underlying work. `category` labels content. `provider` selects a pre-cut `i420`, a `local` recording, an `aom` Y4M path or a `youtube` video. `source_id` is an alias, relative archive path or video ID. `format_id` is an optional exact YouTube rendition.
- Times in milliseconds define a half-open interval on the nominal display grid. Round both endpoints up to frame indices using exact rational `fps`. Verify timestamps against this grid within 1 ms or a quarter frame, whichever is smaller. Validate progressive I420 input at the declared `width` and `height`. No scaling, rotation, frame conversion or interpolation. Legacy raw inputs must already match exactly.
- `prepare` writes `target/corpus/v1/clips/CLIP/CLIP.yuv` and a local `lock.json` containing source and pixel hashes, frame boundaries and decoding metadata. Use `--root PATH` before the command for another version. The cache never replaces an existing clip. Do not mix versions.
- `freeze` checks local inputs, carries forward existing pins for absent recordings and emits a new CSV. Review and version that CSV. `check --frozen` requires a complete set of pins. `verify` checks actual bytes before benchmarking. A hash covers all packed frames. Use the printed format and length with [tracks.py](../results/native_inputs.md#measuring-supplemental-inputs). Separate different frame rates, dimensions and lengths. The current driver accepts 30 and 60 Hz. Fractional rates need separate support.
- The printed `--format` option applies to Live and Recording. For ZeroLatency use the original six 60 Hz inputs without `--format`. The driver infers dimensions from their filename suffixes.
