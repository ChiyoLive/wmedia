# R14 ZeroLatency motion search on Apple M1

## Policy

The [R13 fixed sweep](../r13/README.md) passed every ZeroLatency curve but only 13 of 24 speed points. The 720p camera at 8 Mbps required about 27% more throughput. This experiment changes how much time the encoder spends looking for a better motion vector when it has enough bits to code a residual.

The benchmark records the accepted slice QP for immediate encodes. The [baseline P-picture distributions](qps.csv) exclude IDRs. Both cameras had median QP 25 at the highest rate and 30 at the next rate down. Their two lowest rates had medians of 36–43. This suggests limiting search by QP, without keying the choice to resolution, input identity or runtime load.

Use the [R10 ZeroLatency configuration](../r10/README.md#reproduction) and add `WMEDIA_BENCH_FAST_SEARCH_QP=27`. The public option is `tuning.motion.fast_search_max_qp = Some(27)`. It requires CAVLC with mode decision. It defaults to off. For each slice attempt, derive the search settings from the prepared band, including any quiet-band limits. Discard the adjustment after the attempt, including on budget exhaustion.

| Slice QP | Diamond cap | Early exit divisor cap | Split threshold floor | Local probe threshold floor | Skip discount cap |
|---|---:|---:|---:|---:|---:|
| Through 27 | 2 | 3 | 240 | 96 | 6 |
| 28–33 | 3 | 8 | 64 | 32 | unchanged |
| Above 33 | unchanged | unchanged | unchanged | unchanged | unchanged |

A smaller divisor allows an earlier exit when SAD plus vector cost is low. The higher split threshold reduces partition trials. A higher local threshold still permits a probe on high-contrast quadrants. Reducing the skip discount raises the error budget for accepting the decoder's inferred P_Skip vector. No extra picture is queued.

## Decoded quality

All [24 candidate streams](tier.csv) passed the packet, timing and single-input queue checks. FFmpeg decoded each stream in strict mode and the decoded pixels matched the encoder reconstruction byte for byte. All rows use the same OpenH264 2.7.0 reference encodes as R10. Each metric must independently meet the +10% BD-rate ceiling, using actual rates over common quality ranges and SSIM in dB. Decisions use full precision.

| Input | PSNR before → after | SSIM before → after | VMAF before → after |
|---|---:|---:|---:|
| camera720 | +2.802 → +3.481 | +1.807 → +3.332 | +0.963 → +1.071 |
| camera1080 | +4.679 → +5.416 | +7.943 → +9.778 | −0.801 → −0.604 |
| game720 | −33.121 → −33.208 | −37.496 → −37.637 | −29.809 → −29.669 |
| game1080 | −3.589 → −6.331 | −7.320 → −9.407 | −3.024 → −5.411 |
| screen720 | −32.608 → −32.553 | −32.590 → −32.291 | −30.059 → −30.132 |
| screen1080 | −35.287 → −34.986 | −34.656 → −33.793 | −33.849 → −33.635 |

The [previous curves](../r10/zero-curves.csv) and [new curves](tier-curves.csv) both pass 6/6. Camera1080 has only 0.222 percentage points of SSIM margin. Both camera resolutions come from the same source. Quality on unseen camera material is still open.

## Search experiments

Exploratory runs used encoder reconstruction and calculated PSNR and SSIM only. Their times do not enter any speed report. A uniform variant lists iterations, exit divisor, split threshold, local probe threshold and skip discount in that order. A tier starts with its inclusive QP maximum and then those five fields. Optional trailing fields set P-vector rate and inter residual price in sixteenths. A colon separates consecutive tiers. The first eligible tier applies. Unspecified QPs retain the prepared settings. The QP column is the mean over all 120 frames including IDRs where available.

- [Uniform search](search.csv) screened five policies. Camera1080 SSIM penalties ranged from +10.260% to +56.291%. The setting `2_4_96_48_12` improved wall throughput by 16.89% on camera720 at 8 Mbps but cost +13.720% SSIM BD-rate on camera1080. The setting `2_4_240_96_6` gained 32.73% on that speed point and cost +20.209% on the 1080p curve. See [first runs](uniform-ab.csv), [load](uniform-ab-load.csv), [second runs](aggressive-ab.csv) and [load](aggressive-ab-load.csv).
- The [QP range](range.csv) and [fine search](fine.csv) screens varied settings up through QP 33 on the highest two rates. The [middle](mid.csv) and [low-rate](low.csv) screens tested the effect of reserving more search near QP 30 and adjusting vector and residual prices at the low end. These are partial screens. Their data cannot establish a passing curve.
- The [two-camera sweep](tiers.csv) tested five complete four-point policies. With an intermediate tier of `33_3_8_64_32_12`, changing the first tier's divisor from 4 to 3 moved camera1080 SSIM from +9.407% to +9.778%. Throughput improved 23.78% and 29.19% respectively on camera720 at 8 Mbps relative to the old build in each comparison. The retained divisor is 3. See [divisor 4](div4-ab.csv), [load](div4-ab-load.csv), [divisor 3](div3-ab.csv) and [load](div3-ab-load.csv).

## Implementation trials

A separate CAVLC compilation of the single-candidate loop [lost 8.19%](spec-ab.csv) at 8 Mbps on camera720 despite small gains on the other three inputs. The specialization was removed. [Load checks](spec-ab-load.csv) passed.

The full luma edge kernel filters sixteen lines with a single footprint check. NEON handles two groups of eight lines, including the asymmetric strong intra case. Each group uses original samples on both sides. The scalar implementation calls the individual line filter. The [differential tests](../../../wmedia_dsp/src/h264/motion.rs) cover all 52 QPs, both orientations, 256 mixed weak or disabled strength combinations, the strong boundary and three intensity ranges. Invalid geometry, mixed strong strengths and short buffers must leave every byte unchanged.

The [edge-only prototype](edge-ab.csv) ranged from −3.16% to +5.10% against R13. See [load checks](edge-ab-load.csv). The final change computes the motion test once per pair of adjacent segments where the vectors are shared, retains a per-segment path for fine motion and uses twice the magnitude bit length for the residual rate estimate. All five [comparisons against the tiered build](fast-ab.csv) improved throughput by 1.11% to 2.75% and reduced CPU per input second by 0.92% to 2.53%. The camera1080 p99 increased by 1.29%. See [load checks](fast-ab-load.csv).

The [final replay](replay.csv) reproduced all 88 R13 hashes with the new option off and all 24 decoded ZeroLatency hashes with it on. The earlier Live and Recording quality measurements therefore apply.

## ZeroLatency vs OpenH264

Each point ran three fresh processes per side in AB, BA, AB order. Builds, stream checks, quality measurements and timing were separate and serial. The [load guard](../tracks_protocol.md#timing-isolation) requires at most 0.8 background cores before starting and rejects all six runs when the average exceeds 1.0 core or any process exceeds 1.5. Both sides reproduced their verified hashes. The two speed requirements use median wall throughput including startup and drain, at least 60 fps and at least 95% of the reference median. The ratio of medians is evaluated before display rounding.

The first sweep passed 20/24 speed points, up from 13/24 in R13. Three groups exceeded the load limits and were rerun. All 16 camera and game points were measured again. No repeats exceeded the load limits. Each sweep had four misses, but two decisions changed. Retaining both outcomes gives 19/24 speed passes across the original sweep and selected repeats. Camera1080 joins both screen inputs in passing all speed and quality requirements.

| Input | Mbps | R13 ratio | R14 first | R14 repeat | First fps | Repeat fps | Passing pairs out of 3 |
|---|---:|---:|---:|---:|---:|---:|---:|
| camera720 | 1 | 93.345% | 94.270% | 95.213% | 599.322 | 601.186 | 2 / 2 |
| camera720 | 2 | 87.334% | 90.743% | 91.492% | 500.062 | 506.760 | 1 / 1 |
| camera720 | 4 | 80.053% | 89.876% | 94.114% | 424.285 | 424.359 | 1 / 1 |
| camera720 | 8 | 74.686% | 97.614% | 98.442% | 398.086 | 396.404 | 3 / 3 |
| camera1080 | 2 | 108.011% | 113.649% | 109.810% | 301.828 | 296.251 | 3 / 3 |
| camera1080 | 4 | 102.865% | 107.676% | 107.767% | 245.563 | 247.010 | 3 / 3 |
| camera1080 | 8 | 93.126% | 106.292% | 107.276% | 202.352 | 202.894 | 3 / 3 |
| camera1080 | 16 | 85.847% | 116.828% | 119.652% | 187.384 | 190.502 | 3 / 3 |
| game720 | 1 | 97.528% | 98.848% | 99.034% | 672.127 | 674.432 | 3 / 3 |
| game720 | 2 | 89.445% | 95.443% | 96.734% | 625.071 | 635.678 | 3 / 2 |
| game720 | 4 | 89.829% | 95.029% | 94.033% | 526.571 | 526.890 | 3 / 1 |
| game720 | 8 | 90.378% | 105.855% | 113.628% | 506.708 | 510.699 | 3 / 3 |
| game1080 | 2 | 100.662% | 100.299% | 103.727% | 316.323 | 323.615 | 3 / 3 |
| game1080 | 4 | 90.006% | 94.832% | 94.752% | 271.832 | 271.901 | 1 / 1 |
| game1080 | 8 | 93.705% | 98.046% | 99.254% | 227.664 | 237.267 | 2 / 3 |
| game1080 | 16 | 103.924% | 121.598% | 123.516% | 229.549 | 231.567 | 3 / 3 |

At 4 Mbps on camera720 the candidate medians differed by 0.074 fps. The reference changed from 472.08 to 450.90 fps. The ratio moved by 4.238 percentage points. Even the guarded comparisons retain noise. The slower relative result needs another 5.7% candidate throughput at that reference speed. Camera720 at 1 Mbps and game720 at 4 Mbps changed decision. Game1080 at 4 Mbps missed 95% in both groups despite a gap of less than 0.25 percentage points.

[First report](zero-timing-summary.csv), [runs](zero-timing.csv), [load](zero-timing-load.csv) · [Repeat report](zero-repeat-summary.csv), [runs](zero-repeat.csv), [load](zero-repeat-load.csv)

## ZeroLatency paired comparison with R13

The old release runs the R13 policy and the final release adds both the search tiers and implementation changes. The stream hashes on both sides match their respective decoded results. The table reports ratios of medians from three runs per side. CPU is seconds of CPU work per second of input. The p99 column compares the per-process tail latency medians. One group exceeded the load budget and was rerun.

| Input | Mbps | R13 fps | R14 fps | Throughput change | CPU change | p99 change |
|---|---:|---:|---:|---:|---:|---:|
| camera720 | 4 | 369.28 | 426.10 | +15.39% | −14.93% | −12.49% |
| camera720 | 8 | 293.42 | 398.83 | +35.93% | −29.66% | −28.19% |
| camera1080 | 8 | 177.10 | 204.43 | +15.43% | −14.86% | −12.61% |
| camera1080 | 16 | 136.25 | 188.22 | +38.14% | −31.49% | −13.71% |
| game720 | 4 | 496.60 | 520.55 | +4.82% | −5.94% | −11.26% |
| game720 | 8 | 432.09 | 509.61 | +17.94% | −19.14% | −10.60% |
| game1080 | 4 | 263.60 | 270.68 | +2.68% | −3.03% | −11.73% |
| game1080 | 8 | 220.23 | 239.25 | +8.64% | −9.13% | −10.83% |

[Paired measurements](zero-ab.csv) and [load checks](zero-ab-load.csv)

## Buffered spot checks

Both buffered modes keep the previous settings. The luma filter and residual rate change apply to these runs too. The original selection included four fixed high-rate Live points, two previously sensitive development points and two demanding Recording points. After CDEF Dance at 8 Mbps changed decision, both other Live development misses from R13 were added to each pass. Only the points listed here were retimed.

| Mode | Input | Point | First fps | Repeat fps | First vs x264 | Repeat vs x264 |
|---|---|---|---:|---:|---:|---:|
| Live | camera720 | 8 Mbps | 224.908 | 223.046 | 110.902% | 105.226% |
| Live | camera1080 | 16 Mbps | 101.458 | 101.476 | 119.402% | 119.815% |
| Live | game720 | 8 Mbps | 295.539 | 295.593 | 111.972% | 113.519% |
| Live | game1080 | 16 Mbps | 138.022 | 137.617 | 123.944% | 124.353% |
| Live | cdef-dance | 8 Mbps | 169.511 | 170.118 | 95.977% | 95.670% |
| Live | zero-ad | 8 Mbps | 164.344 | 166.137 | 103.773% | 103.858% |
| Live | cdef-dance | 16 Mbps | 139.453 | 140.071 | 91.246% | 90.819% |
| Live | zero-ad | 2 Mbps | 157.474 | 163.113 | 87.521% | 90.073% |
| Recording | camera1080 | CRF 22 | 68.656 | 68.991 | 197.277% | 198.269% |
| Recording | game1080 | CRF 22 | 93.405 | 94.374 | 154.296% | 154.042% |

CDEF Dance passes both groups at 8 Mbps but still misses 16 Mbps. Zero AD still misses 2 Mbps. Recording has more room above the 60 fps floor at CRF 22. Its six fixed SSIM curves still miss the quality target.

Live [first report](live-timing-summary.csv), [runs](live-timing.csv), [load](live-timing-load.csv) · [Repeat report](live-repeat-summary.csv), [runs](live-repeat.csv), [load](live-repeat-load.csv)

Recording [first report](recording-timing-summary.csv), [runs](recording-timing.csv), [load](recording-timing-load.csv) · [Repeat report](recording-repeat-summary.csv), [runs](recording-repeat.csv), [load](recording-repeat-load.csv)

## Reproduction

Follow the [track protocol](../tracks_protocol.md) using separate environments for the three modes. The new setting affects only ZeroLatency. Live retains the [R12 options](../r12/README.md#reproduction) and Recording uses [R9](../r9/README.md#reproduction). Set `WMEDIA_BENCH_FAST_SEARCH_QP=27` after the [R10 ZeroLatency options](../r10/README.md#reproduction) and keep the environment unchanged between quality and speed runs. Finish compiling and testing before timing. Use a fresh load log for each sweep and repeat.

Reproduce the comparisons from the archived rows after building the release example.

```bash
set -e
cargo build --offline --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
B=crates/wmedia_bench
R="$B/results/r14"
target/release/examples/track_bd --full-precision "$R/tier.csv"
for mode in zero live recording; do
  case "$mode" in
    zero) quality="$R/tier.csv" ;;
    live) quality="$B/results/r12/live.csv" ;;
    recording) quality="$B/results/r9/recording.csv" ;;
  esac
  for pass in timing repeat; do
    run="$R/$mode-$pass"
    python3 "$B/tools/report.py" "$quality" "$run.csv" --load-log "$run-load.csv" | diff -u "$run-summary.csv" -
  done
done
```

| Build | SHA-256 |
|---|---|
| R13 control | `82509d8d697a2bcc5a4b71aa33b0e7d3537bcbf97cb79b02893d873f7550efca` |
| CAVLC specialization | `31ed656fdc45aeb00b954cf76ae972a3b32e3c85620177d800ede70ada452a66` |
| Edge and uniform search | `7fa18969c398684152cf279c9145172189da40ec46dd5525ad25e89661a0ef44` |
| QP logging | `24e056c25728553fea735087034ba93c95b6d4111f2fb45bbf11243a677751ef` |
| Search range experiments | `7b4f4e08f03a66858c6ea9fa9d3ce69875f545b04f6df786f05c7e48a595b0de` |
| Tiered search and independent decode | `1fa34cf9890826d854906e2e7d97c9f3ba1103f3568e49ad98852fc5880c23be` |
| Final | `664a8ae644f42221967d23499547e5092d1b1ad441e0af4de9db668e9b137e3d` |

The measurements are short, unpaced runs on Apple M1. Windows AVX2 runtime measurements, a full development sweep, evaluation on held-out sources after configuration freeze, energy and longer rate-control tests are still needed.
