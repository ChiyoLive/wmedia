# R20 H.264 direct prediction in Recording on Apple M1

## Where temporal direct helps

A disposable B picture between two adjacent anchors can infer motion either from its neighbours or from the motion of the future anchor. The slice header commits to one of these rules. R19 Recording used spatial direct everywhere. Earlier [temporal direct tests](../r12/README.md) improved camera clips but cost bits on games.

We ran the same inputs and the R19 settings with both rules. The [trace](diag.csv) contains 2,320 pairs of B slices across two camera and two game clips at four CRFs. The spatial runs reproduced all 16 control hashes. Both runs have matching future-anchor motion statistics for every slice, grouped by picture order and band characteristics. They use the same anchor decisions. The [summary](diag-summary.csv) compares the number of bits at CABAC termination before RBSP finalization and escaping, along with the squared error of the reconstructed luma plane. These are diagnostics for B slices alone.

| 720p clip | CRF | Change in B bits | Change in B luma SSE |
|---|---:|---:|---:|
| camera | 22 | +6.09% | +0.98% |
| camera | 37 | −41.01% | +3.52% |
| game | 22 | +0.89% | −4.55% |
| game | 37 | +17.29% | +2.19% |

In the trace, `n` is the macroblock count. The future-anchor columns count intra blocks, older references, skipped P blocks and blocks carrying residuals. The `valid` count includes uniform, non-subdivided motion from the recent anchor and the inferred zero vector for intra. The next four columns count valid blocks with nonzero motion, fractional motion or more than 4 or 16 pixels of combined horizontal and vertical displacement. The last two columns count skipped and coded direct B blocks. `price2` is the squared integer price for the slice QP. Trace instrumentation was removed before timing.

## Search decisions

Recording now has two additional options. Both are off by default.

- `temporal_min_coverage` qualifies the existing minimum slice QP. The candidate requires QP 36 or higher and at least 35% coverage in the future anchor band. A block contributes if it was not skipped, uses neither the older reference nor fine subpartitions, and has uniform motion of at most 16 pixels in total. Intra implies zero motion. The band count stops when the outcome is known. The encoder applies the result to the local job before writing its header, including on retries. The original requirements of RDO, a flat disposable midpoint and one frame to each anchor still apply.
- `spatial_probe_percent` tests the complete inferred spatial prediction even if independent searches in the two reference lists preferred a different pair. The candidate requires its luma SAD to be at most 90% of the selected motion cost including estimated signalling. It reuses previously interpolated pixels when possible, checks reference bounds, and retains the explicit pair for a possible split trial. For a recent collocated reference, all four quadrants must agree on the near-zero rule when it could affect the result. The older reference cannot trigger this rule. The direct block carries zero motion differences in the CABAC contexts.

