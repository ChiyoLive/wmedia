# R21 Live P-picture search on Apple M1

## Where the SSIM difference appears

We decoded the [R18 Live](../r18/README.md) configuration and x264 veryfast on the fixed inputs. The [window measurements](tiles.csv) use an 8×8 window with a stride of four in each plane. The bin is the integer part of log₄(1 + source variance). Loss is mean 1 − SSIM. The structure term uses the sample covariance and variances. MSE and squared mean error use population moments. Gain is covariance divided by one plus source variance. Noise is reconstructed variance minus gain times covariance. These last two values use population moments.

At the lowest camera rates, luma windows with source variance below 15 contribute about two thirds of the excess loss. Each cell below gives the candidate loss minus reference loss, weighted by the fraction of all windows and multiplied by 1,000. Subsets overlap.

| Input | All windows | All luma | Luma in bins 0 and 1 |
|---|---:|---:|---:|
| camera720 at 1 Mbps | 14.49 | 13.17 | 9.31 |
| camera1080 at 2 Mbps | 14.55 | 12.84 | 10.43 |
| game720 at 1 Mbps | −8.03 | −10.40 | 5.45 |

The [picture measurements](frames.csv) use a separate encode and FFmpeg's frame statistics in display order. On camera720 at 8 Mbps, the candidate and reference averaged 0.9865 and 0.9864 SSIM on P pictures, and 0.9770 and 0.9829 on B pictures. At 1 Mbps the P averages fell to 0.9210 and 0.9429. Frame types cover different timestamps and x264 threaded ABR can vary between runs. These diagnostics reuse the candidate hashes and leave the original reference curves intact. The [fixed camera](../mac_protocol.md#fixed-inputs-and-controls) is an upscaled CIF source.

## Search decisions

The [612 exploratory encodes](screens.csv) used reconstructed pictures and actual Annex B bytes. Only the independent verification below supplies acceptance data. Underscores separate prototype parameters.

| Prototype | Parameters in order |
|---|---|
| r21aq | Spatial slope in quarters, symmetric QP bound, temporal multiplier |
| r21filter | Equal alpha and beta offsets in syntax units, optional AQ slope in quarters. Zero keeps the slice mapping. The combined AQ range was −6 to +5. |
| r21matrix | Luma 8×8 scaling weights for horizontal plus vertical frequency indices 0, 1, 2–3, 4–6 and 7–14. All variants explicitly signalled the lists. |
| r21metric | Hadamard side, extra weight on absolute quadrant sum in units of 1/(2 × side), P vector price in sixteenths, early exit divisor |
| r21direct | Maximum relative SAD in percent for temporal direct with distinct quadrant vectors, minimum slice QP |
| r21stages | Exit divisors for the integer search, fractional refinement and mode decision, then early P_Skip QP discount |
| r21tier | First slice QP, common exit divisor, early P_Skip QP discount |

Increasing the spatial slope to one QP per log₂ activity step with a five-step bound worsened camera1080 SSIM BD-rate to +25.823%. A single positive filter step produced +20.920%. Using an 8×8 Hadamard cost in the P search produced +23.155%.

Tightening P_Skip alone by moving its discount from 4 to 12 gave +21.821%. Changing the three search divisors from 5 to 12 gave +20.130%. Combining both changes gave +19.163%. We selected a minimum slice QP of 34 to limit additional work at the fastest operating points. A threshold of 30 brought camera1080 to +19.255% but also changed CDEF Dance at 8 Mbps, where the previous speed margin was small.

The new optional `MotionTuning::paired_search_min_qp` raises the early exit divisor and skip discount to at least 12 on qualifying High-profile P slices. The discount reduces the QP used for the early skip test. For blocks still under consideration, a larger divisor lowers the maximum error that can end motion search early. Each VBV retry starts from the prepared band settings. The rule changes neither the packet credit nor the lookahead depth.

## Why the first build was rejected

Applying both changes to every P slice at QP 34 or higher improved both [camera curves](all/live-curves.csv). At 2 Mbps on Zero AD it achieved 83.158% and 82.509% of x264 veryfast. All six pairs failed. The [comparison with the prior build](all/live-ab.csv) showed a 21.87% throughput loss and 44.26% more CPU on this point. We rejected that configuration.

[Decoded points](all/live.csv) · [First summary](all/live-timing-summary.csv) · [Runs](all/live-timing.csv) · [Load](all/live-timing-load.csv) · [Repeat summary](all/live-repeat-summary.csv) · [Runs](all/live-repeat.csv) · [Load](all/live-repeat-load.csv) · [Build comparison load](all/live-ab-load.csv)

The [control packet trace](range.csv) records the two lowest operating points for eight clips, with timestamps, QPs and packet sizes in decode order. With at most one B per group, a P anchor precedes a packet with an earlier presentation timestamp. At 2 Mbps, Zero AD had no such anchors and 119 out of 120 pictures were at QP 34 or higher. At their lowest rates, both camera clips had 57 such anchors, all at or above QP 34. A better motion estimate here can improve both the reference and the inferred motion in the B picture.

