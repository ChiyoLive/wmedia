# Supplemental capture set

Keep the [six regression inputs](regression_inputs.md) and [acceptance protocol](tracks_protocol.md) unchanged. Use independent captures to check whether decisions generalize. Freeze source selection and clip boundaries before testing a policy. Keep separate source recordings for tuning and evaluation. Adjacent windows and alternate resolutions of a single recording belong to the same split. Once a clip informs tuning, retire it from the holdout.

## Public candidates

[Xiph's Twitch collection](https://media.xiph.org/video/derf/) supplies [Y4M files](https://media.xiph.org/video/derf/twitch/y4m/). The three headers below report 1920×1080 progressive, 60/1, C420jpeg. Each of the first two frames contained 3,110,400 bytes and their hashes differed. The first-frame SHA-256 values below cover the I420 payload only. These are source checks, not full clip hashes or evidence of native cadence throughout. Keep the media local and see the [source notice](https://media.xiph.org/video/derf/twitch/copyright.txt).

| File | Coverage to check | First frame SHA-256 |
|---|---|---|
| CSGO.y4m | Fast camera rotation and fixed HUD | `a72f981d53058c2557f9c60fc51d91db638e1f620b86eaeca99dca3c1f6823de` |
| DOTA2.y4m | Scrolling, small text and particles | `11259b832f44edc383223a9fcf0a6cb71f942aff0bcf4b28e59b499cf2de52fd` |
| EuroTruckSimulator2.y4m | Continuous forward motion and fine detail | `e468586b18677db46fccf5fa69e7fb4b38b0046a38cf13a9e72f785e08f16a9d` |

[Microsoft VCD2](https://github.com/microsoft/VCD) is a source of camera-native portrait recordings. Check the cadence of each candidate individually. The [Screen Content Video Dataset](https://huggingface.co/datasets/nickossaf/Screen-Content-Video) describes 30 fps captures. Keep lower-rate material in separate diagnostic runs. Never convert it to 60 fps by repetition or interpolation.

## Selecting public recordings

Use [publicly retrievable inputs](../../../../datasets/README.md) for new measurements. Choose independent 10–30 second sections of native live program output, including a game, face camera, text overlay and scene switch. For desktop video include small text, scrolling and window movement. For camera footage look for both quiet and detailed moving scenes. Historical measurements on personal captures remain supplemental and are excluded from the public corpus.

Prefer progressive 1920×1080 at 60 fps in SDR. Preserve native rates such as 60000/1001 or 30 fps. Label compressed platform renditions and spatial transforms separately.

## Admission checks

1. Record the provider and source ID, resolution, time base, color metadata, pixel format and known frame drops. Inspect presentation timestamps and frame differences in moving regions. Repeated static UI frames alone do not indicate a capture fault.
2. Record the source digest, exact frame boundaries, conversion command and SHA-256 of the resulting 8-bit I420 bytes. Label scaled variants separately. Preserve source files.
3. Preserve the 120-picture regression protocol. For screening, preselect short windows containing steady and changing content and report each independently. For sustained VBV measurements run the full 10–30 second window with startup and drain counted once. At 60 Hz, five cold starts of 120 pictures each cannot substitute for one 600-picture run. The [measurement](../../../../datasets/README.md#clip-length) determines the length independently of the split.

## Measuring supplemental inputs

`bench.py video enc h264 sweep` accepts `--format WIDTHxHEIGHT@FPS` for all modes. ZeroLatency Baseline needs the standalone OpenH264 wrapper. Use an integer or an exact fraction for FPS. For example, `30000/1001` sets one picture tick to 1001/30000 seconds. Both encoders receive the same visible I420 geometry, playback rate and [maximum IDR interval](tracks_protocol.md#keyframe-intervals). Streaming allows two seconds and recording allows four, rounded down to whole frames. The frame period also controls the Live buffer refill and late-frame count. The rate ladder follows the height (through 720 lines or above). Use `--frames N` for continuous runs of at least 41 pictures. File length must match exactly. Without these options the driver reads 120 pictures at 720p60 or 1080p60. Keep different formats, frame counts and experiments in separate reports with distinct input names. Apply the same relative throughput gate to regression and native inputs. The [long windows](../../../../datasets/README.md#long-windows) supplement the original short clips.

For example, from the workspace root, set D to a local directory of prepared I420 files.

```sh
B=crates/wmedia_bench
cargo build --release --locked -p wmedia_bench --features rayon --bins --example track_bd
python3 "$B/tools/bench.py" video enc h264 sweep recording quality "$D/wide.yuv" --format 2340x1080@30 --tools aq-tree-b-rdo-angles > wide.csv
python3 "$B/tools/bench.py" video enc h264 sweep live quality "$D/continuous1080.yuv" --frames 600 --tools aq-tree-b-rdo-angles > continuous.csv
target/release/examples/track_bd wide.csv
```

## Native rate checks on macOS arm64

Three 120-picture development clips exercise the additional rates. The quality sweep used the [four operating points](tracks_protocol.md), four workers, x264 0.164.3108 31e19f9 and FFmpeg 7.1.1. All 24 streams decoded to 120 pictures. The 12 wmedia reconstructions matched the decoded pixels byte for byte. Live packets passed the one-second buffer check.

| Clip | Mode | FPS | PSNR BD-rate | SSIM dB BD-rate | VMAF BD-rate |
|---|---|---:|---:|---:|---:|
| omuomu | Recording | 25 | +13.318% | +21.548% | +29.543% |
| quizknock | Live | 30000/1001 | −14.688% | +17.359% | −22.637% |
| ikiru | Recording | 30000/1001 | +42.657% | +80.080% | +35.637% |

Positive values mean more bits than x264 at matched quality over the shared range. These short platform transcodes are early diagnostics, measured before the Mac presets existed. Keep them separate from the fixed 60 Hz gates. The Live midpoint screen at 8 Mbps produced median process throughput of 126.63 fps for wmedia and 178.91 fps for x264. All three wmedia stream hashes matched the verified midpoint. The multithreaded x264 ABR hashes varied.

Use the prepared clips from the [locked corpus](../../../../datasets/README.md) and the release build above. Set D to a directory containing the three verified I420 files. If your cache contains older versions, use the paths printed by `corpus.py verify` for this lock.

```sh
T=crates/wmedia_bench/tools/bench.py
python3 "$T" video enc h264 sweep recording quality "$D/omuomu.yuv" --format 1280x720@25 --tools aq-tree-b-rdo-angles > omuomu.csv
python3 "$T" video enc h264 sweep live quality "$D/quizknock.yuv" --format 1920x1080@30000/1001 --tools aq-tree-b-rdo-angles > quizknock.csv
python3 "$T" video enc h264 sweep recording quality "$D/ikiru.yuv" --format 1920x1080@30000/1001 --tools aq-tree-b-rdo-angles > ikiru.csv
python3 "$T" video enc h264 sweep live screen "$D/quizknock.yuv" --format 1920x1080@30000/1001 --tools aq-tree-b-rdo-angles > screen.csv
target/release/examples/track_bd omuomu.csv quizknock.csv ikiru.csv
```

## Picture costs at native rates

Use a quality CSV containing the desired Live or Recording points. Filter it by clip and point first to limit re-encoding. Pass the same tool flags and tuning overrides that produced those streams. The [development baseline](../mac/acceptance.md#history) uses the following combination.

```sh
B=crates/wmedia_bench
uv run python "$B/tools/video/enc/picture_cost.py" quality.csv --split dev --encoder "$E" --mb-tree --b-frames --rdo --angles --details > costs.csv
```

Set `E` to the matching encoder. With `--split`, the tool verifies each requested input against the lock and preserves its frame count and rational rate. Select a custom cache with `--root` or `WMEDIA_CORPUS_DIR`. It checks the Annex B hash against the candidate quality row before reporting bytes. Inter bytes include B pictures. `--details` adds frame counts and arithmetic mean slice QPs by type. P includes disposable P pictures. A missing type has an empty mean. Slice QPs can differ from the final macroblock QPs after AQ.