No extra pictures are retained. The B QP offset is unchanged. The product configuration for this experiment is the [Recording control](../r19/README.md#reproduction) with the three overrides listed below.

## Candidate selection

The [336 preliminary encodes](screens.csv) compare encoder reconstruction against the source using actual Annex B lengths. They omit VMAF and supply no speed evidence. Prototype parameters are separated by underscores.

| Prototype | Fields in order |
|---|---|
| r20policy | Minimum QP, minimum valid, moving and fractional percentages, maximum zero percentage |
| r20spatial | Enable the colocated zero rule, spatial probe percentage with zero disabling the probe |
| r20choice | Minimum QP, coverage threshold, then signed weights on valid, moving, fractional, long, skipped, moving non-skip and valid non-skip counts. Missing weights are zero. Long means more than 16 pixels. |
| r20price | Spatial fields, spatial and temporal B QP deltas, then the choice fields |
| r20local | Spatial fields, minimum QP, coverage threshold, distance in pixels, selector. The selector uses all local blocks (0), non-skipped blocks (1), nonzero motion differences (2), nonzero motion (3) or residuals (4). |

A minimum of 65% moving projections on its own worsened game720 SSIM BD-rate from +39.637% to +41.800%. An [independently decoded trial](mix65.csv) with 65% local coverage including skipped blocks improved camera720 VMAF to +9.359% but raised game1080 VMAF to +24.442%. We switched to non-skipped blocks and a 35% threshold after checking both resolutions. This keeps more motion candidates on content where spatial prediction already codes large regions cheaply.

## Fixed Recording quality

[Control](../r19/recording-curves.csv) · [Decoded points](recording.csv) · [Curves](recording-curves.csv)

The new build reproduced all 24 R19 control hashes with the extra options disabled. The 16 camera and game streams matched the selected prototype hashes. The eight screen streams remained identical to R19. Independent FFmpeg decoding matched every reconstructed frame of the final configuration. Maximum pictures in flight was 41. Each cell compares BD-rate percentages against the same x264 medium rows, with lower values preferred.

| Clip | PSNR | SSIM in dB | VMAF |
|---|---:|---:|---:|
| camera720 | 23.258 → 21.421 | 31.249 → 28.591 | 12.045 → 9.481 |
| camera1080 | 19.272 → 18.626 | 32.844 → 32.213 | 1.462 → 0.321 |
| game720 | 29.232 → 28.627 | 39.637 → 38.961 | 36.710 → 35.917 |
| game1080 | 30.306 → 29.843 | 49.996 → 49.566 | 24.397 → 23.915 |
| screen720 | 6.416 → 6.416 | 16.745 → 16.745 | 21.189 → 21.189 |
| screen1080 | 3.283 → 3.283 | 14.527 → 14.527 | 13.170 → 13.170 |

Both cameras now pass VMAF. The threshold is +10% on each measure independently. No fixed clip passes all three.

## Selected development clips and transfer to Live

Using the [locked development inputs](../../datasets/wmedia-bench.lock.csv), we independently decoded the [control](dev-control.csv) and [candidate](dev.csv) on four 120-frame 1080p60 excerpts. Both compare to the same x264 rows in the [development baseline](../development/quality.csv). The [control curves](dev-control-curves.csv) and [candidate curves](dev-curves.csv) show mixed results. These clips are a subset of the development set. No validation or test inputs were opened.

| Clip | PSNR | SSIM in dB | VMAF |
|---|---:|---:|---:|
| Ananta | 30.478 → 31.678 | 56.094 → 56.396 | 25.512 → 25.851 |
| CDEF Dance | 21.870 → 21.354 | 38.670 → 38.208 | 29.923 → 29.413 |
| EXVS | 40.124 → 40.125 | 60.564 → 60.563 | 36.479 → 36.481 |
| Zero AD | 20.158 → 19.988 | 31.405 → 31.268 | 31.465 → 31.320 |

Ananta regressed on all three metrics. At CRF 27 the actual rate changed only from 15,748.648 to 15,756.880 kbps, while PSNR fell from 41.563 to 41.421 dB. This is a reason to examine local prediction errors before making the option a default.

The [Live screen](live-screen.csv) uses the [R18 configuration](../r18/README.md#reproduction) with coverage 35 and probe percentage 90. Variant 36 or 0 is the minimum temporal QP. Both settings worsened camera quality. For example, at 36 the SSIM BD-rate increased from +17.589% to +20.065% on camera720 and from +22.091% to +23.211% on camera1080. The game curves improved. These 32 reconstruction checks provide no independent decode or timing evidence. Keep the existing Live configuration.

## Speed on Apple M1

Builds, tests, verification and timing ran serially. The [protocol](../tracks_protocol.md#timing-isolation) specifies AB, BA, AB using fresh processes. Wall speed must meet both 60 fps and 95% of x264 median throughput. The guard waited for a one-second interval at or below 0.8 background cores. Three 120-second preflight timeouts restarted the wait. A mean above 1.0 or peak above 1.5 discarded the entire measurement group. Two groups were rejected and replaced, camera1080 CRF 32 and Ananta CRF 22. Repeats and direct build comparisons had no rejections.

| Set | Speed passes | Lowest fps | Lowest % of x264 |
|---|---:|---:|---:|
| Fixed | 24/24 | 69.736 | 144.813 |
| Fixed repeats | 9/9 | 69.682 | 142.772 |
| Selected development | 16/16 | 77.484 | 142.477 |
| Selected development repeats | 4/4 | 78.062 | 162.349 |

The repeats cover every CRF 22 point and all four camera1080 CRFs. The slowest point was camera1080 CRF 22 on both passes. The summaries include CPU seconds per second of input, peak RSS and latency percentiles. No energy measurement or Windows throughput result is available.

[Fixed summary](recording-timing-summary.csv) · [Runs](recording-timing.csv) · [Load](recording-timing-load.csv) · [Repeat summary](recording-repeat-summary.csv) · [Runs](recording-repeat.csv) · [Load](recording-repeat-load.csv)

[Development summary](dev-timing-summary.csv) · [Runs](dev-timing.csv) · [Load](dev-timing-load.csv) · [Repeat summary](dev-repeat-summary.csv) · [Runs](dev-repeat.csv) · [Load](dev-repeat-load.csv)

In a separate [eight-point comparison against R19](recording-ab.csv) with [load checks](recording-ab-load.csv), wall speed changed by −1.45% to +0.85% and CPU seconds per input second by −0.88% to +1.14%. This single group per point does not establish a repeatable speed difference. Retain R20 as the Recording candidate for its fixed-set quality improvements. The library defaults remain unchanged.

## Reproduction

Apply the [R19 Recording settings](../r19/README.md#reproduction) in a clean environment. Include `WMEDIA_BENCH_OLDER_SEARCH=64,1` in both builds. Enable the following only on R20.

```bash
export WMEDIA_BENCH_B_TEMPORAL=36
export WMEDIA_BENCH_B_TEMPORAL_COVERAGE=35
export WMEDIA_BENCH_B_SPATIAL_PROBE=90
```

The measured R20 binary has SHA-256 `206eda09ebe62867fda2947d32edc13b816f4e20d157b54b8349c5e7af95f250`. The R19 control is `c89ed21ad8273b89023a441aa7cedd0bb8f97f62d865c3ebc8e2a67ccafc26da`. To recalculate the archived curves and speed summaries from the repository root, run these commands.

```bash
B=crates/wmedia_bench
R="$B/results/r20"
cargo build --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
for dataset in recording dev; do
  target/release/examples/track_bd --full-precision "$R/$dataset.csv"
  for run in timing repeat; do
    python3 "$B/tools/report.py" "$R/$dataset.csv" "$R/$dataset-$run.csv" --load-log "$R/$dataset-$run-load.csv"
  done
done
```
