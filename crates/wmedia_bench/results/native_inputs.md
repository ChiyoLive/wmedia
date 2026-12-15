# Supplemental capture set

Keep the [six regression inputs](mac_protocol.md) and [acceptance protocol](tracks_protocol.md) unchanged. Use independent captures to check whether decisions generalize. Freeze source selection and clip boundaries before testing a policy. Keep separate source recordings for tuning and evaluation. Adjacent windows and alternate resolutions of a single recording belong to the same split. Once a clip informs tuning, retire it from the holdout.

## Public candidates

[Xiph's Twitch collection](https://media.xiph.org/video/derf/) supplies [Y4M files](https://media.xiph.org/video/derf/twitch/y4m/). The three headers below report 1920×1080 progressive, 60/1, C420jpeg. Each of the first two frames contained 3,110,400 bytes and their hashes differed. The first-frame SHA-256 values below cover the I420 payload only. These are source checks, not full clip hashes or evidence of native cadence throughout. Keep the media local and see the [source notice](https://media.xiph.org/video/derf/twitch/copyright.txt).

| File | Coverage to check | First frame SHA-256 |
|---|---|---|
| CSGO.y4m | Fast camera rotation and fixed HUD | `a72f981d53058c2557f9c60fc51d91db638e1f620b86eaeca99dca3c1f6823de` |
| DOTA2.y4m | Scrolling, small text and particles | `11259b832f44edc383223a9fcf0a6cb71f942aff0bcf4b28e59b499cf2de52fd` |
| EuroTruckSimulator2.y4m | Continuous forward motion and fine detail | `e468586b18677db46fccf5fa69e7fb4b38b0046a38cf13a9e72f785e08f16a9d` |

[Microsoft VCD2](https://github.com/microsoft/VCD) is a source of camera-native portrait recordings. Check the cadence of each candidate individually. The [Screen Content Video Dataset](https://huggingface.co/datasets/nickossaf/Screen-Content-Video) describes 30 fps captures. Keep lower-rate material in separate diagnostic runs. Never convert it to 60 fps by repetition or interpolation.

## Optional private captures

Prioritize one 30-second program output from ChiyoCast or an equivalent compositor. Include a game, face camera, text overlay and a scene switch. Keep the original video without uploading it to a streaming service. Use mock notifications and text. Omit audio and sensitive information. Keep private sources outside Git.

| Additional recording | Suggested 20–30 second sequence |
|---|---|
| Camera only | Hold still, speak, turn, raise a hand across the face, then settle. Keep hair and fabric visible. Repeat in low light if available. |
| Desktop | Show small code and mixed-language text, then scroll slowly and quickly, drag a window and stop. |
| Game only | Hold the view, pan through fine detail, turn rapidly, trigger effects and return to a static HUD. |

Prefer native progressive 1920×1080 at 60 fps in SDR, with no scaling or frame generation. A genuine 1280×720 capture is useful but optional. Preserve the original timing of 60000/1001 or 30 fps sources and report them separately. Prefer raw or lossless capture when practical. Label lossy inputs and keep them in a separate end-to-end comparison. Do not re-encode before ingestion.

## Admission checks

1. Record capture device or URL, source resolution and time base, color metadata, pixel format, recorder settings, and any dropped frames. Inspect presentation timestamps and frame differences in moving regions. Repeated static UI frames alone do not indicate a capture fault.
2. Record the source digest, exact frame boundaries, conversion command and SHA-256 of the resulting 8-bit I420 bytes. Label scaled variants separately. Preserve source files.
3. The current driver expects 120 consecutive frames at 60 Hz. For screening, preselect windows containing steady and changing content and report each independently. A series of cold starts cannot measure continuous VBV behavior. Reserve the full take for a continuous run with startup and drain counted once.

## Measuring supplemental inputs

`tools/tracks.py` accepts `--format WIDTHxHEIGHT@FPS` for Live and Recording. Both encoders receive the same visible I420 geometry, 30 or 60 Hz playback rate and GOP limit of 60 pictures. The rate ladder follows the height (through 720 lines or above). Use `--frames N` for continuous runs of at least 41 pictures. File length must match exactly. Without these options the existing 120-picture 720p60 and 1080p60 protocol is unchanged. Keep different formats, frame counts and experiments in separate reports with distinct input names. The original 60 fps acceptance gates apply to the regression suite.

For example, from the workspace root, set D to a local directory of prepared I420 files.

```sh
B=crates/wmedia_bench
cargo build --release --locked -p wmedia_bench --features rayon --bins --example track_bd
python3 "$B/tools/tracks.py" recording quality "$D/wide.yuv" --format 2340x1080@30 --tools aq-tree-b-rdo-angles > wide.csv
python3 "$B/tools/tracks.py" live quality "$D/continuous1080.yuv" --frames 600 --tools aq-tree-b-rdo-angles > continuous.csv
target/release/examples/track_bd wide.csv
```
