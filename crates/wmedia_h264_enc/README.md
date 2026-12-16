# wmedia_h264_enc

A pure Rust H.264 encoder for 8-bit progressive YUV420P. Fractional luma motion search and prediction use AVX2 on supported x86-64 processors and NEON on supported little-endian AArch64 processors, with portable scalar fallback. By default each accepted frame immediately produces one Annex B access unit. IDRs include SPS and PPS. The stream snapshot carries configuration for late consumers.

## Buffering and lookahead

All constructors default to `EncodingMode::ZeroLatency`, including the historical `live` constructor. Use `set_encoding_mode` before the first submission or after reset. `Live` inspects ten future pictures and `Recording` forty. Provide at least 11 or 41 input pool slots respectively. A successful submission retains one frame until its packet is returned. Query `in_flight()` for the current count. When full, drain before retrying. Call `finish` and receive up to `Output::End` even for a short clip.

The first buffered implementation uses a 32×18 luma preview, histogram changes and a following frame to distinguish cuts from flashes. A confirmed one-frame flash can use a non-reference P slice. The encoder retains the preceding reference for the return to the scene and keeps a separate diagnostic reconstruction of the flash. It protects long-lived anchors and spends less on transient frames outside CQP. These are frame-level heuristics. By default the stream uses display-order IDR/P pictures with PTS equal to DTS. Extra queueing delay is independent of encoding time.

Queued controls take effect on their designated input. A buffered encode error is reported on receive and blocks further output until reset. Reset discards queued pictures and unapplied controls. The immediate mode returns a rejected input to the caller on encode failure.

## ZeroLatency motion search

For [the Windows ZeroLatency measurements](../wmedia_bench/results/zero_realtime/README.md), use `encoder.set_tuning(Tuning::zero_realtime())?` before submitting input. Select ABR, independent CAVLC slices, subpixel motion and mode decision separately. The benchmark accepts `--tools zero-realtime` on the zero track. The preset is opt-in and adds no buffering.

On difficult blocks, `motion.neighbour_seeds` tries the touching partitions on the left and above before starting the integer diamond. With `motion.uniform_partitions` the encoder compares four motion-compensated SATDs per pixel. Low dispersion avoids additional split searches. Whole-block prediction, intra competition and residual coding remain available. Both switches apply to independent Baseline and Main slices.

To trade some search depth for speed, call `encoder.set_tuning(Tuning::zero_fast())?` with the same coding tools. This enables `motion.coherent_motion` on top of `zero_realtime`. It requires a full 16×16 block, a nonzero inferred skip vector and agreement among the touching left, upper and upper-right partitions. The encoder accepts that vector only if the mean absolute luma error does not exceed the capped bit price at the current QP. The selected vector still goes through ordinary residual and chroma coding. The [speed comparison](../wmedia_bench/results/zero_rows/README.md) uses `--tools zero-fast`.

This preset also enables `leading_rows` for independent Baseline slices. It rounds internal slice boundaries up to whole macroblock rows to shorten the last worker's share when the row count is uneven. For example, 45 rows over four slices become 12, 11, 11 and 11. The new boundaries change prediction availability and can affect quality at individual operating points. To keep the earlier slice boundaries, set `leading_rows = false` on the policy before applying it. Setting the policy can reallocate reference buffers before submission or after reset.

Both policies can reuse the full fractional prediction from a rejected skip probe. It is valid for one macroblock and its most recent reference. The projected search reads the batch costs directly inside the valid motion range, preserving the existing half-pixel tie order. Full blocks near borders share one padded batch with per-candidate motion checks. Cropped blocks keep the checked fallback.

