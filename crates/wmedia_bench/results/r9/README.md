# R9 buffered H.264 experiments on Apple M1

Live gained one fixed quality pass over [R8](../r8/README.md). The 1080p game clip now meets all three quality limits. High-rate game throughput still needs work. Recording remains outside the SSIM limit on every fixed input. The new settings are opt-in. ZeroLatency uses its previous configuration.

## Changes under test

Both buffered candidates retain the exact predicted vector and compare P_Skip by rate and distortion at QP 36 and above. The Live control already has both changes. The [Recording control](../buffered/README.md) has neither. R9 also tests axial quarter-sample neighbours of the P search result with SATD and deblocks disposable B pictures within each slice. Live uses larger variance AQ offsets on slices with sustained contrast. These comparisons measure the combined policies. The separate inverse-transform trials below hold the bitstreams fixed.

## Quality at actual rates

BD-rate percentages below compare the control and R9 against identical x264 reference rows. Each metric must be at most +10% on its own common quality interval. SSIM uses the dB scale. Decisions use unrounded results. The six regressions and four selected development clips each contain 120 frames at 60 Hz. No validation or test inputs were used.

### Live against x264 veryfast

The [points](live.csv) and [curves](live-curves.csv) use the [R8 fixed and selected inputs](../r8/candidate.csv) and [R8 native sweep](../r8/native.csv) as controls. Four of six regressions and one of four development inputs passed. The latter is a subset of the 21-clip development split.

| Clip | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| camera720 | 13.708 → 11.657 | 32.086 → 28.159 | 0.179 → 2.191 |
| camera1080 | 10.527 → 7.398 | 35.023 → 30.102 | −7.640 → −6.749 |
| game720 | 0.409 → 0.420 | 2.123 → −0.918 | −4.717 → −2.438 |
| game1080 | 1.920 → 1.975 | 12.061 → 9.320 | −5.847 → −3.164 |
| screen720 | −49.375 → −48.874 | −41.928 → −44.132 | −45.579 → −44.378 |
| screen1080 | −49.047 → −48.899 | −40.472 → −43.111 | −45.140 → −44.344 |
| ananta | 50.641 → 54.123 | 78.316 → 66.099 | 22.386 → 27.250 |
| cdef-dance | 0.124 → −1.617 | 16.773 → 11.293 | 0.194 → 0.933 |
| exvs | 0.791 → 6.017 | 8.417 → 8.813 | −2.382 → 2.542 |
| zero-ad | 69.367 → 68.935 | 52.805 → 49.728 | 27.104 → 32.011 |

SSIM improved on nine of ten clips. VMAF BD-rate worsened on all ten. EXVS retained its pass with less headroom on every metric. This trade-off and the small SSIM margins on game1080 and EXVS warrant a wider comparison before changing defaults.

A full initial one-second VBV permits bursts over the two-second samples. At a 2 Mbps target EXVS averaged 2.553 Mbps and Zero AD averaged 2.657 Mbps. At the highest targets screen720 averaged 1.013 Mbps and screen1080 averaged 1.458 Mbps. These samples cannot establish long-run bitrate convergence.

### Recording against x264 medium

The [points](recording.csv) and [curves](recording-curves.csv) reuse the [buffered reference rows](../buffered/recording.csv). Five SSIM curves improved. Neither configuration passed any of the six clips.

| Clip | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| camera720 | 29.084 → 24.350 | 36.994 → 32.430 | 12.499 → 12.459 |
| camera1080 | 24.597 → 20.351 | 39.454 → 34.370 | 1.107 → 1.962 |
| game720 | 34.037 → 32.290 | 44.231 → 42.958 | 39.787 → 38.228 |
| game1080 | 33.582 → 31.240 | 53.413 → 51.021 | 26.185 → 25.416 |
| screen720 | 6.584 → 6.433 | 17.030 → 16.831 | 21.397 → 21.306 |
| screen1080 | 3.424 → 3.405 | 14.668 → 14.736 | 12.753 → 13.191 |

Equal CRF values give very different operating points. At CRF 22 on camera1080, wmedia produced 24.924 Mbps at 47.89 dB and x264 produced 7.893 Mbps at 44.74 dB. The throughput comparison uses the prescribed CRF ladder. Only overlapping quality ranges contribute to BD-rate.

## Isolated 8×8 inverse transform

The control `r9final` uses scalar inverse transform and pixel addition. The candidate `inv9` uses the NEON inverse transform with rounded addition and clipping. Every stream hash matched the corresponding quality row. The [first trial](inverse.csv) and [repeat](inverse-repeat.csv) each ran control, candidate, candidate, control, control, candidate at each point with separate [first](inverse-load.csv) and [repeat](inverse-repeat-load.csv) load checks. Changes are ratios of candidate to control medians minus one. Negative CPU changes mean less work per second of input.

