# wmedia_bench

The [Windows AVX2 and profile-guided build results](results/windows_pgo.md) separate the effect of the prediction kernels from compiler training, slice count and processor affinity.

The [Recording scene-cut investigation](results/recording_scene_cuts.md) reproduces a missed hard cut with synthetic I420 frames and measures the effect of ending B groups before the cut.

The [Windows follow-up measurements](results/windows_followup/README.md) compare both optimization passes on Ryzen 7 6800H and Core i5-13400F, including the optional P subpartition search.

See the [Windows shared prediction measurements](results/windows_shared/README.md) for AVX2 Intra8×8 and B-picture scoring results against the macOS merge.

Use `--tools zero-realtime` on the zero track to enable the [ZeroLatency motion policy](results/zero_realtime/README.md). For the [faster search and slice scheduling](results/zero_rows/README.md) use `--tools zero-fast` on that same track. The original `modes` control is unchanged. Add `--point-deltas` to `tools/report.py` to append both measured bitrates, relative bitrate change and absolute score differences at each paired setting. This leaves the BD-rate and speed checks unchanged.

The [current protocol](results/tracks_protocol.md) requires at least 90% of the same-machine control throughput at every point and at most +10% BD-rate on each metric per clip. The [scorecard](results/tracks_protocol.md#quality-decisions) checks all measured points when a control curve is unusable or the ranges remain disjoint after extension. Only `PASS_BD_RATE` and `PASS_POINTWISE` count toward full coverage. ZeroLatency uses OpenH264 and must return each picture immediately. Live also checks packet delay in frames against x264 veryfast. Match reference lookahead at 0, 10 and 40 future pictures. The track drivers default to whole-machine comparisons. Both sides use [time-based GOP limits](results/tracks_protocol.md#keyframe-intervals) of two seconds for ZeroLatency and Live and four seconds for Recording. Run the [seven continuous windows](datasets/gop-dev.csv) separately. Use `--execution fixed4` for the original four-worker, 60-frame protocol. The [rusty_h264 runs](results/diagnostics/protocol.md#compare-all-three-tracks-to-rusty_h264) are separate diagnostics. Archived scores retain their original gates.

Use the [development commands](results/tracks_protocol.md#complete-a-development-comparison) to run the same execution policy through quality, timing and the Live delay check. The three drivers accept `--workers N`, `--slices N` and `--x264-threads auto|N` for isolated comparisons. The Rust driver accepts `WMEDIA_BENCH_WORKERS` and `WMEDIA_BENCH_SLICES`. The Python drivers set these for machine runs and reject ambient tuning when a frozen preset is selected. The test CLI and application API keep their own worker configuration.

The [frame scheduling and adaptive GOP experiments](results/diagnostics/parallel-gop.md) compare single-slice frame threading with a hybrid scheduler, three- and seven-B structures, and the latest targeted rate-control trials. The published presets remain unchanged.

The [two- and four-second baseline on Apple M1](results/diagnostics/gop.md) measures the CLI configuration and the machine defaults on 35 original windows and seven continuous windows. Both schedules clear every continuous speed check. All seven continuous Recording windows miss the SSIM target. The [per-clip results](results/diagnostics/gop.csv) include IDR spacing, quality, the limiting speed point and packet delay. The [same-frame comparison](results/diagnostics/gop.md#what-the-interval-change-did) measures each encoder against its own 60-frame output.

The [rusty_h264 0.17.4 comparison](results/diagnostics/rusty-gop.md) uses the same time-based GOPs and the same two sets of windows. Fast, Balanced and Quality each cover 506 operating points. The [per-clip table](results/diagnostics/rusty-gop.csv) gives both schedules’ quality results, rate-control deficits and all-point throughput ranges for eight workers and eight slices. The product controls remain OpenH264 and x264.

The [fixed 60-frame mac-dev3 results on Apple M1](results/diagnostics/machine.md) cover 31 main regression and development inputs and four motion inputs. With automatic reference threading, the CLI configuration passed all checks on 30/35 ZeroLatency, 15/35 Live and 9/35 Recording clips. Eight workers and eight slices passed on 30, 20 and 6. The [threading audit](results/diagnostics/threads.md) covers the two arm64 x264 releases, worker and slice counts, observed packet delay and the effective MB-tree analysis span. The [earlier quality checkpoint](results/diagnostics/dev3-quality.md) used fixed four-thread controls and the same [preset](presets/mac-dev3.json).

The [fixed 60-frame rusty_h264 0.17.4 comparison](results/diagnostics/rusty-tracks.md) uses the same 35 regression and development inputs for Fast, Balanced and Quality. It reports both wmedia schedules for compression efficiency and the eight-worker configuration for paired throughput. The [per-clip table](results/diagnostics/rusty-comparison.csv) retains undefined curves and rate-control deficits.

The [mac-dev4 development preset](presets/mac-dev4.json) and its [Apple M1 results](results/diagnostics/dev4.md) cover Live and Recording at four workers. It is the CLI default on Apple Silicon.

The [mac-dev2 development preset](presets/mac-dev2.json) and its [Apple M1 results](results/diagnostics/dev2.md) cover all three modes. On 31 regression and development clips, ZeroLatency passed both gates on 27, Live on 20 and Recording on 2. On the four motion clips the counts were 0, 1 and 0. ZeroLatency responds faster to rate overshoot and checks stationary skip residuals. The buffered modes can compare an additional Intra8×8 candidate with inter prediction in P pictures. Use `--preset mac-dev2` with any track. Keep these results separate from the frozen evaluation.

The [preceding Apple M1 comparison](results/diagnostics/m1.md) recorded 23/31, 18/31 and 2/31 joint passes. The [single-slice results](results/diagnostics/ip-results.md) compare wmedia directly with rusty_h264 and OpenH264.

The [ZeroLatency buffer experiment](results/diagnostics/refresh.md) adds the `mac-refresh` preset and a separate half-rate stress run. The comparison keeps the original 31 regression and development clips.

The [mac-spatial results](results/diagnostics/spatial.md) cover an extra [P-picture intra probe](results/diagnostics/modes.md) on top of `mac-refresh`. It uses four quadrant means to estimate local detail. Coding still predicts pixels from reconstructed neighbours. This setting keeps the original CAVLC choice of 4×4 or 16×16 prediction.

The [mac-angles preset](presets/mac-angles.json) changes only the tool string in `mac-spatial` to `modes-angles`. This adds six Intra4×4 directions, keeps frame delivery immediate and preserves the CAVLC profile. The [directional comparison](results/diagnostics/angles.md) covers both standard and half-rate runs.

The [mac-live candidate](presets/mac-live.json) enables B-picture Intra8×8 and uses the last IDR size to decide when a burst of motion needs a higher QP. It keeps the `mac-v1` Live lookahead, motion search and buffer limits.

The [Recording baseline](results/diagnostics/recording.md) covers the same 31 clips. It supplies the x264 medium controls for comparing future candidates on measured bitrate.

The [mac-recording candidate](presets/mac-recording.json) keeps the 40-frame lookahead and one-B limit from `mac-v1`. It enables B-picture Intra8×8, Hadamard scoring for intra directions and RMS costs for paired motion. For P_Skip trials it uses the full RDO bit price from QP 20. Use `--preset mac-recording` with the original Recording controls.

The [single-slice diagnostic](results/diagnostics/protocol.md) compares wmedia, rusty_h264, OpenH264 and the x264 CLI under matched I/P constraints. The same guide covers non-timed replay of four-slice streams with picture, motion and budget counters.

The [frozen Apple M1 evaluation](results/freeze1/README.md) ([中文报告](results/freeze1/README.zh.md)) covers all 10 regression and 21 development clips. On the [eight validation inputs](results/freeze1/validation/README.md) ZeroLatency passed 2/8. Both Live candidates passed 1/8. Recording remains a replay control. Keep the six final test inputs sealed until Recording iteration is complete.

Use `tracks.py --preset mac-v1` to reproduce ZeroLatency R15, Live R25 and Recording R20. The [mac-lean comparison](results/freeze1/lean/README.md) supplies a second Live preset. Its ZeroLatency variant missed a fixed speed gate and was excluded from validation. Unset other benchmark overrides first.

The [R25 Live comparison](results/r25/README.md) passed all six fixed clips on Apple M1, including the camera720 repeat at 8 Mbps. Only one of four selected development clips passed all checks.

See the [Apple M1 track summary](results/r23/README.md) for the fixed-set gaps by metric, the R23 CABAC comparison and the two CDEF Dance repeats.

The [R24 Live comparison](results/r24/README.md) covers quadrant RMS motion costs. All six fixed quality curves pass, with a camera720 speed miss on repeat and two speed misses on CDEF Dance.

The [development baseline](results/development/README.md) measures Live and Recording at the locked rates and lengths. The [motion experiments](results/motion/README.md) include verified ZeroLatency quality and paired timing sweeps.

Use `python3 tools/compare_builds.py CONTROL CANDIDATE` to compare two release binaries that should produce identical streams. Build each with the `rayon` feature. The driver checks the six locked regression inputs, applies one fixed configuration per mode and rejects any candidate or control hash that differs from the decoded quality archive. By default it runs three alternating pairs at each screening point. Add `--all-points` for all four rates or `--mode live` for one track. See the [R7 results](results/r7/README.md) and use [the external comparisons](results/tracks_protocol.md) for acceptance.

[Select, prepare and verify benchmark inputs](datasets/README.md) · [中文](datasets/README.zh.md).
Edit [wmedia-bench.csv](datasets/wmedia-bench.csv) and generate [wmedia-bench.lock.csv](datasets/wmedia-bench.lock.csv) with `tools/corpus.py process`. Limit media operations to the intended clips or splits. For development use `--split dev` or `--split regression`. Audit validation using the archived tables.

See the [P2.6 protocol](results/tracks_protocol.md) for ZeroLatency, Live and Recording comparisons. The [adaptive B-picture review](results/b_review.md) includes commands for the optional `aq-b` configuration. The [P-picture search review](results/anchor_review.md) compares the new High motion candidates with both earlier paths.

The [P2.7 review](results/tree_review.md) covers `--tools aq-tree` and the spatial AQ control. Use `aq-tree-b` to combine the two experiments. For packet accounting pass `--mb-tree` and optionally `--b-frames` to `tools/picture_cost.py`. Use `tools/tool_cost.py` to time two tool sets on the same binary against their verified midpoint hashes.

The [RDO and prediction review](results/rdo_review.md) compares the buffered tools. The [P-picture follow-up](results/anchor_rdo_review.md) covers QP stability, partition transforms and reference structure. The [two-reference review](results/dual_review.md) covers P reference selection, group planning, anchor allocation and Live skip checks. Append `-b`, `-b2` or `-b3` for an optional B group limit, then optionally `-rdo` and `-angles` in that order. For example, `--tools aq-tree-b-rdo-angles` combines both AQ stages, up to one B picture, RDO and directional intra search.

The [coefficient review](results/coeff_review.md) reports 8×8 quantization and CABAC residual statistics. The [partition and concurrency review](results/partition_review.md) covers split motion, reference B groups, parallel analysis and disposable pictures. The [policy review](results/policy_review.md) includes the Live game policy, B offsets, search limits and scheduled B dependencies. The following overrides apply only to the benchmark's `--track` command. Use command-local variables so that a later baseline run starts with defaults. The driver logs overrides to stderr.

The [scroll search review](results/scroll_review.md) covers long vertical motion and static bands. The [P-picture intra probe review](results/intra_probe_review.md) includes the combined Live configuration, activation trade-offs and paired timings. Keep the same environment for quality and timing runs. The report rejects any timed wmedia stream with a different hash.

The [Live cadence and startup review](results/cadence_review.md) measures the cost of near-repeats and the effect of reserving credit for motion in the first GOP.

The [Windows veryfast comparison](results/windows_veryfast.md) gives build and benchmark commands. The [chroma and subpixel follow-up](results/windows_chroma.md) compares the previous native build with the updated portable and native executables on the same inputs. The [AVX2 edge filtering and integer search report](results/windows_simd.md) separates individual kernel speedups from encoding throughput. The [CABAC and transform measurements](results/windows_cabac.md) cover batched arithmetic output, partition reconstruction and AVX2 8×8 transforms.

The [Windows AVX2 review](results/windows_motion.md) compares fractional motion kernels and checks sensitivity to the search cutoff. For supplemental I420 clips, the Rust driver accepts a positive rational frame rate directly, for example `wmedia_bench --track live aq 8000000 1280x720@24000/1001 120 input.yuv`. Each input frame advances the clock by 1001/24000 seconds. The driver reads the given frame count without resampling. Bare `720` and `1080` still mean 60 Hz. Run in a scratch directory because each invocation replaces the stream and timing files. The Python comparison tool `tools/tracks.py` also accepts rational frame rates through `--format WIDTHxHEIGHT@NUM/DEN`.

For buffered encodes, the last column in `latency.csv` is `slice_qp`. It records the accepted slice QP after any VBV retries, before macroblock AQ deltas. Use `pts` to join packets to display-order source statistics.
The [Live motion comparison](results/r8/README.md) tests the unrounded predictor and P_Skip comparison at coarse macroblock QPs on the six regressions and three native development inputs. The same candidate passed all three quality checks on 9 of 21 native development clips, up from 7 in the historical baseline. Throughput for this candidate remains open.

The [R9 buffered comparison](results/r9/README.md) measures quarter-sample refinement, disposable B-picture deblocking and Live contrast AQ together. It also isolates the NEON 8×8 inverse transform on identical streams. The report includes independent repeats of marginal speed results.

The [R10 slice balancing comparison](results/r10/README.md) estimates work from IDR texture and adjusts slice heights. It records the quality changes, paired throughput and tail latency against uniform slices, and independent comparisons with x264 veryfast and OpenH264.

The [R11 chroma filter comparison](results/r11/README.md) checks 88 bitstreams, repeats paired measurements at eight points and compares six points with external encoders. It also breaks down the camera quality gap by plane and picture type.

The [R12 temporal direct comparison](results/r12/README.md) measures Live and Recording quality, the Live speed ladder and independent repeats. The paired tests isolate the cost of reusing B predictions across partition shapes.

The [R13 throughput comparison](results/r13/README.md) verifies 88 streams and repeats 30 speed decisions. It includes paired encoder builds and independent comparisons with OpenH264, x264 veryfast and x264 medium.

The [R14 ZeroLatency comparison](results/r14/README.md) measures QP-dependent motion search and full-edge luma deblocking. It includes paired implementation trials, a decoded quality sweep and independent speed repeats.

The [R15 comparison](results/r15/README.md) verifies 88 unchanged streams after packing chroma and reusing motion scores. It covers all three fixed speed ladders on Apple M1, a second full ZeroLatency sweep, selected development inputs and additional measurements near the speed threshold.

The [R16 Live comparison](results/r16/README.md) measures scene cuts, shorter prediction intervals and buffer recovery on the fixed ladder and the locked development set. It includes individual rate and quality changes on Zero AD.

The [R17 Live comparison](results/r17/README.md) checks the stationary-band threshold on 109 streams. It repeats 17 speed points, compares the two builds on Zero AD and measures the affected Ohka Art point at its native frame rate.

The [R18 directional prediction comparison](results/r18/README.md) measures full 8×8 Hadamard scoring in Live and Recording. It includes a breakdown of Recording quality by picture type and color plane.

The [R19 reference search comparison](results/r19/README.md) evaluates the older P reference on Recording and selected Live clips.

The [R20 direct prediction experiment](results/r20/README.md) compares spatial and temporal prediction on matching B slices and tests their selection in Recording.

The [R21 Live experiment](results/r21/README.md) compares additional search on every coarse P picture with restricting it to future anchors of B groups. It includes both timing sweeps and the rejected configuration.

The [R22 Live experiment](results/r22/README.md) checks B-picture allocation, including a failed CDEF Dance speed repeat and an independent comparison of prediction reuse.

For all three wmedia modes, the last column in `latency.csv` is `slice_qp`. It records the accepted slice QP after any VBV retries, before macroblock AQ deltas. Use `pts` to join packets to display-order source statistics.

`--track` rejects unknown `WMEDIA_BENCH_*` variables. Run archived commands with the revision named in the report.

| Variable | Value |
|---|---|
| `WMEDIA_BENCH_DISPOSABLE_REPEAT` | Recording CRF with reordered RDO. Use non-reference P pictures for [intermittent repeats](results/development/README.md#non-reference-p-pictures-for-intermittent-motion). Try `4,9` for minimum motion and QP increase. Off when unset |
| `WMEDIA_BENCH_LIVE_MOTION_RUN` | Reconsider the moving-scene thresholds inside a quiet Live GOP after 1–10 consecutive preview changes above the motion floor. Requires reordered RDO. Off when unset |
| `WMEDIA_BENCH_MOTION_FLOOR` | Exclusive lower bound on mean preview change on both sides of a B picture in Recording and moving Live GOPs, default 1 |
| `WMEDIA_BENCH_REPEAT_FEEDBACK` | `min_change,repeat_qp,recovery_frames[,disposable]` for Live ABR with RDO. With B pictures, `6,6,60,disposable` keeps near-repeats out of the reference chain. Unset disables it |
| `WMEDIA_BENCH_LIVE_STARTUP` | `min_change,max_qp_delta[,detail_percent]` for initial Live ABR allocation with RDO. Try `12,16,200`. Unset disables it |
| `WMEDIA_BENCH_LIVE_RESIDUAL` | `1` also estimates the initial QP increase from compensated prediction error. Requires `WMEDIA_BENCH_LIVE_STARTUP` and temporal AQ. |
| `WMEDIA_BENCH_LIVE_IDR_BUDGET` | `1` adjusts the trial QP of each Live ABR IDR using detail, likely reuse and current buffer credit. Requires RDO. See the [quality comparison](results/diagnostics/search.md#budget-live-refresh-pictures). |
| `WMEDIA_BENCH_LIVE_TRANSITIONS` | `1` enables settled scene cuts, shorter prediction intervals and motion-dependent QP changes with Live RDO. `credit` also suppresses the motion increase if more than 65% credit would remain after an IDR-sized packet. Unset disables it |
| `WMEDIA_BENCH_LIVE_STILL_MISSES` | Allowed changed samples per 256-sample band after four near-static steps at low buffer credit. Requires reordered Live RDO. Try `40`. Unset preserves the usual threshold |
| `WMEDIA_BENCH_INTRA_SATD` | Set to `1` with `-angles` to score Intra4×4 and Intra8×8 directions with Hadamard costs. |
| `WMEDIA_BENCH_INTRA_PROBE` | `bits[,change_percent[,cadence_min_change]][,rdo]` for the P-picture intra probe. Use `12,0` for unconditional probing with CAVLC mode decision or High RDO. Adaptive activation (`12`) requires High RDO. Live can use `12,250,6` to also detect recurring motion followed by near-repeats. Append `,rdo` (e.g. `12,0,rdo`) to let Intra8×8 compete with the High RDO shortlist and charge actual CABAC bits. Unset disables it |
| `WMEDIA_BENCH_SCROLL` | High profile screen captures. Long vertical search distance in pixels, 49–256. Unset disables the search |
| `WMEDIA_BENCH_VBV_SKIP` | Live only. Credit threshold in percent, initial QP and peak RMSE, e.g. `25,46,96`. Append `,retry` to wait for a P picture to exceed the budget at QP 51. Unset disables the relaxation |
| `WMEDIA_BENCH_P_VECTOR_RATE` | Recent-reference P vector price in sixteenths of the SATD bit price, 0–16, default 16 |
| `WMEDIA_BENCH_OLDER_SEARCH` | `threshold,bits` selects two P references for buffered RDO. Try `64,1` for the SATD price multiplier and the older reference overhead. |
| `WMEDIA_BENCH_INTER8_RATE` | P-picture 8×8 luma trellis weight in sixteenths of the RDO price. Zero disables the trellis. Append `,local` to a nonzero weight to reduce it in low-variance 8×8 regions for both transform sizes. Requires RDO. |
| `WMEDIA_BENCH_INTRA_TRELLIS` | Set to `1` for local CABAC pricing on 4×4 and 8×8 intra luma in High RDO. The final mode comparison retains the normal bit price. |
| `WMEDIA_BENCH_B_TRELLIS` | Set to `1` to apply inter luma trellis pricing to B pictures with RDO and a nonzero `INTER8_RATE`. Includes 4×4 blocks when `INTER4_TRELLIS=1`. |
| `WMEDIA_BENCH_INTER4_TRELLIS` | `1` also prices nonempty 4×4 P inter blocks with the same nonzero `INTER8_RATE`. See [Recording results](results/diagnostics/trellis.md). |
| `WMEDIA_BENCH_CAVLC_I16` | ZeroLatency with mode decision. Try `2` to select Intra16x16 on smooth blocks. Unset keeps Intra4x4 |
| `WMEDIA_BENCH_INTER_PRICES` | Baseline/Main early skip QP discount, vector bit price cap and 4×4 residual price in sixteenths. Defaults to `0,12,16` |
| `WMEDIA_BENCH_ABR` | Soft feedback QP ceiling, release credit percentage, percentage points per QP step and recovery frames. Append `,overshoot` to `43,60,6,60` for a larger response to heavy packets or `,qstep` for a smoothed inter rate estimate |
| `WMEDIA_BENCH_COARSE` | ZeroLatency coarse-QP vector price cap and quadratic skip growth. Try `24,6` |
| `WMEDIA_BENCH_SPARSE_HINTS` | Set to `1` to screen strip translations with a 16-sample subset before the 256-sample comparison. Off by default. |
| `WMEDIA_BENCH_PARTITION_NEIGHBORS` | Set to `1` to share unrounded neighbouring motion vectors across detailed P partitions. Already active in High. |
| `WMEDIA_BENCH_PROJECTED` | Set to `1` to verify the combined axial subpixel minima, best axis and predictor with full SAD. Use `gradient` to add a [joint gradient estimate](results/live_balanced/gradient/README.md) when the best axis wins. |
| `WMEDIA_BENCH_DC_PENALTY` | Set to `1` to penalize 8×8 luma bias in the P motion shortlist or `0` to disable it. The [live-refined preset](results/live_balanced/dc/README.md) combines this with gradient refinement on top of `live-balanced`. |
| `WMEDIA_BENCH_PARTITION_PROBE` | Local 8×8 motion search thresholds, e.g. `16,6,2`. Probe above 16 estimated bits or above 6 bits and twice the cheapest quadrant SATD. Unset probes all detailed quadrants |
| `WMEDIA_BENCH_MOVING_SKIP` | ZeroLatency nonzero P_Skip checks. Use `80,6,145,64` for the default luma MSE scale, 4×4 peak, energy and chroma MSE scale. See `MovingSkip` for units. Off when unset |
| `WMEDIA_BENCH_RESIDUAL_SKIP` | Set to `1` to check quantized residuals before motion search in a stationary run of ZeroLatency skips. Applies only to uncropped blocks with inferred zero motion at QP below 46 |
| `WMEDIA_BENCH_QUIET` | ZeroLatency quiet-band search. Require this many exact matches out of 256 luma probes in addition to the motion check. Try `96`, range 1–256, off when unset |
| `WMEDIA_BENCH_SKIP_RDO` | Additional P_Skip comparison after motion search. Try `8,256` for half the standard bit price and a per-plane MSE screen of one squared SATD bit price. An optional third field sets the minimum macroblock QP (0–51, default 0). Requires RDO. Off when unset |
| `WMEDIA_BENCH_ZERO_MVD_QP` | Minimum macroblock QP (0–51) to include the original whole-block predictor in High P mode decision when the inferred P_Skip vector is zero. Off when unset |
| `WMEDIA_BENCH_STRUCTURAL_RDO` | Contrast normalization of reconstructed luma AC error, 0 (default) to 16 (full weight). Requires RDO |
| `WMEDIA_BENCH_TEMPORAL_SEED` | Trace P search seeds through the queued motion fields. `1` follows the current block. `3` also tries the right and lower neighbours on unresolved blocks. Requires temporal AQ. |
| `WMEDIA_BENCH_TREE_ALLOCATION` | Set to `log` for [logarithmic allocation](results/diagnostics/allocation.md) with two QP steps per doubling of effective dependency. [Recording](results/diagnostics/recording-tree.md) also tracks colocated flat blocks and smooths the offsets across neighbours. Recording CRF weighs prediction errors against the nominal quantization step. Adds three to picture offsets in Recording CRF and two elsewhere. Set to `visibility` to weight both local and inherited demand with 8×8 contrast and use 2.5 QP steps per doubling. Live prices 87% of that demand. Requires temporal AQ. Unset keeps the original three thresholds. |
| `WMEDIA_BENCH_BALANCE_SLICES` | Set to `1` to choose row boundaries by sampled IDR texture. Keeps the configured number of worker bands. Off when unset |
| `WMEDIA_BENCH_MERGE_SKIPPED_SLICES` | Set to `1` to combine adjacent all-skip P bands into one slice at packet assembly. The configured number of slices still determines the parallel work partition. Off when unset |
| `WMEDIA_BENCH_CONTRAST_AQ` | Set to `1` for larger spatial QP offsets on slices with sustained contrast. Requires variance AQ |
| `WMEDIA_BENCH_SATD_REFINEMENT` | Test axial quarter samples when whole-block SATD exceeds this multiple of the bit price. Zero tests every nonzero cost after early exits. Requires High profile, subpixel search and mode decision |
| `WMEDIA_BENCH_B_DEBLOCK` | Set to `1` to filter B pictures inside each slice, including reference midpoints. Requires B pictures |
| `WMEDIA_BENCH_B_TEMPORAL` | Minimum slice QP for temporal direct prediction at an eligible midpoint, 0–51. Requires B pictures and RDO. Unset keeps spatial direct prediction |
| `WMEDIA_BENCH_B_TEMPORAL_8X8` | Set to `1` to project separate vector pairs per 8×8 quadrant. Requires `WMEDIA_BENCH_B_TEMPORAL` |
| `WMEDIA_BENCH_B_TEMPORAL_COVERAGE` | Minimum percentage of local non-skipped projections in the future band, 1–100. Requires `WMEDIA_BENCH_B_TEMPORAL`. |
| `WMEDIA_BENCH_B_SPATIAL_PROBE` | Maximum spatial direct SAD as a percentage of selected motion cost, 1–100. Requires B pictures and RDO. |
| `WMEDIA_BENCH_B_INTRA` | Set to `1` for an Intra8×8 comparison on B pictures, including reference midpoints. Requires B pictures and RDO. |
| `WMEDIA_BENCH_B_CHALLENGERS` | `intra` compares a split, Intra8×8 and Intra16×16 on expensive B blocks. `all` adds Intra4×4, the other direction and the inferred motion without residual. Requires B pictures and RDO. Unset keeps one alternative. |
| `WMEDIA_BENCH_B_PAIR_QP` | Maximum controller QP for conventional and moving Live pairs, e.g. `32,44`. Defaults to `32,40`. Requires Live with B pictures |
| `WMEDIA_BENCH_B_PARTITION` | Estimated price per additional B partition, requires B pictures |
| `WMEDIA_BENCH_B_PAN` | One percentage limits motion over eight pixels per step. One `percent,pixels` pair checks composed anchor paths. Two pairs such as `6,24,12,48` check each step against the first pair and the complete path against the second. Requires temporal AQ and B pictures. Unset disables both checks |
| `WMEDIA_BENCH_INTER_SEARCH` | `independent` searches both B reference lists separately. `projected` combines regional P search with fractional proposals and early mode decisions. `coupled` shares motion between lists on disposable B pictures when predictions agree. `hierarchical` adds a quarter-resolution P and B motion field and trajectory checks. `thorough` adds motion search on the older P reference and tests Intra16×16 on contested blocks with RDO. These strategies widen the anchor search and require High profile, subpixel motion and mode decision. Unset uses the local search. |
| `WMEDIA_BENCH_INTRA_CLUSTERS` | `neighbours,qp,percent`, for example `2,36,60`. Runs the additional P trials of `thorough` where at least this many neighbours are intra, up to this block QP and until this share of the slice is intra. Requires RDO. |
| `WMEDIA_BENCH_P_SUB` | Estimated price per P subdivision below 8×8, requires RDO |
| `WMEDIA_BENCH_B_PYRAMID` | Reference B QP offset, requires `-b3` and reserves two initial DTS slots. Append `,adaptive` to shorten groups on unreliable motion and use B2 as a reference in two-B groups. Requires temporal AQ for the adaptive option |
| `WMEDIA_BENCH_B_SPARSE_GROUPS` | Set to `1` to allow small local changes to bridge repeated pictures and adapt Recording CRF picture offsets. Requires temporal AQ and B pictures |
| `WMEDIA_BENCH_B_FULL_SPAN` | Set to `1` to select the longest eligible B group. Requires B pictures |
| `WMEDIA_BENCH_B_ANCHORS` | Four relative anchor costs in tenths for Recording with `aq-tree-b3-rdo`, default `10,11,16,23` |
| `WMEDIA_BENCH_FRAME_DEPTH` | Schedule up to this many pictures on the shared pool within the existing lookahead, 1–10 for Live and 1–40 for Recording. Requires B pictures and fixed slice boundaries. Takes precedence over both overlap switches |
| `WMEDIA_BENCH_OVERLAP` | `1` overlaps independent lookahead analysis on the injected Rayon pool, requires temporal AQ |
| `WMEDIA_BENCH_PARALLEL_B` | `1` prepares the first B picture's spatial AQ and forward hints during anchor coding. Requires `-b`, `-b2` or `-b3`. Also allows independent disposable B pairs to run together |
| `WMEDIA_BENCH_B_QP` | Disposable B offset and extra outer offset in a three-B group, e.g. `6,4`. Defaults to `9,0` |
| `WMEDIA_BENCH_B_DEPENDENCY` | Future anchor protection in sixteenths of a QP step, requires temporal AQ and B pictures |
| `WMEDIA_BENCH_ZERO_PENALTY` | Signed zero displacement penalty in estimated bits, `3` selects the current game weighting |
| `WMEDIA_BENCH_SEARCH` | Diamond iterations, early exit divisor and partition threshold, default `4,5,180` |
| `WMEDIA_BENCH_PARTITION_FLOW` | Optional P partition refinement. Use `10,4,0` for gain in eighths, correction limit in quarter pixels and minimum quadrant SATD in bit-price units |
| `WMEDIA_BENCH_LIVE_BUDGET_US` | Positive Live receive budget in microseconds, off by default |

Timed feedback is diagnostic only. `reduced_search_pictures` counts outputs under a smaller search cap, including pictures that might never need a diamond search. Timing can change the bitstream. Keep these runs separate from fixed-policy hash checks.

Private codec comparison harness. Requires external `x264` and `ffmpeg` executables on PATH. VMAF is optional and detected from FFmpeg's filter list. No reference codec is linked into the Rust libraries.

## Run

From the repository root, pass a new directory, even width and height, a positive frame rate (integer or ratio such as `30000/1001`) and a frame count. An optional final argument supplies a packed, planar 8-bit I420 file. The harness reads exactly the requested number of frames from the beginning. Otherwise it generates deterministic moving edges, gradients and texture.

```sh
cargo run --release --locked -p wmedia_bench -- target/p0_720 1280 720 60 60
cargo run --release --locked -p wmedia_bench -- target/p0_1080 1920 1080 60 60
```

The output directory must not already exist. Retained data includes the input, two elementary streams per QP, the latest reconstruction and decode scratch files, command and version logs, per-frame timing CSVs, `points.csv` and `bd_rate.csv`. Reserve disk space for at least three uncompressed sequences plus all streams. The log includes an FNV-1a 64-bit input fingerprint for reproducibility.

## Inter mode

Place `--inter` before the output directory to enable filtered IDR/P coding with a 60-frame GOP. In this mode x264 uses `--keyint 60 --no-scenecut` and its default loop filter. The other settings, verification, measurements and output files follow the protocol below.

```sh
cargo run --release --locked -p wmedia_bench -- --inter target/p1_720 1280 720 60 60
cargo run --release --locked -p wmedia_bench -- --inter target/p1_1080 1920 1080 60 60
```

For a supplementary sweep, place `--qps 18,22,26,30,34` immediately before the output directory. Supply at least four strictly increasing integers from 1 through 51. Keep the default sweep alongside any narrower comparison.

## Default intra-only measurement protocol

1. Run QP 18, 24, 30, 36 and 42 once each. Both encoders use one thread, Baseline, all IDR, CAVLC and no loop filter. Reference arguments include `--preset veryfast --tune zerolatency --profile baseline --keyint 1 --threads 1 --ipratio 1 --no-deblock`. No VBV. Count all Annex B bytes, including headers.
2. Report wmedia throughput as frames divided by total send/receive time, excluding input fill, file IO and verification. Record elapsed nanoseconds and packet size per frame. The x264 speed comes from its own summary and has a different timing boundary. Shared CI runner speeds are diagnostic only.
3. Decode both streams in an external FFmpeg process. Require the expected number of bytes and compare every visible Y, U and V byte of wmedia reconstruction with the decode. Compare each decode to the original with FFmpeg's aggregate PSNR, SSIM and optional default libvmaf model.
4. Fit PCHIP to natural log bitrate as a function of quality. Use PSNR directly, -10 log10(1 − SSIM) and -10 log10(1 − VMAF/100). Integrate analytically over the intersection of the two quality ranges. A positive BD-rate means extra bitrate for wmedia. Report `n/a` for missing, non-finite, duplicate, non-monotone, disjoint or insufficient points. Saturated metrics can make small differences unstable.

This tests intra-only correctness and establishes a repeatable baseline. P2 will require speed matching, realistic sequences, High profile and inter prediction. A single synthetic run cannot establish that release target.

## Local motion and live control

Run the [standalone example](examples/live.rs) with a new output directory. Each case writes an Annex B stream, the encoder's visible I420 reconstruction and rows in a shared CSV. It uses the public encoder API and checks timestamps, keyframe placement and a separate integer VBV budget including filler. The example needs no external executable. The comparison below uses an external FFmpeg process.

```sh
cargo run --release --locked -p wmedia_bench --example live -- target/live
for case in local cut idr drop; do
  ffmpeg -v error -xerror -err_detect explode -i "target/live/$case.264" -fps_mode passthrough -pix_fmt yuv420p -f rawvideo pipe:1 | cmp - "target/live/$case.yuv"
done
```

Append a slice count after the directory to exercise High with all coding tools, for example `--example live -- target/high-live 4`. All four synthetic inputs are 640×360, 30 fps, 30 frames, GOP 60. Frame indices start at zero. Timing covers synchronous send and receive. Input generation, reconstruction checks and file writes are outside this window.

- `local` moves a textured rectangle diagonally by 11 and 7 pixels, then reverses it. CQP 26.
- `cut` switches from flat grey to a high-contrast texture at frame 20. CBR 3 Mbit/s with a 480 kbit buffer.
- `idr` scrolls by three rows per frame and forces an IDR at frame 12. CBR 2 Mbit/s with a 2 Mbit buffer.
- `drop` repeats `idr` and lowers the target to 1 Mbit/s immediately before submitting frame 12. Buffer capacity stays unchanged.

## Quality at common bitrates

A change to rate control can shift the measured bitrate range and therefore the quality interval used for BD-rate. Compare two builds directly as a second check. Start with two complete [track quality CSVs](results/tracks_protocol.md) that use the same clips, windows, ladder, metric versions and pinned control rows.

For ZeroLatency and Live, check quality at the same requested bitrate first. Each row reports the percentage of target used by the control and both builds, followed by new minus old PSNR, SSIM in dB and VMAF. A saturated SSIM has no finite dB difference. Use `--curves` to pair the two builds for interpolation at common measured bitrates. This labels the older stream as `reference` in a separate diagnostic file.

For Recording, the same CRF can produce very different file sizes. Use `--rates` to check the change in stream bitrate at each CRF, expressed as a percentage of the old bitrate. Positive values mean larger files for the same duration. Measure compression efficiency separately with `--curves`. The rate check also works at fixed bitrate targets in the other two modes.

```sh
B=crates/wmedia_bench
python3 "$B/tools/quality_delta.py" live old/quality.csv new/quality.csv > target/delivery.csv
python3 "$B/tools/quality_delta.py" recording old-rec/quality.csv new-rec/quality.csv --rates > target/rates.csv
python3 "$B/tools/quality_delta.py" live old/quality.csv new/quality.csv --curves > target/paired.csv
cargo run --release --locked -p wmedia_bench --example track_bd -- --quality-delta --full-precision target/paired.csv
python3 "$B/tools/quality_delta.py" live old/quality.csv new/quality.csv --by-content target/release/examples/track_bd
python3 "$B/tools/quality_delta.py" recording old-rec/quality.csv new-rec/quality.csv --shared-quality target/release/examples/track_bd
```

Use `--shared-quality` when the builds cover different parts of the control curve. It fits each curve on its original samples and integrates all three over the same quality interval for each clip and metric. The output includes the interval, the percentage of the control's quality span it covers, and the BD-rates for old versus control, new versus control and new versus old. For example, moving from 50% to 20% excess rate saves 20% of the old stream's bits on that interval. Missing overlap or an invalid curve yields `n/a`. Keep the original two-curve scores for the acceptance gate.

`track_bd --quality-delta` reports the candidate's mean quality change over the shared log-bitrate interval in PSNR dB, SSIM dB and VMAF points. Positive values favour the candidate. The tool interpolates quality as a function of log bitrate with shape-preserving cubics. It requires four or more strictly monotone points on each curve and reports `n/a` for invalid curves or no interval in common. Always inspect the measured rate ranges too. The [track gates](results/tracks_protocol.md) continue to use the default BD-rate calculation.

`--by-content` gives each work one vote. It averages the measured-rate differences across the supplied windows and resolutions of each locked `content_id`, then reports the median across works. Supply `--manifest "$B/datasets/motion-dev.csv"` for the motion supplement. A missing metric in any window leaves that work out of that metric only. Check `valid_contents` against `contents`. The two omission columns show the range of medians after leaving out any one valid work. This measures sensitivity to individual works within the sample. It cannot estimate performance on unseen material. The clip-level gates still apply separately.

### Repeating the control

Threaded x264 can produce different Live streams at the same target. To check the effect on a borderline result, keep every decoded wmedia observation and rerun just the reference with the original inputs and options. For a development-only sweep with the four standard points, use

```sh
B=crates/wmedia_bench
python3 "$B/tools/tracks.py" live quality --split dev --side reference > target/reference-replay.csv
python3 "$B/tools/quality_delta.py" live dev/quality.csv target/reference-replay.csv \
  --control-replay target/release/examples/track_bd
```

The first CSV must contain both sides. The second must contain exactly one new reference row for each original point, including any extensions. The output counts changed control hashes per clip, gives the largest absolute percentage change in control bitrate relative to the original and reports the two sets of full-precision BD-rates. Each comparison uses its own quality overlap. Missing metrics stay `n/a`. Keep the original scorecard and report any change of pass status separately. Normal build comparisons still require identical controls.

### Cost of disabling MB-tree in x264

Measure the reference against itself. For example, run the same locked development split at the four Recording CRFs with one extra switch in the second sweep.

```sh
B=crates/wmedia_bench
python3 "$B/tools/tracks.py" recording quality --split dev --side reference > target/medium.csv
python3 "$B/tools/tracks.py" recording quality --split dev --side reference --no-mbtree > target/medium-off.csv
python3 "$B/tools/quality_delta.py" recording target/medium.csv target/medium-off.csv \
  --control-effect target/release/examples/track_bd
```

Positive BD-rate means disabling the tool cost bits at equal quality. The original CSV can also be a complete paired quality sweep. Only its reference observations enter the curves. The second CSV must contain exactly the corresponding reference points, with four or more per window. For Live, repeat any extra low point with `--half-rate` on the same development input and include it on both sides. Keep the ordinary reference fixed in the track scorecard. `--no-mbtree` is restricted to Live and Recording reference quality runs, excludes the validation and test splits, and keeps the preset's B settings. See [Recording tool sensitivity](results/diagnostics/tool-sensitivity.md).

To compare the tool's effect in **both** encoders, integrate all four rate curves over one quality interval per metric. Use two paired tables with the same original control. The second supplies the changed wmedia observations. A third, reference-only sweep supplies the changed control.

```sh
python3 "$B/tools/quality_delta.py" recording original/quality.csv variant/quality.csv \
  --tool-effect target/medium-off.csv target/release/examples/track_bd
```

The change columns compare each encoder with itself. The gap columns compare wmedia with the reference in each tool state. All four percentages use the intersection of the measured quality ranges, with the same interpolation as the track. Coverage is relative to the original reference span. A narrow interval may represent only the high-rate end. A nonmonotone curve or empty intersection gives `n/a` for that metric. Inspect per-clip rates before summarizing. Differences of medians do not measure the contribution of an individual tool.

### Recording at lower bitrates

For a separate development check, run each candidate at CRF 37, 42 and 47. Use the encoder, preset and inputs from its original four-point sweep. For example, with two preset names and binaries already selected, run the following from the workspace root.

```sh
B=crates/wmedia_bench
python3 "$B/tools/tracks.py" recording quality --split dev --side candidate --crf-tail \
  --encoder "$OLD_BIN" --preset "$OLD_PRESET" > target/old-tail.csv
python3 "$B/tools/tracks.py" recording quality --split dev --side candidate --crf-tail \
  --encoder "$NEW_BIN" --preset "$NEW_PRESET" > target/new-tail.csv
python3 "$B/tools/quality_delta.py" recording old-rec/quality.csv new-rec/quality.csv \
  --shared-quality target/release/examples/track_bd \
  --crf-tail target/old-tail.csv target/new-tail.csv > target/ranges.csv
```

The two supplemental files must cover the same clips. They may cover a subset of the original sweeps. Each CRF 37 stream must match its original SHA-256 digest, bitrate and quality measurements. The output compares the selected clips with four, five and six candidate points, identified by `last_crf`. The control keeps its original four points. Inspect both the shared coverage and the change in BD-rate. Additional samples also affect interpolation near CRF 37. Keep the supplements outside the acceptance reports.

## Rate convergence and allocation checks

Both examples take 300 packed 352×288 I420 frames at 30 fps. See the [P2.1 review](results/p21_review.md) for public inputs, measured results and limitations.

```sh
cargo run --release --locked -p wmedia_bench --example allocations -- foreman.yuv
cargo run --release --locked -p wmedia_bench --example soak -- target/soak foreman.yuv
ffmpeg -v error -xerror -err_detect explode -i target/soak/stream.264 -fps_mode passthrough -pix_fmt yuv420p -f rawvideo pipe:1 | cmp - target/soak/recon.yuv
```

`soak` needs a fresh directory and about 1.5 GB. It writes an elementary stream, the visible reconstruction and per-second counts. It checks timestamps, IDR placement and the VBV budget independently on every packet. The summary on stdout includes filler-free rates and ten-second windows within ±5% of the target. This tolerance is diagnostic.

`allocations` uses a development-only counting allocator on the current thread. The second pass measures input pool reuse, send, receive and two packet clones. It checks payload sharing and allocation-free input reuse, receive and subsequent cloning. The warm CQP run also checks for zero net growth and at most three allocation requests per frame on average. CBR decisions may change between passes. CI uses FFmpeg's synthetic `testsrc2` for the allocation checks.

## Frame comparisons

For each wmedia run, `latency_<qp>.csv` records the frame index, encode time in nanoseconds, packet size in bytes, PTS, DTS and IDR flag. The harness checks timestamps and random access against the configured GOP. For implementation changes, compare all fields except elapsed time along with the elementary stream and the reconstructed frames. See [P2.3 profiling and DSP dispatch](results/p23_review.md) for comparison commands and [P2.4.1 NEON](results/p241_review.md) for paired scalar and vector measurements.

## Coding tool probes

Use `--probe TOOLS QP` in place of `--inter` for a single wmedia measurement. The probe checks reconstruction with FFmpeg, logs the selected configuration and writes the same metrics without running x264 or fitting a curve. The cumulative settings are `baseline`, `cabac`, `subpel`, `modes` and `aq`.

Use `--inter --tools TOOLS` for a sweep. The x264 control stays on the original Baseline configuration to isolate changes in wmedia. An optional tool set after the input file selects the same configuration for `soak`. See the [P2.2 measurements](results/p22_review.md).

```sh
target/release/wmedia_bench --probe modes 30 target/modes30 352 288 30 300 foreman.yuv
target/release/wmedia_bench --inter --tools aq target/all-tools 352 288 30 300 foreman.yuv
cargo run --release --locked -p wmedia_bench --example soak -- target/soak-aq foreman.yuv aq
```

## High profile diagnostics

Prefix `--inter --tools aq` or `--probe aq` with `--high N` for N row slices and an equal x264 thread budget. For sweeps, the optional `--preset superfast|veryfast|faster` immediately after the count selects the external reference. The default is veryfast. See the [Mac protocol](results/mac_protocol.md).

```sh
target/release/wmedia_bench --high 4 --inter --tools aq --qps 22,27,32,37 target/high 1920 1080 60 120 game1080.yuv
```

### Shared pool and bitrate changes

The native `shared` example preloads 120 frames of 1280×720 or 1920×1080 I420 and compares scoped workers, one session using four pooled workers and two simultaneous sessions sharing those same four workers. All four runs must produce identical packets. Frame latency includes waiting on the pool. Each run uses QP 30 and four slices. Each pair starts at a barrier and runs without pacing.

The optional final slice count on `soak` selects High profile. The example writes `latency.csv` for individual packet times, sizes, IDR flags and rate steps in addition to the per-second summary.

```sh
cargo run --release --locked -p wmedia_bench --features rayon --example shared -- game1080.yuv 1080
cargo run --release --locked -p wmedia_bench --example soak -- target/soak-high foreman.yuv aq 4
```

## Encode-only process timing

Use `--encode-only TOOLS QP` in place of `--probe TOOLS QP` with a packed I420 file. This reads the specified number of frames directly, checks packet timing and flags, writes Annex B and a latency CSV, and prints send-through-receive fps. It skips source staging, reconstruction output, external tools and metrics. Check the output against a separate verified probe before interpreting the timing.

The [Mac screen driver](results/mac_screen.py) times both command-line processes from launch to exit, including input reads and stream writes. It requires Python 3 and x264 on PATH. Use the six [protocol inputs](results/mac_protocol.md) named `game720.yuv`, `game1080.yuv` and likewise for `camera` and `screen`.

```sh
cargo build --release --locked -p wmedia_bench
python3 crates/wmedia_bench/results/mac_screen.py target/release/wmedia_bench target/inputs target/screen
```