The final candidate restricts extra search to these future anchors. It compares display position to the next unconsumed slot before encoding a P picture. The choice is independent of the worker pool, parallel B preparation and lookahead motion seeding. Both builds left the policy off by default.

## Verified Live results

Both builds reproduced all 40 R18 Live control hashes with the option disabled. We measured the candidate against the same x264 veryfast reference rows, using actual Annex B sizes, four points per clip and the [track protocol](../tracks_protocol.md). All candidate points passed the one-second packet budget and matched FFmpeg decoding byte for byte. Maximum in-flight count was 11. The final candidate changed 15 of the 40 control streams.

[Quality points](live.csv) · [Curves](live-curves.csv) · [Control curves](../r18/live-curves.csv)

| Input | PSNR BD-rate | SSIM BD-rate | VMAF BD-rate | R18 SSIM |
|---|---:|---:|---:|---:|
| camera720 | +3.138% | +15.652% | −7.636% | +17.589% |
| camera1080 | +0.404% | +19.832% | −14.939% | +22.091% |
| game720 | +0.408% | −3.785% | −1.968% | −1.915% |
| game1080 | +1.395% | +2.123% | −1.482% | +3.215% |
| screen720 | −49.301% | −44.795% | −44.039% | −44.795% |
| screen1080 | −49.360% | −43.603% | −43.955% | −43.603% |
| Ananta | +34.787% | +32.420% | +10.888% | +34.347% |
| CDEF Dance | −2.499% | +6.183% | −0.832% | +6.659% |
| EXVS | +4.108% | +5.601% | +0.571% | +5.601% |
| Zero AD | +25.879% | +25.486% | +17.970% | +25.553% |

Four of six fixed and two of four selected development clips pass all three independent +10% limits. The two camera clips still exceed the SSIM limit. On game1080 PSNR and VMAF regressed by 0.226 and 0.143 percentage points. CDEF Dance VMAF regressed by 0.080 points. Both screen clips and EXVS retained their control hashes. The full development set, holdouts and Windows execution remain open.

## Isolated timing on Apple M1

Builds, tests and quality work finished before the [timing procedure](../tracks_protocol.md#timing-isolation). Each measurement used three pairs in AB, BA, AB order, checked against the decoded candidate hashes. The preflight threshold was 0.8 busy cores. We discarded a whole group above 1.0 background cores on average or 1.5 on any run. The first build discarded one initial, four repeat and one internal group. The final build discarded one initial and two internal groups.

[First summary](live-timing-summary.csv) · [Runs](live-timing.csv) · [Load](live-timing-load.csv) · [Repeat summary](live-repeat-summary.csv) · [Runs](live-repeat.csv) · [Load](live-repeat-load.csv)

All 24 fixed points, 16 development points and 20 independent repeats reached 60 fps and at least 95% of x264. The minimum medians were 102.452 fps initially and 102.439 fps on repeat. CDEF Dance at 16 Mbps had the smallest relative margin, reaching 96.263% and 99.736%. Zero AD at 2 Mbps recovered to 103.171% and 106.823%. All six pairs on each of these two points passed.

The [comparison with the R20 executable running R18 Live](live-ab.csv) under the [same load checks](live-ab-load.csv) shows the cost of additional search. The following differences use three-run medians for each build. Each internal comparison ran once, so small differences may reflect run-to-run variation.

| Input | Mbps | Control fps | Candidate fps | CPU time change |
|---|---:|---:|---:|---:|
| camera720 | 1 | 392.17 | 369.14 | +10.70% |
| camera720 | 2 | 349.70 | 334.86 | +6.83% |
| camera1080 | 2 | 191.69 | 171.12 | +19.48% |
| camera1080 | 4 | 176.66 | 161.19 | +13.86% |
| CDEF Dance | 4 | 212.18 | 194.46 | +15.63% |
| Zero AD | 2 | 198.93 | 196.64 | +0.99% |

## Reproduction

Use the [R18 Live settings](../r18/README.md#reproduction) with `WMEDIA_BENCH_PAIRED_SEARCH_QP=34` for the candidate. Leave it unset for the control. Both use `aq-tree-b-rdo-angles` and four slice workers. The rejected prototype applied the same limits to every P picture and was removed.

| Release executable | SHA-256 |
|---|---|
| R20 control | `206eda09ebe62867fda2947d32edc13b816f4e20d157b54b8349c5e7af95f250` |
| All P pictures | `b1e3d91691a3eb7ecbf0229c15538e0982514f501eab14c0f1bbe7fc131141a3` |
| Future anchors only | `96e4ad978d39bfbd8773df921779bd926f1d81d6786ee28041e82761ea323914` |

Recompute both sets of results from the repository root.

```bash
B=crates/wmedia_bench
cargo build --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
for R in "$B/results/r21" "$B/results/r21/all"; do
  target/release/examples/track_bd --full-precision "$R/live.csv"
  for run in timing repeat; do
    python3 "$B/tools/report.py" "$R/live.csv" "$R/live-$run.csv" --load-log "$R/live-$run-load.csv"
  done
done
```