| Mode and point | First fps | Repeat fps | CPU change, first / repeat | p99 change, first / repeat |
|---|---:|---:|---:|---:|
| Recording camera1080 CRF 22 | 59.676 → 62.004 | 59.981 → 62.115 | −4.07% / −3.78% | −3.68% / −3.82% |
| Live camera720 8 Mbps | 182.514 → 189.681 | 183.904 → 188.559 | −3.25% / −1.92% | −4.63% / −3.77% |
| Live game1080 16 Mbps | 103.490 → 104.062 | 103.523 → 104.785 | −0.97% / −1.17% | −1.29% / −1.45% |
| Live game720 8 Mbps | 230.423 → 229.978 | 232.485 → 232.794 | −0.21% / +0.15% | −0.82% / +0.06% |

The largest repeatable benefit is on camera1080 at CRF 22. The two game720 trials moved in opposite directions by less than 0.2%. These four points do not establish a general speedup.
## External timing and repeats

All speed trials use the [timing isolation rules](../tracks_protocol.md#timing-isolation). Each accepted point contains three alternating pairs. Builds, tests, quality scoring and independent decode jobs were separate from timing. All three wmedia runs at each point must match the verified stream. OpenH264 must also reproduce the verified hash. Threaded x264 ABR can vary. Throughput includes startup and drain. A pass requires ≥60 fps and ≥95% of the reference using the two process medians. Repeats are independent groups. They never replace the original group.

### Before the NEON inverse transform

The [Live report](times-summary.csv) covers 21/24 fixed and 9/16 development speed passes. [Thirteen repeats](repeat-summary.csv) confirmed the three fixed misses. Zero AD at 8 Mbps moved from 93.045% to 95.243% with just one passing pair on repeat. See the [first runs](times.csv), [load log](times-load.csv), [repeat runs](repeat.csv) and [repeat load log](repeat-load.csv).

The [Recording report](recording-times-summary.csv) initially passed all 24 points. Camera1080 at CRF 22 fell from 60.059 to 59.863 fps in the [repeat](recording-repeat-summary.csv). Its original three pairs had two passes and its repeat had none. See the [first runs](recording-times.csv), [load log](recording-times-load.csv), [repeat runs](recording-repeat.csv) and [repeat load log](recording-repeat-load.csv).

### After the NEON inverse transform

The table uses the same release binary across all three modes. Each minimum is taken across the indicated set and can come from a different point. A clip needs all four speed points and all three quality metrics. The last column removes first-sweep passes that failed on repeat. It describes these observations only.

| Mode and sample | Quality | Speed | Lowest fps | Lowest % of reference | Both on first sweep | Both retained |
|---|---:|---:|---:|---:|---:|---:|
| ZeroLatency fixed | 6/6 | 9/24 | 129.219 | 66.206 | 2/6 | 2/6 |
| Live fixed | 4/6 | 22/24 | 90.400 | 88.085 | 3/6 | 2/6 |
| Recording fixed | 0/6 | 24/24 | 62.116 | 127.886 | 0/6 | 0/6 |
| Live selected development | 1/4 | 9/16 | 112.601 | 75.703 | 1/4 | 1/4 |

The [ZeroLatency sweep](zero-summary.csv) uses the unchanged [moving skip quality rows](../motion/moving_skip.csv) against OpenH264 2.7.0. Only the two screen clips pass every check. The [five repeats](zero-repeat-summary.csv) include all four camera1080 points and camera720 at 1 Mbps. All five decisions held, including the narrow camera1080 miss at 4 Mbps (94.977% then 94.408%). At 8 Mbps camera720 used 0.725 CPU seconds per second of input against 0.426 for OpenH264. The 66.206% relative speed there needs about 43.5% more throughput at the measured reference speed to reach 95%. See the [first runs](zero.csv), [load log](zero-load.csv) with six rejected groups, [repeat runs](zero-repeat.csv) and [repeat load log](zero-repeat-load.csv).

The [Live sweep](live-inverse-summary.csv) and [independent repeats](live-inverse-repeat-summary.csv) agree on 11 of the 13 repeated points. Game1080 at 16 Mbps passed at 98.160% and then missed at 94.585%. The candidate moved from 104.386 to 104.092 fps while the reference moved from 106.343 to 110.051 fps. Only the two screen clips retained all fixed passes. Zero AD at 8 Mbps moved from 93.821% to 95.427% and still missed at 2 and 4 Mbps. EXVS alone passed both quality and all four speed points among the four selected development inputs. The [raw runs](live-inverse.csv) and [repeats](live-inverse-repeat.csv) exclude three and one rejected groups respectively. See the [load log](live-inverse-load.csv) and [repeat load log](live-inverse-repeat-load.csv).

Both 720p high-rate misses reproduced. At 8 Mbps camera720 reached 88.085% and 87.921% of x264 throughput, game720 reached 89.124% and 88.430%. At camera720 the candidate used 0.981 and 0.982 CPU seconds per second of input against 1.200 and 1.194 for x264. Compare worker occupancy, time waiting on slices and serial work before increasing search cost.

The [Recording sweep](recording-inverse-summary.csv) passed all 24 points. Camera1080 at CRF 22 reached 62.116 fps and [repeated](recording-inverse-repeat-summary.csv) at 61.772 fps. All six candidate runs cleared 60 fps, the lowest by just 0.381 fps. The slowest relative result was game720 at CRF 22 at 127.886% of x264. See the [first runs](recording-inverse.csv), [load log](recording-inverse-load.csv) with two rejected groups, [repeat runs](recording-inverse-repeat.csv) and [repeat load log](recording-inverse-repeat-load.csv).

## Validation scope

The release binary rebuilt after the workspace checks had the same SHA-256 as the measured `inv9` binary. The [reconstruction log](reconstruction.csv) records stream and display-order I420 hashes for the 72 fixed points and 16 selected Live development points. Each stream was re-encoded with `--verify`. FFmpeg 7.1.1 decoded the stream with `-xerror -err_detect explode -fps_mode passthrough`. The check compared all decoded bytes and required the expected size, frame count and stream hash. The peak outstanding input counts were 1, 11 and 41 for ZeroLatency, Live and Recording.

| Build | SHA-256 of the benchmark executable |
|---|---|
| `r9final` | `62c4ddbb3eaee32e9bcbc97adc089ae3fd91202577941e0405f46b268132af9f` |
| `inv9` | `fd4cbc31238829281ecf08964de5e6a5d883d0b6520f849383ec7c436f485724` |

These short, unpaced Mac runs leave the full R9 development sweep, held-out evaluation after configuration freeze, Windows throughput, energy and long-run rate response open. The load checks cannot exclude every source of noise.

## Reproduction

Use the [locked inputs](../../datasets/README.md), the [comparison protocol](../tracks_protocol.md) and a clean environment for each mode. Build before starting quality or timing jobs. The Apple M1 runs use four workers, four slices, GOP limit 60, High profile and 10 or 40 future pictures for Live and Recording. The ZeroLatency replay uses the [moving skip settings](../motion/README.md) with immediate output and the OpenH264 wrapper from the protocol. The exact environment overrides for all three original configurations are in [settings](../../tools/compare_builds.py).

```sh
B=crates/wmedia_bench
R="$B/results/r9"
cargo build --offline --locked --release -p wmedia_bench --features rayon --bins --example track_bd
target/release/examples/track_bd --full-precision "$R/live.csv"
target/release/examples/track_bd --full-precision "$R/recording.csv"
```

For either buffered mode, set the common and mode-specific [buffered settings](../buffered/README.md#reproduction), then add the following overrides. Set `M` to `live` or `recording` and `D` to the directory containing the six prepared regression files. For the four development inputs use their locked 1920×1080 files with `--format 1920x1080@60 --frames 120`.

```sh
export WMEDIA_BENCH_ZERO_MVD_QP=36 WMEDIA_BENCH_SKIP_RDO=8,256,36
export WMEDIA_BENCH_B_DEBLOCK=1 WMEDIA_BENCH_SATD_REFINEMENT=0
if [ "$M" = live ]; then export WMEDIA_BENCH_CONTRAST_AQ=1; fi
python3 "$B/tools/tracks.py" "$M" quality "$D"/{camera,game,screen}{720,1080}.yuv \
  --tools aq-tree-b-rdo-angles --side candidate > "$M-candidate.csv"
awk -F, 'NR == 1 || ($4 == "reference" && $2 ~ /^(camera|game|screen)(720|1080)$/)' "$R/$M.csv" > "$M-ref.csv"
target/release/examples/track_bd --full-precision "$M-ref.csv" "$M-candidate.csv"
```

After all other jobs finish, time the exact same configuration on a quiet Mac. Use a new log for each run. The archived quality file provides verified hashes for the report. For changed streams, generate and verify a new quality file including reference rows first.

```sh
python3 "$B/tools/tracks.py" "$M" confirm "$D"/{camera,game,screen}{720,1080}.yuv \
  --tools aq-tree-b-rdo-angles --load-log "$M-load.csv" > "$M-time.csv"
python3 "$B/tools/report.py" "$R/$M.csv" "$M-time.csv" --load-log "$M-load.csv"
```

To recheck the existing reports, run the following from the repository root after building `track_bd`.

```sh
for run in times repeat live-inverse live-inverse-repeat recording-times recording-repeat recording-inverse recording-inverse-repeat zero zero-repeat; do
  case "$run" in
    recording*) quality="$R/recording.csv" ;;
    zero*) quality="$R/../motion/moving_skip.csv" ;;
    *) quality="$R/live.csv" ;;
  esac
  python3 "$B/tools/report.py" "$quality" "$R/$run.csv" --load-log "$R/$run-load.csv" > "$run-check.csv"
  cmp "$run-check.csv" "$R/$run-summary.csv"
done
```
