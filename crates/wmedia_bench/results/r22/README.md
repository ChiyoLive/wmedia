# R22 Live B-picture allocation on Apple M1

## Motivation

The [R21 per-frame diagnosis](../r21/README.md#where-the-ssim-difference-appears) found a large B-picture quality gap at high rates. In the current Live configuration a disposable B picture starts nine QP steps above the controller's nominal value. Explicit motion costs 16 price units for a single list and 22 for both, in addition to motion differences. The encoder can spend too little on the B picture even when both anchors are detailed.

## Candidate selection

We compared [536 exploratory encodes](screens.csv) against [R21 Live](../r21/live-curves.csv). Each encode measures reconstructed I420 against the original and counts actual Annex B bytes. The screens check VBV but omit VMAF and provide no speed evidence. Parameters are separated by underscores.

| Prototype | Parameters in order |
|---|---|
| r22joint | Pair combinations, single and bidirectional costs, early exit multiplier, motion price cap below the existing coarse temporal tier |
| r22budget | Nominal QP threshold, disposable offset through that QP, offset above it, maximum slice QP for alternative motion costs, single and bidirectional costs |
| r22refresh | First and subsequent IDR offsets, single-picture ABR debt recovery time in frames, ordinary feedback step after an IDR |
| r22ramp | Nominal QP where the discount reaches zero, maximum discount, highest slice QP for alternative motion costs, single and bidirectional costs, motion price QP increment through slice QP 40 |
| r22local | The ramp fields plus the local search threshold and list exit multiplier below the motion cost cutoff. Reuses interpolated predictions. |

The joint trial considered the existing independent list winners (0), also the first valid pair (1), combinations retaining either list winner (2), or all combinations visited before the list searches terminated (4). Camera720 SSIM BD-rate went from +15.652% to +15.494% with all combinations at the same prices. Game720 regressed from −3.785% to −3.251%. Testing every combination was dropped.

Charging just three extra QP steps on all disposable pictures raised SSIM BD-rate to +23.090% on camera720 and +23.920% on camera1080. The lowest-rate camera720 stream fell from 56 to 40 B pictures. Increasing periodic IDR protection alone also failed to improve both cameras. For example, offsets of zero and −6 with the usual 24-frame recovery and two-step feedback gave +16.189% and +21.825%.

We selected the ramp starting at 34 with a four-step maximum discount and motion costs of 8 and 10 through slice QP 39. Raising the local search threshold from four to seven increased camera720 SSIM BD-rate from +14.529% to +16.123%. We kept the original search thresholds.

## Implementation

The optional `BPrediction::live_midpoint` policy applies to Live ABR with RDO and one disposable B picture exactly halfway between two anchors one frame away. Fixed QP, CRF, Recording, pyramid branches and unequal distances keep their existing rules. At nominal QP 30 and below, subtract up to four from a positive B offset. At 31, 32 and 33 the discount is three, two and one. From 34 onward there is no discount. The configured offset cannot cross zero. Feedback retains the nominal QP unless a budget retry was needed.

Each attempt caps single-list and bidirectional direction costs at 8 and 10 when the actual slice QP is at most 39. A retry at a coarser QP starts from the configured costs. The controller still debits each complete packet and retains fractional credit. The policy is disabled by default.

The B search also reuses pixels already interpolated at the same reference, block origin and motion vector. The first explicit search can reuse the temporal midpoint. The second search can reuse the first pair. Both still score candidates in their original order. No pixels persist beyond the current macroblock.

## Live against x264 veryfast

The [control replay](replay.csv) matched all 88 expected streams across Live, Recording and ZeroLatency. Enabling the policy changed 17 of 40 Live streams. We checked the [quality encodes](live.csv) with FFmpeg, retained the original R21 reference rows and recomputed [BD-rate](live-curves.csv) using actual bitrates. The candidate retained the 11-picture maximum in flight and passed the VBV checks. Each metric has an independent +10% ceiling.

| Input | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| camera720 | +0.135% | +14.529% | −8.995% |
| camera1080 | −3.207% | +16.711% | −16.319% |
| game720 | +0.174% | −3.324% | −2.030% |
| game1080 | +1.175% | +3.097% | −1.496% |
| screen720 | −49.301% | −44.795% | −44.039% |
| screen1080 | −49.360% | −43.603% | −43.955% |
| Ananta | +35.602% | +33.487% | +11.080% |
| CDEF Dance | −2.847% | +6.902% | −0.888% |
| EXVS | +4.108% | +5.601% | +0.571% |
| Zero AD | +25.881% | +25.491% | +17.972% |

Both camera resolutions improved in all metrics. SSIM BD-rate fell by 1.123 and 3.121 percentage points respectively. SSIM worsened on both games and CDEF Dance, within the limit. All three metrics worsened on Ananta. Quality passes remain at four of six fixed clips and two of four selected development clips.

## Timing

Builds, tests, quality and timing ran separately. Each [load-guarded group](../tracks_protocol.md#timing-isolation) used three fresh processes per side in AB, BA, AB order. The speed gates apply to the unrounded medians. Each column reports its own extreme. CPU is seconds per second of input. The repeat covered all flagged points, both screen clips, CDEF Dance, Zero AD and the highest camera and game rates.

| Sweep | Speed passes | Min fps | Min vs x264 | Max CPU | Max RSS MiB | Max p99 ms |
|---|---:|---:|---:|---:|---:|---:|
| Fixed first | 24/24 | 102.003 | 105.018% | 1.836 | 58.781 | 125.428 |
| Fixed repeat | 12/12 | 102.531 | 111.984% | 1.828 | 58.562 | 127.100 |
| Selected development first | 16/16 | 131.899 | 97.024% | 1.405 | 66.688 | 120.218 |
| Selected development repeat | 7/8 | 146.654 | 94.961% | 1.223 | 66.469 | 120.749 |

The [first sweep](live-timing-summary.csv) and [repeat](live-repeat-summary.csv) each rejected three groups. See the first [processes](live-timing.csv) and [load](live-timing-load.csv), and repeat [processes](live-repeat.csv) and [load](live-repeat-load.csv).

CDEF Dance at 16 Mbps reached 148.288 versus 152.837 fps on the first run (97.024%, three pairs passing). On repeat it reached 146.654 versus 154.436 fps (94.961%, two pairs passing). The repeat fails the 95% limit. Only EXVS consistently meets both speed and quality requirements among the four development clips. Keep R21 as the Live baseline.

The [eight-point comparison with R21](live-ab.csv) ranged from −3.12% to +3.54% in throughput and −2.97% to +3.02% in CPU time. The [load guard](live-ab-load.csv) rejected one group. At 16 Mbps on CDEF Dance, throughput changed by +0.23%. The [six-point comparison with the new policy disabled](cache-ab.csv) reproduced the R21 streams. Throughput changed by −0.71% to +2.93% and CPU time by −1.27% to +0.39%, with [no rejected groups](cache-ab-load.csv). These single sweeps do not establish a consistent speed improvement from reusing predictions.

## Reproduction

Use the [R21 settings](../r21/README.md#reproduction) and set `WMEDIA_BENCH_LIVE_MIDPOINT=1` only for the candidate. R22 release SHA-256 is `9efc1c53acefe0bb840334dee6e9be7690c580bcfc104e2f8123dd14df7788aa`. Run the following from the repository root to check the archived results.

```bash
B=crates/wmedia_bench
R="$B/results/r22"
cargo build --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
target/release/examples/track_bd --full-precision "$R/live.csv"
for run in timing repeat; do
  python3 "$B/tools/report.py" "$R/live.csv" "$R/live-$run.csv" --load-log "$R/live-$run-load.csv"
done
```