These Rust adaptations use [OpenH264 v2.7.0 motion candidates and partition screening](https://github.com/cisco/openh264/blob/v2.7.0/codec/encoder/core/src/svc_base_layer_md.cpp) and [the dispersion test](https://github.com/cisco/openh264/blob/v2.7.0/codec/encoder/core/src/md.cpp). Distribute [the Cisco copyright notices, conditions and disclaimers](LICENSE-OpenH264) with the crate and its binaries alongside [Apache-2.0](./LICENSE).

## Intra prediction in independent CAVLC slices

With multiple CAVLC slices and mode decision enabled, `tuning.motion.cavlc_intra16 = Some(2)` allows one Intra16x16 prediction in place of sixteen Intra4x4 modes. The threshold is the largest horizontal or vertical change between adjacent luma samples, in units of the current SATD bit price. This applies to intra macroblocks in IDR and P pictures at QP 12 and above. The default `None` keeps the existing Intra4x4 path. Neither choice adds buffering.

## ABR feedback and inter decisions

Setting `tuning.abr = Some(Default::default())` caps the feedback QP at 43 while the ABR buffer holds at least 60% of its capacity. Every six percentage points below that level allow one more QP step. This soft ceiling applies before IDR and rate-change offsets. It never prevents a VBV retry, changes packet credit or adds filler. The recovery horizon becomes 60 frames. Leaving this option unset keeps uncapped feedback and the original 24-frame recovery. The dedicated near-repeat policy retains its own horizon.

For independent Baseline and Main slices, set `tuning.motion.moving_skip = Some(Default::default())` to probe complete moving blocks below QP 46. The inferred nonzero P_Skip vector must pass a luma MSE check, a bound on each signed 4×4 error sum, a bound on their combined squared energy and separate U and V MSE checks. This allows alternating noise while guarding against brightness drift. The ordinary MSE budgets remain lower bounds. Stationary vectors, quiet bands and cropped blocks retain their original checks. The option is off by default.

The motion policy separates three decisions. `simple_skip_discount` subtracts QP steps for the early skip probe in independent Baseline and Main slices below QP 46. `vector_price_cap` bounds the motion search bit price. `inter4_price` scales the bit price before squaring it for the 4×4 residual test. The defaults are 0, 12 and 16 sixteenths respectively.

For independent Baseline and Main slices, `tuning.motion.coarse = Some(Default::default())` caps the vector bit price at 24 starting at QP 46. In moving bands the skip MSE limit rises quadratically from QP 46 to 50. QP 51 retains its full skip allowance. These choices affect encoder decisions only.

## Scrolling screen captures

For High profile, set `tuning.motion.scroll = Some(Default::default())` before calling `set_tuning`. A P picture can propose a longer vertical displacement when the normal strip search finds no translation. The full block still competes on prediction cost. `ScrollSearch` exposes the distance in luma pixels, the minimum mean change and the maximum relative error of a hint. The default policy reaches 256 pixels. In buffered modes the encoder checks adjacent input pictures for a common vertical shift in multiple strips. Live also recognizes a still window when every following preview differs by less than one luma unit on average. Only a matching window enables the extended reference margins. Immediate mode reserves them unconditionally when the policy is enabled.

During encoding a stationary band or two adjacent strips agreeing on a long displacement can use less search effort. The policy caps diamond iterations, the early exit divisor and the skip QP discount at 1, 2 and 0 respectively. To keep the ordinary search effort, set the three caps to the corresponding values from `tuning.motion`. The caps last for one picture and its retries.

Each reference can read up to one neighbouring slice in either direction. More slices can limit reach. Larger reference margins use extra memory and copy bandwidth. Leave this disabled for ordinary camera and game footage.

## Intra prediction on P pictures

High sessions with RDO can set `tuning.motion.intra_probe = Some(Default::default())`. The lookahead compares the mean luma change between successive previews with horizontal and vertical detail sampled four pixels away. A ratio of at least 250% activates the probe. While evidence remains in the queue, a ratio of 100% can sustain it. A stationary pair cannot renew the signal. Forced IDRs separate the histories. Set `change_percent` to zero to run the probe unconditionally.

Live can also activate this probe on intermittent motion by setting `probe.cadence_min_change = std::num::NonZeroU8::new(6)`. Look for two changes at or above this mean absolute luma difference, each immediately followed by a difference below one. Measure in display order on the preview grid up to the next detected cut, forced IDR or bitrate change. This optional signal only adds a candidate to the existing decision. Every input keeps its timing and undergoes normal coding, including local luma and chroma changes.

After inter partition selection, the optional probe estimates how much texture remains after subtracting the mean of each 8×8 luma quadrant. It adds a configurable price of 12 estimated bits. When the result beats the best inter cost at QP 12 or higher, the encoder uses Intra16×16 for smooth blocks and Intra8×8 otherwise. The largest difference between adjacent luma samples must be below `edge_threshold` for Intra16×16. The default threshold is 8. The source means are used only to select a mode. Actual predictions use reconstructed neighbours.

The probe can spend fewer bits on newly exposed smooth regions in fast motion. It can also displace a good reference match. It bypasses the regular intra and older-reference comparison on a win. It is disabled by default and inactive without RDO.

## Experimental Live ABR policy

Use `Tuning::live_balanced()` for the [Windows Live comparison](../wmedia_bench/results/live_balanced/README.md). The benchmark name is `live-balanced`. Start with a fresh High encoder with CABAC, subpixel search, mode decision, variance AQ and ABR. The preset only sets tuning parameters. Enable the coding tools separately before sharing the stream description.

```rust
# use wmedia_h264_enc::{H264Encoder, EncodingMode, Tuning};
# fn configure(encoder: &mut H264Encoder) -> Result<(), wmedia_h264_enc::Error> {
encoder.set_encoding_mode(EncodingMode::Live)?;
encoder.set_directional_intra(true)?;
encoder.set_rdo(true)?;
encoder.set_b_frames(true)?;
encoder.set_tuning(Tuning::live_balanced())?;
# Ok(())
# }
```

The policy allows ten QP steps below the initial bits-per-pixel estimate after startup, compared with two by default. This lets low-motion pictures use more of the available bitrate. Every packet still has to fit the VBV credit. The P search includes the unrounded spatial predictor and tightens the skip error ceiling. At low QP it uses a minimum bit price for deciding when to try partitions and intra modes. Disposable B pictures can skip the list searches if the inferred prediction passes separate luma and chroma error checks. The [Recording coefficient search](../wmedia_bench/results/inter4/README.md) stays off.

For the [projected motion experiment](../wmedia_bench/results/live_balanced/projected/README.md), set `tuning.motion.projected_refinement = true` on a mutable copy of `Tuning::live_balanced()` before calling `set_tuning`. The search combines the best horizontal and vertical offsets and verifies that diagonal, the best axis and the spatial predictor against the integer match. The benchmark accepts `WMEDIA_BENCH_PROJECTED=1`. This option stays off by default. Both search modes reuse the interpolated P prediction when the SATD trial starts with the same vector.

Enable the [gradient experiment](../wmedia_bench/results/live_balanced/gradient/README.md) with `tuning.motion.gradient_refinement = true` or `WMEDIA_BENCH_PROJECTED=gradient` in the benchmark. It implies projected refinement. When the verified axial candidate wins, the encoder uses the local image gradients to estimate both components together. A distinct proposal must strictly improve the full-grid motion cost. This option defaults to off.

For [Live with motion refinement](../wmedia_bench/results/live_balanced/dc/README.md), use `Tuning::live_refined()` in the example above. It combines the balanced policy, projected search, gradient estimation and `motion.dc_penalty`. The last option penalizes coherent brightness differences per 8×8 quadrant when scoring P motion candidates. It leaves the final reconstructed distortion and CABAC price unchanged. The benchmark accepts `--tools live-refined` on the Live track. Both presets are opt-in.

## Temporal allocation

After choosing Live or Recording, call `encoder.set_mb_tree(true)?` before submitting frames. Enable `CodingTools::variance_aq` and use ABR, CBR or CRF. This experimental option is off by default. Reset preserves the setting. Calling `set_encoding_mode` clears it. The stream description, timestamp rules and queue bounds stay the same.

A low-resolution motion search estimates how much future pictures depend on each block. The encoder combines a bounded temporal QP reduction with spatial AQ on reference pictures. It stops propagation at detected cuts, forced and periodic IDRs and bitrate changes. Short tails use only the remaining inputs. The base estimate follows adjacent display frames. With temporal AQ and B pictures enabled, a positive `Tuning::b_dependency_strength` adds protection to the scheduled future P anchor. Each B preview compares its motion matches against the reconstructed past and the source of that future anchor. The strength is in sixteenths of a QP step per full dependency. Zero skips this extra analysis.

With temporal AQ enabled, `tuning.motion.temporal_seed = true` lets High-profile P search trace a block through the queued source frames to its previous anchor. A scene boundary or an unreliable link cancels the trace. Difficult blocks test the resulting vector against the reconstructed reference before starting the diamond search. This option adds no lookahead or retained pixel buffers. It defaults to off.

Set `tuning.groups.pan_limit` when temporal AQ and B pictures are enabled. `PanLimit::PerStep` limits the share of blocks moving more than eight luma pixels along either axis between adjacent inputs. `PanLimit::AnchorPath` traces motion back to the previous anchor and tests net displacement against a configurable pixel distance. Only paths with a reliable match at every step count toward the limit. The denominator includes all blocks. The planner shortens the group or uses an adjacent P picture. This optional test reuses the motion fields. The default is `None`.

## Motion changes inside a Live GOP

For Live ABR with reordered RDO, set `tuning.groups.live_motion_run` to a nonzero number of future transitions, up to the ten-frame lookahead depth. In a GOP that began quietly, a consecutive run above `motion_floor` makes the moving-scene thresholds available at the current decision. A scene cut, forced IDR, scheduled bitrate change or GOP limit ends the run. The decision does not persist into subsequent groups. The B-picture checks still apply on both sides of the input. The default is `None`.

## Motion-aware Live startup

Set `tuning.live_startup = Some(Default::default())` for Live ABR with RDO. Before the first IDR, the encoder counts changes of at least 12 luma levels that reach 200% of local detail or immediately precede a near-repeat. It stops at cuts, forced or periodic IDRs and bitrate changes. The first qualifying transition alone earns no adjustment. Each additional one contributes one ninth of the maximum 16 QP steps, rounded down after summing. Short tails keep the same denominator.

This seeds the nominal QP used for feedback. The ordinary IDR offset still applies to the picture. It can trade first-picture detail for more credit on subsequent motion. Reset starts a new measurement. Later IDRs use ordinary feedback. All three parameters are configurable in `tuning::LiveStartup`. The option defaults to off.

## Live feedback over near-repeats

With Live ABR and RDO, `tuning.repeat_feedback = Some(Default::default())` enables an independent cadence detector. Two changes of at least six luma levels, each immediately followed by a mean change below one, activate it. A changing P picture followed by a near-repeat P in the same GOP and rate interval can share a single QP feedback step. After each packet fits, the encoder spends its actual bytes and applies that packet's fractional refill. The combined cost is compared with the sum of both goals. The default debt recovery horizon for pairs is 60 frames.

Near-repeats in this cadence get a temporary six-step QP increase and can qualify for the existing stationary-band test during motion. Skips still check all three planes. Small local updates may receive fewer bits. The offset does not feed back into nominal QP unless VBV forces a retry. See `tuning::RepeatFeedback` for the three controls. This option defaults to off and does not require the intra probe or a change to the B limit.

## Optional ABR protection under low credit

With High profile, ABR and mode decision enabled, set `tuning.vbv_skip = Some(Default::default())` before calling `set_tuning`. This opt-in policy increases the P_Skip error tolerance only below 25% credit and at slice QP 46 or above. The tolerance rises linearly with each of credit deficit and QP, reaching a maximum floor of 96 RMS sample units per plane at QP 51 and zero credit. See `tuning::VbvSkip` for all three controls. A retry recomputes the floor using its own QP. Each plane still has to pass its prediction check.

This can save credit for upcoming IDRs during sustained motion at low bitrate. It can also hide movement and fine detail. The option defaults to `None`. It leaves the bucket size, frame cadence and IDR policy unchanged. A packet that cannot fit still returns `BufferExceeded`.

## Buffered mode decisions

Use a High session with `CodingTools::mode_decision` and select Live or Recording before enabling these independent experiments. Both are off by default. Call the setters before submitting frames. Reset preserves the flags and selecting an encoding mode clears them.

- `set_rdo(true)` compares two finalists on ambiguous I/P macroblocks. It uses visible reconstructed YUV squared error and the fractional CABAC cost of the complete macroblock. It considers Intra16×16 on smooth regions, tightens the early skip test and reduces the rounding bias for 8×8 inter residuals. Simple and partitioned P predictions can also use 8×8 transforms when residuals are correlated. With AQ, one-step P block QP changes reuse the previous signalled value. Recording also compares transform sizes on costly whole-block inter predictions.
- `set_directional_intra(true)` adds six directions for Intra4×4 and Intra8×8. The search checks reconstructed edge availability and skips additional directions when an orthogonal or DC prediction already has low cost.

Under High RDO, `tuning.structural_rdo` blends plain squared error with a local contrast penalty when comparing reconstructed macroblocks. Each visible 8×8 luma region contributes its mean error at the original price. Loss of contrast increases the price of the remaining error. Chroma and bit costs are unchanged. Zero keeps plain SSE and skips the extra work. Set 16 for full weighting. This experimental score is distinct from the benchmark's decoded SSIM.

Under High RDO, `tuning.inter8_rate = 16` enables a two-state coefficient trellis for P-picture 8×8 luma with the full RDO price. The unit is 1/16 of that price. Zero keeps the existing rounding path. CABAC contexts stay frozen during coefficient search. See [quality and CPU results](../wmedia_bench/results/coeff_review.md).

With the optional `residual-stats` feature, `encoder.residual_bits_q8()` reports the last output's CABAC residual costs in 1/256 bits, ordered as intra Y, inter 4×4 Y, inter 8×8 Y and combined chroma. It returns `None` for CAVLC, before the first output and after reset. This diagnostic excludes block patterns, QP deltas, PCM and NAL overhead.

With Recording and RDO enabled, set `tuning.inter4_rdo` to `tuning::Inter4Rdo::Incremental` before `set_tuning` to try experimental 4×4 P-picture luma refinement. At QP 12 and above it compares the original block with up to four independent one-level reductions using clipped pixel error and frozen CABAC estimates. `Full` recomputes each inverse for comparison. Both preserve whole-block discard and skip intra, B pictures, chroma and 8×8 transforms. The default is `Off`. See the [Windows search and quality results](../wmedia_bench/results/inter4/README.md).

## Tuning and reference capacity

`Tuning::default()` preserves the measured policy. Read `encoder.tuning()` to change individual settings. Apply the changes before submitting input or after reset. Invalid combinations leave the previous settings intact. Reset preserves the policy. Changing costs leaves the stream snapshot intact.

```rust
use std::time::Duration;
use wmedia_h264_enc::{EncodingMode, H264Encoder, Tuning};
# fn configure(encoder: &mut H264Encoder) -> Result<(), wmedia_h264_enc::Error> {
// Start with a native encoder built with mode_decision.
encoder.set_encoding_mode(EncodingMode::Live)?;
let mut tuning = Tuning::live_game();
tuning.motion.live_iteration_floor = 3;
encoder.set_tuning(tuning)?;
encoder.set_live_search_budget(Some(Duration::from_millis(15)))?;
# Ok(())
# }
```

`Tuning::live_game()` adds three estimated bits of cost to zero displacement during priced motion search. It leaves the coding tools and buffering mode to the caller. A negative `motion.zero_penalty` penalizes nonzero displacement instead. See the [quality and speed trials](../wmedia_bench/results/policy_review.md).

The optional Live budget measures work inside receive for each emitted picture, including retries. It excludes input submission, time in the queue and application work. When cumulative excess time reaches one budget, the next picture gets one fewer diamond iteration per scale. At two budgets the cap drops to the configured floor, bounded by the original cap. All slices and retries use the same policy. Spare time restores depth. Inspect `effective_motion_tuning()` for the next picture. This soft target cannot guarantee a deadline and can change the encoded bytes between runs. The default `None` avoids clock reads. Reset clears accumulated debt and keeps the target. Selecting an encoding mode disables feedback. Timed search requires Live with mode decision on a native target.

For High sessions, `set_p_references(PReferences::Two)` reserves two short-term slots even without B pictures. RDO can then try the older anchor on P pictures. `One` restricts P search while retaining both prediction directions for B. The default `Auto` searches both only in reordered Recording RDO. Configure reference capacity and reordering before taking the stream snapshot, since either can replace the parameter sets. P search depth alone leaves timestamps and input limits unchanged.

## Adaptive B pictures

```rust
use wmedia_core::{TimeBase, Video};
use wmedia_h264_enc::{CodingTools, EncodingMode, Entropy, H264Encoder, RateControl};
let size = Video { width: 1280.try_into().unwrap(), height: 720.try_into().unwrap() };
let interval = TimeBase::new(1, 60).unwrap();
let clock = TimeBase::new(1, 90_000).unwrap();
let tools = CodingTools {
    entropy: Entropy::Cabac, subpixel: true, mode_decision: true, variance_aq: true,
};
let mut encoder = H264Encoder::high(size, interval, clock, 60,
    RateControl::Crf(27), tools, 4.try_into().unwrap()).unwrap();
encoder.set_encoding_mode(EncodingMode::Recording).unwrap();
encoder.set_b_frames(true).unwrap();
let stream = encoder.stream().clone();
```

Enable this experiment on a fresh or reset High session after selecting Live or Recording. Changing the advertised layout replaces the immutable stream description. Share the new snapshot with downstream consumers. Switching back to ZeroLatency disables reordering. Input timestamps must be present and strictly increasing in the packet clock. Select a clock fine enough for the nominal frame period.

For display frames 0, 1, 2 the encoder can deliver I0, P2, B1. In frame ticks this gives PTS 0, 2, 1 and DTS −1, 0, 1. The first DTS may be negative even if no pair is ultimately selected. Consume packets in decode order and associate `reconstruction()` with the returned packet's PTS. Drain the queue on finish. Both modes keep their original input bounds.

With RDO enabled, coded B blocks use spatial Direct when both lists match the inferred motion, even if coefficients remain. Recording CRF with RDO permits small-motion pairing. Live ABR with RDO also permits it in GOPs that start with motion, subject to the VBV headroom and QP checks. Multi-slice Live ABR with reordered RDO screens for quiet GOPs, frames and bands before relaxing the per-block YUV skip threshold.

In reordered Recording with RDO, eligible P macroblocks also test an older short-term reference. Both anchors stay available across disposable B pictures. In motion-heavy GOPs, CRF gives more weight to the IDR and alternates the QP offsets of paired anchors. With temporal AQ enabled and a limit of two or three B pictures, Recording CRF compares group costs over the next twelve inputs or fewer. See the [measurements and limitations](../wmedia_bench/results/dual_review.md).

The shorthand `set_b_frames(true)` limits each group to one B picture. Call `set_max_b_frames` with a value from 0 to 3 to disable B pictures or allow longer groups. For example, with a limit of three, I0, P4, B1, B2, B3 have PTS 0, 4, 1, 2, 3 and DTS −1, 0, 1, 2, 3. Only one future anchor waits for presentation. Reset preserves the limit. Selecting a new buffered mode while reordering is active restores the limit to one.

Each slice allocates a third picture buffer when an older anchor must survive the next trial. A fourth buffer is allocated lazily for B output when another B picture follows or both anchors are needed for P prediction. A B picture uses one reference in each direction. Each 16×16 block selects a forward, backward or averaged candidate using luma error and estimated costs for vector differences and prediction direction. Spatial direct skip is used when its inferred motion matches and no coefficients remain. A disposable B picture skips deblocking and never becomes a reference. Outside fixed QP the default B offset is +9 from that picture’s own nominal QP. The final gap to a neighbouring P can differ under rate control. Set `qp.b_after_odd` and `qp.b_after_even` by the ordinal of the paired P anchor, and `qp.outer_b_delta` for the two outer positions of a three-B group. These offsets apply to disposable B pictures. Pairing requires motion on both sides and enough rate-control headroom. Cuts, flash detection, queued controls and the GOP boundary can shorten a group.

### Optional partitions and hierarchical B groups

Set `tuning.b_prediction.partition_cost = Some(8)` to try 16×8, 8×16 and 8×8 B partitions. Each can select either list or their average using the two whole-block motion winners. With RDO, the winner challenges the unsplit prediction on reconstructed YUV and CABAC cost. Setting `tuning.motion.subpartition_cost = Some(3)` also lets High RDO try 8×4, 4×8 and 4×4 P partitions where coarse motion differs. Both values price each extra partition in estimated bits. Both default to `None`. See [measured tradeoffs](../wmedia_bench/results/partition_review.md).

```rust
# use wmedia_h264_enc::{H264Encoder, EncodingMode};
# fn configure(encoder: &mut H264Encoder) -> Result<(), wmedia_h264_enc::Error> {
encoder.set_encoding_mode(EncodingMode::Recording)?;
encoder.set_max_b_frames(3)?;
encoder.set_b_pyramid(true)?;
let mut tuning = encoder.tuning();
tuning.qp.reference_b = 6;
tuning.b_prediction.partition_cost = Some(8);
encoder.set_tuning(tuning)?;
let stream = encoder.stream().clone();
# Ok(())
# }
```

A full group emits I0, P4, B2, B1, B3 with DTS −2, −1, 0, 1, 2 in frame ticks. B2 can be referenced by B1 and B3. Short groups use disposable B pictures and retain two slots of initial DTS lead. The stream advertises four reference slots. The encoder holds up to five pictures per slice for the two P anchors, the midpoint, the last output and ongoing work. Reset preserves the option. Changing mode or reducing the limit clears it. The group planner may still select a shorter interval.

## Immediate IDR/P encoding

```rust
use wmedia_core::{TimeBase,Video};
use wmedia_h264_enc::{H264Encoder,RateControl};
let size=Video{width:1280.try_into().unwrap(),height:720.try_into().unwrap()};
let interval=TimeBase::new(1,60).unwrap();
let clock=TimeBase::new(1,90_000).unwrap();
let rate=RateControl::Cbr{bitrate:6_000_000,vbv_buffer:6_000_000};
let mut encoder=H264Encoder::live(size,interval,clock,120,rate).unwrap();
encoder.set_bitrate(4_500_000).unwrap();
encoder.request_idr();
```

The GOP length includes the IDR. The next accepted frame consumes an IDR request and restarts the GOP. Backpressure, unsupported input and failed encoding leave the previous reference and request intact. A reset clears both and starts at an IDR. Bitrate updates affect the next accepted frame. The queued packet stays unchanged.

- One filtered short-term reference, 16×16 full-pel diamond search within ±16 samples, chroma interpolation, motion-vector prediction, CAVLC residuals and P_Skip. The reconstructed planes include in-loop filtering.
- `Cqp` sets the slice QP. `Crf` adjusts a base factor by sparse luma activity and picture type. Both accept 0–51. The factor is specific to this encoder.
- `Cbr` starts with a full bit budget. Each accepted frame refills it at the nominal frame interval, carrying fractional bits. The controller adjusts QP, retries over-budget frames up to QP 51 and adds filler NALs for unused credit when space permits. An impossible frame returns `SubmitError::Failed(frame, Error::BufferExceeded)`. Re-encoding can increase latency. Targets are capped at 50 Mbit/s and buffers at 62.5 Mbit. The buffer must hold at least one nominal interval and the interval must allow at least 48 bits.
- This is an initial frame-level controller. No wall-clock pacing or HRD signalling. Signalled level alone does not guarantee rate conformance.

## Optional coding tools

Use `H264Encoder::with_tools` with the same arguments as `live` and a final `CodingTools` value. The defaults preserve the CAVLC path. Set `entropy` to `Entropy::Cabac` for progressive Main profile. This changes the SPS and PPS before the first packet and uses initialization set 0 on P slices. Contexts restart on each slice and retry. The frame context and range tables use numeric data from [OpenH264 v2.6.0](https://github.com/cisco/openh264/blob/v2.6.0/codec/common/src/common_tables.cpp). Include [the BSD notice](LICENSE-OpenH264) in distributions.

Enable `subpixel` to refine the integer winner at half- and quarter-sample offsets. A sparse diamond search nominates a candidate for a full visible-block cost check. The reference path uses six-tap luma filtering with an unrounded diagonal intermediate and bilinear chroma interpolation at eighth-sample resolution. Motion prediction and deblocking use quarter-sample units. Both entropy modes support refinement.

Enable `mode_decision` for rate-weighted SATD comparisons between 16×16, 16×8, 8×16 and 8×8 P partitions. The encoder tries Intra4×4 on expensive P macroblocks and estimates the cost of dropping weak inter luma residuals. P_Skip still requires its inferred vector and zero coded residual. This is a single-reference approximation with a shared candidate set. It can trade quality for bitrate at the same QP.

On High, the motion search probes spatial and temporal neighbours when the initial match is poor. A partition can reuse a neighbour or a strip translation even when the whole block preferred another vector. This changes encoder decisions only. The decoder still infers the same motion predictor from the coded neighbours. See the [P-picture comparison](../wmedia_bench/results/anchor_review.md).

Enable `variance_aq` to adjust QP by at most three steps per macroblock. The activity is the integer log₂ of one plus visible luma variance. Weight the frame mean by activity to keep flat backgrounds from dominating screen content. Low-activity areas receive lower QPs. The offsets taper to zero at base QP 51. A skipped or zero-pattern block inherits the running QP. The slice QP remains available via `last_qp()`.

```rust
use wmedia_core::{TimeBase, Video};
use wmedia_h264_enc::{CodingTools, Entropy, H264Encoder, RateControl};

let size = Video { width: 1280.try_into().unwrap(), height: 720.try_into().unwrap() };
let interval = TimeBase::new(1, 30).unwrap();
let tools = CodingTools {
    entropy: Entropy::Cabac,
    subpixel: true,
    mode_decision: true,
    variance_aq: true,
};
let encoder = H264Encoder::with_tools(
    size, interval, interval, 60, RateControl::Cqp(30), tools,
).unwrap();
```

## P2.1 scalar search and skip

The integer search checks a horizontal or vertical scroll candidate within ±16 pixels after the diamond search. A staggered 16×16 luma sample grid per 256-pixel-wide strip keeps a static sidebar independent of a moving viewport. Quiet or narrow strips omit the strip candidate. A candidate must halve the sampled difference from zero motion and win on full macroblock cost to replace the local result.

When the best match still has a high cost, the search also considers the previous picture's co-located vector and individual neighbours. A 64×64 region can request a sparse two-dimensional search in its interior. The result is cached across macroblocks and QP retries for this input. Only the full-block cost can select the vector.

`RateControl::Abr` bounds bursts with the same bit credit as CBR and emits no filler. A cold start estimates QP from bits per pixel. Feedback repays a burst over subsequent frames and treats IDR cost separately. The target is a long-run aim. Static sequences may undershoot and short sequences can spend initial credit.

CBR and ABR retries reuse the slice allocation and motion hints. At row boundaries, a lower bound on Annex B size can reject an over-budget trial before it finishes. The encoder increases QP by eight on early overruns below QP 36 and by four otherwise, up to 51. Completed trials are checked again after escaping. Rejected trials never become references.

The CBR controller responds to a bitrate drop on the next accepted frame, including a forced IDR. The starting QP increases by roughly six per halving, capped at twelve. It compares the last accepted rate with the latest request, so superseded updates and rejected submissions do not compound the increase. All-skip P pictures stop lowering QP once it reaches 26 or below. The [live diagnostic](../wmedia_bench/results/README.md#p21-local-motion-and-rate-control) reports the trade-off between peak packet size, quality and subsequent buffer use.

In the exact-match path a zero-cost luma match can bypass the transform and entropy trial only for complete macroblocks with the inferred skip vector, integral chroma positions and identical U and V. Separately, the early P_Skip probe checks visible luma and chroma error at the inferred vector. A zero-vector probe on cropped blocks copies the complete reference footprint to preserve coded padding. Zero luma coefficients bypass inverse transformation. An all-skip slice has zero boundary strengths throughout.

## P0 intra-only compatibility

`IntraEncoder::new` keeps the unfiltered, constant-QP, all-IDR comparison path. The submission and draining API below is shared by both modes.

```rust
use wmedia_core::{Encoder, FramePool, Output, Session, TimeBase, Timestamp, Video, Yuv420p};
use wmedia_h264_enc::IntraEncoder;

let size = Video { width: 320.try_into().unwrap(), height: 180.try_into().unwrap() };
let interval = TimeBase::new(1, 30).unwrap();
let clock = TimeBase::new(1, 90_000).unwrap();
let mut encoder = IntraEncoder::new(size, interval, clock, 26).unwrap();
let mut pool = FramePool::<Yuv420p>::new(size, 1).unwrap();
let mut image = pool.try_acquire().unwrap();
for plane in 0..3 {
    image.plane_mut(plane).unwrap().0.fill(if plane == 0 { 16 } else { 128 });
}
let mut frame = image.freeze();
frame.pts = Some(Timestamp { ticks: 1, time_base: interval });
encoder.send(frame).unwrap();
let Output::Ready(packet) = encoder.receive().unwrap() else { panic!() };
assert_eq!(packet.timing.pts, Some(3_000));
assert!(packet.data.starts_with(&packet.stream.codec.init_data));
assert!(packet.flags.random_access);
encoder.finish().unwrap();
assert!(matches!(encoder.receive(), Ok(Output::End)));
```

## P0 constraints

- Even visible dimensions, with edge replication and SPS cropping to cover non-multiple-of-16 sizes. High profile signals level 4.2 when picture size and nominal macroblock rate fit, then level 5.0 for larger inputs such as 2340×1080 at 30 fps. Baseline and Main retain the level 4.2 limits. Constant QP has no VBV or bitrate enforcement. A signalled level does not guarantee rate conformance.
- QP 0–51, Constrained Baseline, one slice, CAVLC, Intra4×4 vertical/horizontal/DC luma selection, chroma DC prediction, integer transforms and in-loop reconstruction. An oversized or unrepresentable block uses I_PCM. QP 0 is still lossy. Deblocking is disabled in the slice header.
- One output slot. Drain it before sending again or recover the frame from `SubmitError::Full`. PTS maps directly to the configured packet time base. Raw Annex B cannot preserve arbitrary application timestamps by itself.
- Picture buffers are reused. Output bitstreams still allocate. Use the live constructor above for inter prediction and rate control.

To compare all three reconstructed planes against a separately installed FFmpeg executable, run the following command from the repository root.

```sh
cargo test --locked --release -p wmedia_h264_enc --test intra -- --include-ignored
```

## Profiles and slice workers

`H264Encoder::with_slices` accepts the same arguments as `with_tools` plus a nonzero slice count. It selects Constrained Baseline for CAVLC and Main for CABAC. Independent slices use the same rate-weighted search as High, with a more permissive zero-motion error budget on near-static regions. All three planes are checked before committing a skip. At coarse QPs the motion price and skip error budget are capped to protect moving detail. Non-High profiles lift the cap from QP 46 to leave room for tight buffer retries.

`H264Encoder::high` takes the same arguments as `with_tools` followed by a nonzero slice count. Use CABAC. The High subset uses 8-bit 4:2:0 and flat scaling. With mode decisions enabled, smooth intra regions can use Intra8×8 with filtered DC, horizontal or vertical prediction. Sharp edges retain Intra4×4. Correlated whole-block inter residuals can use the 8×8 luma transform. The PPS advertises transform-size signalling. It can seed the search with a shared translation up to 48 pixels and uses a QP-dependent motion cost. Mode decisions include an early P_Skip test on all three planes, directional chroma prediction and a signalling cost for Intra4×4 luma modes. Each access unit contains one to sixteen row slices, at most one per macroblock row. Wasm supports a single slice.

Each slice owns its reference, entropy state and motion search. Multi-slice encoding uses scoped workers including the caller, with no global pool. AQ statistics are local to a slice. Prediction and filtering respect independent slice boundaries. A frame commits all references together after the complete packet fits the VBV budget. The optional contiguous reconstruction is assembled on first access. Slice count can change the encoded bytes and compression efficiency.

### Shared scheduling

On native targets, enable the optional `rayon` feature (`h264_rayon` on the facade) and pass an application-owned `Arc<rayon_core::ThreadPool>` to `encoder.set_slice_pool(Some(pool))`. Multiple sessions can share the same fixed worker budget. Pass `None` to restore scoped workers. The pool schedules the existing slice partition, so a different worker count does not change the bitstream. A single-slice encoder always uses the caller. The encoder never initializes a global pool.

With the native `rayon` feature, `set_parallel_lookahead(true)` allows temporal AQ of the newest queued input to run alongside an independent encoding decision. `set_parallel_b_frames(true)` overlaps the first B picture's spatial AQ and forward motion hints with coding of its future anchor. This also works with a single B picture. Only the committed past anchor and source pixels are needed. A three-B pyramid prepares its reference midpoint first. Groups with two disposable B pictures may also encode them together, reserving one extra working picture, scratch storage and slice payloads on demand. Each output still commits in decode order. A QP mismatch or insufficient VBV credit can discard speculative work. Select these options before input or after reset. Both default to off, use only an injected pool with at least two workers, and stay inactive under a Live time budget. Neither changes queue depth. All work finishes inside receive.
