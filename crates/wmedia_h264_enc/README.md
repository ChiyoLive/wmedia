# wmedia_h264_enc

A pure Rust H.264 encoder for 8-bit progressive YUV420P. Fractional luma motion search and prediction use AVX2 on supported x86-64 processors and NEON on supported little-endian AArch64 processors, with [portable `fearless_simd` kernels](../wmedia_dsp/src/h264/portable/mod.rs) for fallback. By default each accepted frame immediately produces one Annex B access unit. IDRs include SPS and PPS. The stream snapshot carries configuration for late consumers.

The encoder owns quantization matrices, rounding biases, scan order, trellis decisions and mode selection. It calls the [shared DSP kernels](../wmedia_dsp/README.md#h264-coefficient-arithmetic) for DC transforms, coefficient arithmetic and prediction costs. The same kernels handle individual transform blocks and the portable batch quantizer.

## Default presets

`H264Config::preset` returns the settings we recommend for a mode. Change what the application needs and pass the result to `H264Encoder::new`. The presets are frozen as `mac-dev4` and are the same on every platform. `ZeroLatency` defaults to Constrained High (`640cXX` with VUI `max_num_reorder_frames = 0` and immediate output); call `H264Config::preset_with_profile(EncodingMode::ZeroLatency, Profile::Baseline, rate)` for the Constrained Baseline WebRTC fallback. `H264Config::basic` starts from a plain Constrained Baseline configuration for experiments and older comparisons.

```rust
use wmedia_core::{ColorTags, TimeBase, Video};
use wmedia_h264_enc::{EncodingMode, H264Config, H264Encoder, RateControl};
# fn main() -> Result<(), Box<dyn std::error::Error>> {
let size = Video { width: 1920.try_into()?, height: 1080.try_into()? };
let interval = TimeBase::new(1, 60).unwrap();
let clock = TimeBase::new(1, 90_000).unwrap();
let rate = RateControl::Abr { bitrate: 8_000_000, vbv_size: 8_000_000 };
let mut config = H264Config::preset(EncodingMode::Live, rate);
config.slices = 8;
config.color = Some(ColorTags::BT709);
config.search.qp.disposable_b = 3;
let mut encoder = H264Encoder::new(config, size, interval, clock)?;
# Ok(())
# }
```

The encoder checks all settings together. An error names the setting and what it needs. `encoder.config()` returns the settings in use. Before the first picture and after a reset, `encoder.reconfigure` accepts any change. While pictures are being encoded it accepts a new bitrate and another thread pool, and `set_bitrate` is a shortcut for the first.

With the `rayon` feature, set `config.threads = Threads::pool(pool)` with one thread per slice. Unless `threads.pictures` says otherwise, the encoder then also schedules up to five pictures at once in Live and twelve in Recording. This changes the bitstream compared with one picture at a time. The number of threads does not. Release builds need thin LTO and one codegen unit in the application's own workspace to reach the measured speed.

Live and Recording write B pictures, so packets arrive in decode order. Pass both PTS and DTS to the container or transport. For RTMP, send the DTS as the timestamp and PTS minus DTS as the composition time.

`color` writes the colour primaries, transfer, matrix and range to the stream. Nothing is written by default and samples are never converted. Tag the stream with whatever the application used to produce its YUV.

A test compares short streams of all three modes with stored hashes. Speedups must leave them unchanged. Change them only together with a new quality comparison.

## Choosing a software encoder

The [four-encoder study](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md) compares 28 public 720p and 1080p clips on AMD EPYC 7B13 and Google Axion. Each encoder ran alone on eight virtual CPUs. The [overview chart](../wmedia_h264/README.md#software-encoder-comparison) shows throughput and bitrate at equal VMAF for each task. [Release criteria](../wmedia_bench/research/video/enc/protocols/tracks_protocol.md) are separate.

**WebRTC.** Check the profile and level negotiated by the peer. In ZeroLatency Baseline both wmedia and x264 veryfast with zerolatency met the [frame deadlines](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#one-session) on all 28 clips on both machines. In High, wmedia ran at 1.03× x264 on EPYC and 1.84× on Axion. On EPYC, x264 delivered on time on 28 clips, OpenH264 on 27 and wmedia on 25. OpenH264 used the least CPU time per High frame there, 9.7 ms against 24.6 for x264 and 33.0 for wmedia.

**Broadcast.** Live and x264 veryfast both used ten frames of lookahead. Including reordering and buffering, the observed maximum wait was 12 later inputs for wmedia and 28 for the x264 CLI. At the timed settings, wmedia used a median 39% of the requested bitrate and x264 used 92%. On the [five clips where all four stayed close to target](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#rate-control), wmedia ran at 0.91× x264 on EPYC and 1.40× on Axion.

**File export.** These are paired medians against x264 medium on the 25 clips where all five configurations reached VMAF 90 ±1. Higher speed shortens the export. Lower bitrate reduces file size. The [full results](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#exports-near-vmaf-90) include absolute speeds, memory, the measured quality band and [exceptions](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#exceptions).

| Recording configuration | Matches | EPYC speed | EPYC bitrate | Axion speed | Axion bitrate |
|---|---:|---:|---:|---:|---:|
| wmedia | 27/28 | 1.17× | 0.95× | 1.83× | 0.95× |
| x264 medium | 28/28 | 1.00× | 1.00× | 1.00× | 1.00× |
| OpenH264 high complexity | 28/28 | 2.84× | 1.66× | 2.56× | 1.66× |
| rusty_h264 Fast, adaptive B pictures | 26/28 | 0.63× | 1.40× | 0.33× | 1.41× |
| rusty_h264 Fast, parallel GOPs | 28/28 | 1.20× | 1.40× | 0.73× | 1.41× |

**Worker count.** The streaming API of rusty_h264 uses one encoder thread. Under the [one-worker I/P control](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#one-worker) at High QP 34, wmedia ran at 0.98× rusty_h264 Fast on EPYC and 2.19× on Axion. With ABR it ran at 3.97× and 5.08× while producing 0.47× the bitrate on both. For server sizing see the [concurrent sessions](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#concurrent-streams) and [per-clip data](../wmedia_bench/research/video/enc/protocols/encoder_comparison.csv).

On [Apple M1](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#apple-m1-supplement) we repeated the four tasks on eight of the same clips. At VMAF 90 ±1, wmedia ran at 1.95× x264 medium and used 0.95× the bitrate. See the supplement for the other encoders and a comparison of all three machines on those eight works.

### Integration and controls

| Encoder | Integration and controls | Parallelism exercised | Declared code license |
|---|---|---|---|
| wmedia, `mac-dev4` | Rust, optional Rayon. [`request_idr` and `set_bitrate`](src/lib.rs) take effect on accepted input | Slices, plus a picture pipeline for Live and Recording | [Apache-2.0 AND BSD-2-Clause](Cargo.toml) |
| x264 r3222 | External CLI. `--qpfile` and `--zones` schedule frame types and rate changes | Sliced threads with zerolatency, frame threads with lookahead | GPL-2.0-or-later as reported by `x264 --version` |
| [OpenH264 2.7.0](https://github.com/cisco/openh264/releases/tag/v2.7.0) | C/C++, [`ForceIntraFrame`](https://github.com/cisco/openh264/blob/v2.7.0/codec/api/wels/codec_api.h#L323) and [`ENCODER_OPTION_BITRATE`](https://github.com/cisco/openh264/blob/v2.7.0/codec/api/wels/codec_app_def.h#L112) | Fixed slices, automatic worker count | [BSD-2-Clause](https://github.com/cisco/openh264/blob/v2.7.0/LICENSE) |
| [rusty_h264 1.0.0](https://github.com/Remade-With-Rust/rusty_h264/tree/1561cf1be16e1c1724995518f817f2832894ff11) | Rust, default SIMD feature. [`request_keyframe`](https://github.com/Remade-With-Rust/rusty_h264/blob/1561cf1be16e1c1724995518f817f2832894ff11/crates/rusty_h264-encoder/src/lib.rs#L1023) and a configured bitrate | Serial immediate output, separate whole-clip paths with adaptive B pictures or parallel GOPs | [BSD-2-Clause](https://github.com/Remade-With-Rust/rusty_h264/blob/1561cf1be16e1c1724995518f817f2832894ff11/Cargo.toml) |

These are the interfaces and builds used for comparison. The benchmark does not exercise live control changes or establish patent coverage. All reference encoders run in separate processes.

## Buffering and lookahead

`EncodingMode::ZeroLatency` returns every packet at once. `Live` inspects ten future pictures and `Recording` forty. Provide at least 11 or 41 input pool slots respectively. A successful submission retains one frame until its packet is returned. Query `in_flight()` for the current count. When full, drain before retrying. Call `finish` and receive up to `Output::End` even for a short clip.

The [DSP kernels](../wmedia_dsp/README.md#h264-preview-and-chroma-costs) compute preview averages, block differences and correlation sums. The encoder chooses the sampling grid, extends partial cells at visible borders and makes all cut and motion decisions. ZeroLatency High uses only the current and previous inputs for its pan estimate.

Buffered modes compare 32×18 luma previews, histograms and adjacent pictures to distinguish cuts from flashes. A confirmed one-frame flash can use a non-reference P slice. The encoder keeps the preceding reference for the return to the scene and a separate diagnostic reconstruction of the flash. Recording checks for abrupt changes in layout even when the histograms are similar. Reordered Recording CRF with RDO and Live ABR with RDO and `live_transitions` enabled both check temporal correlation on either side of a potential cut and confirm the change on a staggered sampling grid. Two shots can retain a fixed overlay. A large isolated step between two stable sequences can still trigger an IDR if both grids show weak correlation across that step. Dim changes keep the stricter test. These heuristics can still miss cuts or confuse motion with a scene change.

`H264Config::basic` codes display-order IDR/P pictures with PTS equal to DTS. The [default presets](#default-presets) for Live and Recording enable reordering, RDO, temporal AQ and adaptive groups of up to three B pictures. Lookahead limits count future inputs independently of encoding time.

`request_idr` applies to the next accepted picture. Pictures that already wait are coded and delivered first, and no B picture refers across the IDR. Its packet comes zero, 10 or 40 pictures after the picture in ZeroLatency, Live and Recording, or earlier on `finish`. A new consumer that needs this IDR must wait that long.

Queued controls take effect on their designated input. A buffered encode error is reported on receive and blocks further output until reset. Reset discards queued pictures and unapplied controls. The immediate mode returns a rejected input to the caller on encode failure.

## ZeroLatency motion search

ZeroLatency High estimates horizontal camera motion from the current input and the last accepted input at quarter resolution. Each P picture shares one extra candidate across slices and retries. The horizontal limit for proposed vectors is 512 luma pixels. An IDR starts a new history, reset clears it and a rejected picture cannot replace the reference. This uses two reusable luma previews and no future frames. Constrained Baseline keeps its original search.

The default High motion policy also checks for vertical scrolling when the pan search finds no vector or saves less than half the sampled error. For a single reference with RDO and no search budget, it compares 128 samples from the centre slice of the last filtered reference with the current input. Both directions are tested from 25 luma rows through one third of the visible height, capped at 256. A match must cost less than 40% of the unshifted difference, which must average at least five luma levels. Before replacing a nonzero pan, the winning shift must also beat the 40% cutoff on 128 samples across the full overlap. Otherwise the original pan candidate remains available. Pictures smaller than 96 pixels wide or 160 rows high skip this check.

Only an accepted scroll can extend the reference beyond its usual adjacent slices. The encoder copies filtered luma and chroma rows from as many slices as the displacement needs, on the side facing the match. The rotating work buffers retain that capacity. The ordinary local search window and the final block cost comparison stay the same. Changing the motion policy or setting an explicit search budget disables the extra probe.

The preview averages the central 2×2 pixels of each 4×4 cell. With fixed input dimensions the encoder caches the 128 sample positions and the span of cells each preview row needs to cover all possible pan offsets. It skips the rest of the complete cells, even on still pictures. After the stillness check, a short horizontal match can rule out every distant candidate under the existing nearby-match test. Otherwise the coarse search accumulates the errors for a whole row of horizontal offsets at once, then visits the scores in the original scan order. It keeps the same four candidates, including ties, for the full 128-sample comparison.

With multiple slices and a multi-worker Rayon pool, the encoder reads those 128 samples directly from the input. Each slice worker writes its own preview rows before its first coding attempt. VBV retries reuse that preview. Single-slice sessions and sessions without a multi-worker pool prepare the preview before the search.

For [the Windows ZeroLatency measurements](../wmedia_bench/research/video/enc/windows/live_and_zero_latency.md#zero-realtime), set `config.search = SearchTuning::zero_realtime()`. Select ABR, independent CAVLC slices, subpixel motion and mode decision separately. The benchmark accepts `--tools zero-realtime` on the zero track. The preset is opt-in and adds no buffering.

On difficult blocks, `motion.neighbour_seeds` tries the touching partitions on the left and above before starting the integer diamond. With `motion.uniform_partitions` the encoder compares four motion-compensated SATDs per pixel. Low dispersion avoids additional split searches. Whole-block prediction, intra competition and residual coding remain available. Both switches apply to independent Baseline and Main slices.

To trade some search depth for speed, set `config.search = SearchTuning::zero_fast()` with the same coding tools. This enables `motion.coherent_motion` on top of `zero_realtime`. It requires a full 16×16 block, a nonzero inferred skip vector and agreement among the touching left, upper and upper-right partitions. The encoder accepts that vector only if the mean absolute luma error does not exceed the capped bit price at the current QP. The selected vector still goes through ordinary residual and chroma coding. The [speed comparison](../wmedia_bench/research/video/enc/windows/live_and_zero_latency.md#切片高度向上取整) uses `--tools zero-fast`.

This preset also enables `leading_rows` for independent Baseline slices. It rounds internal slice boundaries up to whole macroblock rows to shorten the last worker's share when the row count is uneven. For example, 45 rows over four slices become 12, 11, 11 and 11. The new boundaries change prediction availability and can affect quality at individual operating points. To keep the earlier slice boundaries, set `leading_rows = false` on the policy before applying it. Setting the policy can reallocate reference buffers before submission or after reset.

Both policies can reuse the full fractional prediction from a rejected skip probe. It is valid for one macroblock and its most recent reference. The projected search reads the batch costs directly inside the valid motion range, preserving the existing half-pixel tie order. Full blocks near borders share one padded batch with per-candidate motion checks. Cropped blocks keep the checked fallback.

These Rust adaptations use [OpenH264 v2.7.0 motion candidates and partition screening](https://github.com/cisco/openh264/blob/v2.7.0/codec/encoder/core/src/svc_base_layer_md.cpp) and [the dispersion test](https://github.com/cisco/openh264/blob/v2.7.0/codec/encoder/core/src/md.cpp). Distribute [the Cisco copyright notices, conditions and disclaimers](LICENSE-OpenH264) with the crate and its binaries alongside [Apache-2.0](./LICENSE).

## Content-dependent slice heights

Set `tuning.balance_slices = true` to adjust row boundaries at IDR pictures. The parallel band count, pool size and output order stay fixed. At least four macroblock rows per slice on average and one full column are needed. Each complete column contributes a base cost of 32 per macroblock plus the sum of 16 sampled horizontal luma differences, capped at 48. Each boundary goes to the nearest row at its share of cumulative cost. If all boundaries move by at most one row after the initial layout, the encoder keeps its buffers.

The first IDR after reset ignores the previous layout. A replacement layout becomes visible only on successful packet acceptance. During a change both layouts can be resident. Texture serves as a deterministic estimate of coding work, independent of thread timing. Different boundaries can change the prediction, AQ, deblocking and encoded bytes. Leave this option off for uniform row partitions.

## Compact skipped P slices

With `tuning.merge_skipped_slices = true`, consecutive row bands made entirely of skips can share a slice header and an entropy stream. P slices must use identical weights for all three components. B slices qualify only when the whole picture uses spatial Direct by construction. In both cases each skipped block predicts from reference zero at the same coordinates on each active list. The removed boundary has zero filter strength. IDR slices and pictures eligible for temporal Direct keep their original boundaries. The option works with CAVLC and CABAC.

The configured slice count is then an upper bound on transmitted slices. The work partition and thread pool stay the same. Keep the default `false` for a fixed slice count. Rate control checks the actual packet size and can spend the savings on later frames.

## Motion search at low slice QP

Set `tuning.motion.fast_search_max_qp = Some(27)` to spend less time searching when residuals are inexpensive to code. This optional policy requires CAVLC with mode decision. The maximum can be any QP from 0 through 51. It applies to the slice QP before macroblock AQ. The default is `None`.

| Slice QP with maximum 27 | Diamond iteration cap | Early exit divisor cap | Split threshold floor | Local probe threshold floor | Skip discount cap |
|---|---:|---:|---:|---:|---:|
| 0–27 | 2 | 3 | 240 | 96 | 6 |
| 28–33 | 3 | 8 | 64 | 32 | unchanged |
| 34–51 | unchanged | unchanged | unchanged | unchanged | unchanged |

The middle range spans the next six QPs, approximately one doubling of the quantizer step. The local probe floor applies only to an enabled `partition_probe` and keeps its contrast test intact. The policy preserves tighter limits set by the caller or a quiet band. `effective_motion_tuning()` returns the picture policy before these slice adjustments. Each VBV attempt re-evaluates the tiers from the prepared band policy. See the [ZeroLatency experiment](../wmedia_bench/research/video/enc/common/motion_search.md#search-less-in-zerolatency) for the complete settings and measured quality cost.

## Intra prediction in independent CAVLC slices

With multiple CAVLC slices and mode decision enabled, `tuning.motion.cavlc_intra16 = Some(2)` allows one Intra16x16 prediction in place of sixteen Intra4x4 modes. The threshold is the largest horizontal or vertical change between adjacent luma samples, in units of the current SATD bit price. This applies to intra macroblocks in IDR and P pictures at QP 12 and above. The default `None` keeps the existing Intra4x4 path. Neither choice adds buffering.

## ABR feedback and inter decisions

Setting `tuning.abr = Some(Default::default())` caps the feedback QP at 43 while the ABR buffer holds at least 60% of its capacity. Every six percentage points below that level allow one more QP step. This soft ceiling applies before IDR and rate-change offsets. It never prevents a VBV retry, changes packet credit or adds filler. The recovery horizon becomes 60 frames. Leaving this option unset keeps uncapped feedback and the original 24-frame recovery. The dedicated near-repeat policy retains its own horizon.

For independent Baseline and Main slices, set `tuning.motion.moving_skip = Some(Default::default())` to probe complete moving blocks below QP 46. The inferred nonzero P_Skip vector must pass a luma MSE check, a bound on each signed 4×4 error sum, a bound on their combined squared energy and separate U and V MSE checks. This allows alternating noise while guarding against brightness drift. The ordinary MSE budgets remain lower bounds. Stationary vectors, quiet bands and cropped blocks retain their original checks. The option is off by default.

The motion policy separates three decisions. `simple_skip_discount` subtracts QP steps for the early skip probe in independent Baseline and Main slices below QP 46. `vector_price_cap` bounds the motion search bit price. `inter4_price` scales the bit price before squaring it for the 4×4 residual test. The defaults are 0, 12 and 16 sixteenths respectively.

For independent Baseline and Main slices, `tuning.motion.coarse = Some(Default::default())` caps the vector bit price at 24 starting at QP 46. In moving bands the skip MSE limit rises quadratically from QP 46 to 50. QP 51 retains its full skip allowance. These choices affect encoder decisions only.

With `tuning.motion.partition_neighbors`, detailed P partition decisions can reuse the left, top and collocated vectors at quarter-sample precision even when independent quadrant searches are pruned. High includes these candidates by default.

`tuning.motion.sparse_hints` first checks 16 of the 256 luma samples used to estimate a strip translation. Candidates need a perfect match or a reduction of more than 25% in this preliminary check. A surviving candidate still needs to halve the full strip error and compete against local vectors in macroblock search. This can miss a translation if the subset underrepresents a moving region. Both options default to false.

## Large motion in Recording

With logarithmic temporal AQ, the Recording lookahead estimates a pan and a vertical scroll on separate quarter-resolution luma grids. Each grid keeps four candidates after a sparse search. The final comparison uses 128 clipped luma differences. A nearby step with lower error or a nearly equal small error can reject a distant copy of a repeating pattern. The better relative error reduction supplies a candidate for the normal per-block dependency search.

The preview search is bounded by one third of each dimension and capped at 384 horizontal or 256 vertical luma samples. Recording RDO can test independently supplied horizontal candidates up to 512 pixels away. That bound also accommodates projections over several pictures. The local diamond keeps its original iteration budget.

## Scrolling screen captures

For High profile, set `tuning.motion.scroll = Some(Default::default())`. A P picture can propose a longer vertical displacement when the normal strip search finds no translation. The full block still competes on prediction cost. `ScrollSearch` exposes the distance in luma pixels, the minimum mean change and the maximum relative error of a hint. The default policy reaches 256 pixels. In buffered modes the encoder checks adjacent input pictures for a common vertical shift in multiple strips. Live also recognizes a still window when every following preview differs by less than one luma unit on average. Only a matching window enables the extended reference margins. Immediate mode reserves them unconditionally when the policy is enabled. The CLI Recording preset preserves the normal diamond, skip and early exit settings on a scroll. In Recording RDO, either B list may use the long vertical candidate when the short strip search returns zero. Samples must fit within the rows available to the slice.

During encoding a stationary band or two adjacent strips agreeing on a long displacement can use less search effort. The policy caps diamond iterations, the early exit divisor and the skip QP discount at 1, 2 and 0 respectively. To keep the ordinary search effort, set the three caps to the corresponding values from `tuning.motion`. The caps last for one picture and its retries.

Each reference can read up to one neighbouring slice in either direction. More slices can limit reach. Larger reference margins use extra memory and copy bandwidth. Leave this disabled for ordinary camera and game footage.

## Intra prediction on P pictures

High sessions with RDO can set `tuning.motion.intra_probe = Some(Default::default())`. The lookahead compares the mean luma change between successive previews with horizontal and vertical detail sampled four pixels away. A ratio of at least 250% activates the probe. While evidence remains in the queue, a ratio of 100% can sustain it. A stationary pair cannot renew the signal. Forced IDRs separate the histories. Set `change_percent` to zero to run the probe unconditionally.

Live can also activate this probe on intermittent motion by setting `probe.cadence_min_change = std::num::NonZeroU8::new(6)`. Look for two changes at or above this mean absolute luma difference, each immediately followed by a difference below one. Measure in display order on the preview grid up to the next detected cut, forced IDR or bitrate change. This optional signal only adds a candidate to the existing decision. Every input keeps its timing and undergoes normal coding, including local luma and chroma changes.

After inter partition selection, the optional probe estimates how much texture remains after subtracting the mean of each 8×8 luma quadrant. It adds a configurable price of 12 estimated bits. When the result beats the best inter cost at QP 12 or higher, the encoder uses Intra16×16 for smooth blocks and Intra8×8 otherwise. The largest difference between adjacent luma samples must be below `edge_threshold` for Intra16×16. The default threshold is 8. The source means are used only to select a mode. Actual predictions use reconstructed neighbours.

The probe can spend fewer bits on newly exposed smooth regions in fast motion. It can also displace a good reference match. It bypasses the regular intra and older-reference comparison on a win. It is disabled by default and inactive without RDO.

## Experimental Live ABR policy

Use `SearchTuning::live_balanced()` for the [Windows Live comparison](../wmedia_bench/research/video/enc/windows/live_and_zero_latency.md#live-balanced). The benchmark name is `live-balanced`. It needs High with subpixel search, mode decision, spatial AQ and ABR. It only contains search parameters. Enable the coding tools separately.

```rust
use wmedia_h264_enc::{EncodingMode, H264Config, Profile, RateControl, SearchTuning, Tools};
let rate = RateControl::Abr { bitrate: 6_000_000, vbv_size: 6_000_000 };
let config = H264Config {
    mode: EncodingMode::Live,
    profile: Profile::High,
    tools: Tools {
        subpixel: true, mode_decision: true, directional_intra: true, rdo: true,
        spatial_aq: true, ..Default::default()
    },
    b_frames: 1,
    search: SearchTuning::live_balanced(),
    ..H264Config::basic(rate)
};
```

The policy allows ten QP steps below the initial bits-per-pixel estimate after startup, compared with two by default. This lets low-motion pictures use more of the available bitrate. Every packet still has to fit the VBV credit. The P search includes the unrounded spatial predictor and tightens the skip error ceiling. At low QP it uses a minimum bit price for deciding when to try partitions and intra modes. Disposable B pictures can skip the list searches if the inferred prediction passes separate luma and chroma error checks. The [Recording coefficient search](../wmedia_bench/research/video/enc/common/mode_decision.md#lowering-the-last-44-coefficients) stays off.

For the [projected motion experiment](../wmedia_bench/research/video/enc/windows/live_and_zero_latency.md#更准的亚像素搜索), set `tuning.motion.projected_refinement = true` on top of `SearchTuning::live_balanced()`. The search combines the best horizontal and vertical offsets and verifies that diagonal, the best axis and the spatial predictor against the integer match. The benchmark accepts `WMEDIA_BENCH_PROJECTED=1`. This option stays off by default. Both search modes reuse the interpolated P prediction when the SATD trial starts with the same vector.

Enable the [gradient experiment](../wmedia_bench/research/video/enc/windows/live_and_zero_latency.md#更准的亚像素搜索) with `tuning.motion.gradient_refinement = true` or `WMEDIA_BENCH_PROJECTED=gradient` in the benchmark. It implies projected refinement. When the verified axial candidate wins, the encoder uses the local image gradients to estimate both components together. A distinct proposal must strictly improve the full-grid motion cost. This option defaults to off.

For [Live with motion refinement](../wmedia_bench/research/video/enc/windows/live_and_zero_latency.md#更准的亚像素搜索), use `SearchTuning::live_refined()` in the example above. It combines the balanced policy, projected search, gradient estimation and `motion.dc_penalty`. The last option penalizes coherent brightness differences per 8×8 quadrant when scoring P motion candidates. It leaves the final reconstructed distortion and CABAC price unchanged. The benchmark accepts `--tools live-refined` on the Live track. Both presets are opt-in.

## Spatial allocation in high-contrast slices

With `Tools::spatial_aq` enabled, set `tuning.contrast_aq = true` to increase the QP difference between smooth and textured macroblocks. For each slice, use the existing integer log₂ of one plus the visible luma variance. The weighted mean is the sum of squared log values divided by their sum, rounded to the nearest integer. An entirely uniform slice has mean zero.

When the mean reaches eight and at least one quarter of macroblocks have luma variance of 256 or more, take the full difference from the mean and clamp it to −5 through +4 QP. Other slices retain the half difference clamped to ±3. Temporal allocation and the QP 51 retry rule still apply. The option is off by default. It can preserve more detail in smooth areas at the expense of texture.

## Temporal allocation

In Live and Recording, enable `Tools::temporal_aq` together with `Tools::spatial_aq` and use ABR, CBR or CRF. This experimental option is off by default. Reset preserves the setting. The stream description, timestamp rules and queue bounds stay the same.

A low-resolution motion search estimates how much future pictures depend on each block. The encoder combines a bounded temporal QP reduction with spatial AQ on reference pictures. It stops propagation at detected cuts, forced and periodic IDRs and bitrate changes. Short tails use only the remaining inputs. The base estimate follows adjacent display frames. With temporal AQ and B pictures enabled, a positive `SearchTuning::b_dependency_strength` adds protection to the scheduled future P anchor. Each B preview compares its motion matches against the reconstructed past and the source of that future anchor. The strength is in sixteenths of a QP step per full dependency. Zero skips this extra analysis.

Set `tuning.temporal_model = TemporalModel::Visibility` to weight the motion links by local contrast. The encoder measures four 8×8 luma variances per macroblock, ignoring stride padding and cropped samples. It compares each block with an activity-weighted frame mean. Low contrast raises the value of reducing error. Each block contributes that weight and the share of its descendants' weights carried by the motion match. Doubling the total weight buys about 2.5 QP steps. Only half the ordinary spatial AQ offset remains, to avoid counting texture twice.

With the default Live search settings, ABR and RDO, the encoder refines motion for partition winners and keeps both intra and inter candidates for the full rate-distortion comparison. It enables local trellis quantization for inter blocks, including 4×4 blocks, with an 8×8 rate weight of 16. These extra trials cost encoding time. They require at least one second of VBV capacity at the current target, no separate peak limit and no search time budget. Changing the search settings disables these automatic additions.

Under the same conditions, the three-B pyramid with temporal AQ checks eight consecutive transitions at each IDR. For steady, moderate motion it keeps the full group available, uses a flat pair when only two B pictures fit and selects thorough B search at nominal QP 24 through 36. The check stops at queued controls and scene cuts. It adds no input delay.

Under the same conditions, Live can smooth temporal offsets on anchors when the visibility model is active. The pass runs when motion compensation leaves at least half a luma level of mean absolute error per preview sample across the window. Each block keeps half its offset and takes one eighth from each of its four neighbours. Below that threshold Live preserves sharp changes in otherwise static areas. This pass reuses the existing motion analysis and stores one row of offsets.

This option also gives B pictures and the final anchor a local map when there are no future dependencies to propagate. The scheduled reference B can still receive the separate protection from `b_dependency_strength`. With the default threshold model or `TemporalModel::Logarithmic`, the encoder skips the extra contrast analysis.

With temporal AQ enabled, `tuning.motion.temporal_seed = true` lets High-profile P search trace a block through the queued source frames to its previous anchor. A scene boundary or an unreliable link cancels the trace. Difficult blocks test the resulting vector against the reconstructed reference before starting the diamond search. This option adds no lookahead or retained pixel buffers. It defaults to off.

Set `tuning.groups.pan_limit` when temporal AQ and B pictures are enabled. `PanLimit::PerStep` limits the share of blocks moving more than eight luma pixels along either axis between adjacent inputs. `PanLimit::AnchorPath` traces motion back to the previous anchor and tests net displacement against a configurable pixel distance. Only paths with a reliable match at every step count toward the limit. The denominator includes all blocks. The planner shortens the group or uses an adjacent P picture. Set `tuning.groups.step_limit` to check a separate distance and percentage on every adjacent step. With both limits active a steady pan can span the group while a large jump followed by a reversal still shortens it. Both options reuse the motion fields and default to `None`.

The CLI combines `motion_groups` and `full_span` for Recording CRF with up to three disposable B pictures and temporal AQ. When the step limit is at least as strict as the path limit in both distance and percentage, the planner can choose the cadence for each group. It favors shorter paths for low prediction error or when fast motion loses support. In the latter case the planner also requires a step where the fraction of long vectors exceeds half the normal allowance. In these groups the step budget applies to the net displacement, with the usual allowance for repeated pictures. Other groups use both limits independently. Alternating P offsets apply only when a single B separates the anchors. A forced keyframe or rate change still stops the group.

The Recording CRF preset with a three-B pyramid chooses a group policy at each IDR. It inspects at most 24 completed motion fields without crossing a cut or a control change. When prediction error varies substantially, it compares anchor distances over a common horizon and avoids alternating the quality of the P anchors. A sequence alternating between holds and small updates preserves the normal reference anchors and spends less on intervening P pictures. The choice does not change queue depth or the keyframe schedule.

When motion is steady and directional, moderate displacement lets the encoder use the full group. It lowers the IDR offset by two QP steps and the future P offset by one, and halves the rate weight of the skip comparison. If the estimated change over the group reaches the large-transition limit, the encoder retains the motion limits and uses even P offsets with a smaller IDR credit. In nearly still scenes with stable residuals or isolated updates it retains the local spatial adjustment when adding the frame-wide visibility map. These choices require the preset search settings, `PReferences::Auto` or `PReferences::Two`, temporal AQ and RDO without a search time budget.

If the preview returns to an earlier pose and at least half the inspected frames show little residual motion, the encoder can keep four distinct anchors. This GOP uses P pictures in display order. A repeated pose can use a disposable P picture and leave the older anchors available. The encoder refreshes a long hold within 32 display frames. The next IDR clears the history and selects the policy again. This choice requires the preset search settings, automatic references and no time budget.

For this choice the encoder shares the reduced luma grids across the queue. A 1920×1080 input uses 480×272 bytes per grid. The lookahead can hold 41 grids plus up to four preceding images. Only the variable-distance policy searches these images. It computes each cost once, when the image enters the 12-picture planning horizon.

## Motion changes inside a Live GOP

For Live ABR with reordered RDO, set `tuning.groups.live_motion_run` to a nonzero number of future transitions, up to the ten-frame lookahead depth. In a GOP that began quietly, a consecutive run above `motion_floor` makes the moving-scene thresholds available at the current decision. A scene cut, forced IDR, scheduled bitrate change or GOP limit ends the run. The decision does not persist into subsequent groups. The B-picture checks still apply on both sides of the input. The default is `None`.

Set `tuning.live_transitions = true` to detect abrupt changes in Live ABR with RDO. The encoder compares consecutive 32×18 luma previews. A mean absolute difference of at least 40 followed by a difference below five can trigger an IDR even when the brightness histograms agree. A forced IDR or rate change on the following frame prevents confirmation. B groups stop before any step of at least 32.

For a dim edit, the encoder also compares the two shots on the preview grid and a second grid sampled from the source frames. When the next input confirms a cut, the encoder marks the first picture of the new shot for an IDR before choosing a B group. This uses the existing ten-picture Live lookahead. A one-frame flash or a bitrate change at the boundary blocks this confirmation.

Two consecutive steps of at least 32 can raise the middle picture's feedback QP by up to 12, stopping at 44. Four consecutive steps below one allow a temporary increase of up to eight on the first P picture, stopping at 34, when no more than 65% of buffer credit remains. Near-repeat feedback takes priority. This option can reduce quality during fast motion. It defaults to off and adds no queue depth.

With `live_transitions` enabled, set `tuning.live_transition_credit = true` to keep the usual motion QP when the current credit would still exceed 65% of capacity after another packet as large as the last accepted IDR. The estimate includes headers and spends no credit. A reset or bitrate change drops the estimate. Until the next IDR the encoder applies the original motion rule. The packet limit, still-picture and scene cut rules stay in effect. This option defaults to off.

For reordered Live ABR with RDO, `tuning.live_still_misses = Some(40)` lets a band qualify as stationary with up to 40 of 256 samples outside the local tolerance. It requires four consecutive preview changes below one, including three future steps, and at most 65% remaining credit. This can reduce motion search when reconstructed samples differ from a still source at coarse QP. A small moving region can lose detail. The P_Skip checks still cover all three planes. The default is `None`. This option works independently of `live_transitions`.

With `Tools::directional_intra`, set `tuning.intra_satd = true` to score luma directions with a 4×4 or 8×8 Hadamard transform. This adds work for each direction. The [measurements](../wmedia_bench/research/video/enc/common/mode_decision.md#rank-directions-by-hadamard-cost) show gains on Live camera clips and some losses on Recording screen content. The default uses absolute pixel differences.

## Motion-aware Live startup

Set `tuning.live_startup = Some(Default::default())` for Live ABR with RDO. Before the first IDR, the encoder counts changes of at least 12 luma levels that reach 200% of local detail or immediately precede a near-repeat. It stops at cuts, forced or periodic IDRs and bitrate changes. The first qualifying transition alone earns no adjustment. Each additional one contributes one ninth of the maximum 16 QP steps, rounded down after summing. Short tails keep the same denominator.

With MB-tree enabled, set `LiveStartup::residual` to use the same preview window to estimate the initial coding cost. For each non-flat 4×4 cell in the downscaled image, take the lower of the motion cost and the error against the local mean. Let `e` be the average cost per sample and `d` the average fixed-grid change over at least two transitions. Use `s = min(e, 2 e² / max(d, 0.25))` to discount predictable translations. Reserve seven QP steps per doubling above 1.75 luma levels, rounded to the nearest step. The greater of the two startup estimates applies, capped at `max_qp_delta`. This option adds no lookahead and defaults to off.

This seeds the nominal QP used for feedback. The ordinary IDR offset still applies to the picture. It can trade first-picture detail for more credit on subsequent motion. Reset starts a new measurement. Later IDRs use ordinary feedback. All three parameters are configurable in `tuning::LiveStartup`. The option defaults to off.

## Live feedback over near-repeats

With Live ABR and RDO, `tuning.repeat_feedback = Some(Default::default())` enables an independent cadence detector. Two changes of at least six luma levels, each immediately followed by a mean change below one, activate it. A changing P picture followed by a near-repeat P in the same GOP and rate interval can share a single QP feedback step. After each packet fits, the encoder spends its actual bytes and applies that packet's fractional refill. The combined cost is compared with the sum of both goals. The default debt recovery horizon for pairs is 60 frames.

Set `RepeatFeedback::disposable` to keep the first picture as a reference when B pictures are enabled. The second picture still codes all planes and carries its own presentation timestamp. This lets the next anchor start while the repeat finishes. For a confirmed pair, compare both inputs before releasing the first. Every 8×8 source tile in a macroblock, including chroma and cropped edges, must stay within one level RMS for the encoder to try a more permissive zero-motion skip. The reconstructed reference still has to pass the error checks on all three planes. A moving skip uses its ordinary limit. A frame pipeline carries the pair reservation on the first job. Both predicted and actual packet costs use it in decoding order. A VBV retry keeps the reservation, and a forced IDR or bitrate step prevents a pair from starting across the boundary.

Near-repeats in this cadence get a temporary six-step QP increase and can qualify for the existing stationary-band test during motion. Skips still check all three planes. Small local updates may receive fewer bits. The offset does not feed back into nominal QP unless VBV forces a retry. See `tuning::RepeatFeedback` for the controls. This option defaults to off and does not require the intra probe or a change to the B limit.

## Optional ABR protection under low credit

With ABR and mode decision enabled, set `tuning.vbv_skip = Some(Default::default())`. This opt-in policy increases the P_Skip error tolerance only below 25% credit and at slice QP 46 or above. The tolerance rises linearly with each of credit deficit and QP, reaching a maximum floor of 96 RMS sample units per plane at QP 51 and zero credit. See `tuning::VbvSkip` for the controls. A retry recomputes the floor using its own QP. Each plane still has to pass its prediction check.

With `max_bitrate`, the controller measures each bucket's credit as a fraction of its own capacity and uses the larger deficit. A low peak budget can therefore relax skips while the average budget still has room. The soft IDR reserve applies only to the average budget. Each packet must fit both limits.

With both buckets active at QP 51, the controller checks whether the average credit plus all refills before the next periodic IDR could pay for the last IDR, capped at half the average buffer. If even that amount falls short, an already active average-buffer skip tolerance rises to `max_rmse`. This can hide detail just before a refresh. The check leaves the separate CAVLC `reserve_idr` policy unchanged.

Set `VbvSkip::after_overflow` to `true` to keep normal decisions until an eligible P picture exceeds its budget at QP 51. When the low-credit policy gives a nonzero tolerance, the encoder retries once at the same QP with that tolerance. Only a successful retry activates the policy on subsequent P pictures. Recovery ends when the QP 51 tolerance returns to zero, on a bitrate change or on reset. The default `false` starts relaxation as soon as credit and QP qualify.

For CAVLC ABR with mode decision, `VbvSkip::reserve_idr` is an alternative to `after_overflow`. It uses the previous accepted IDR size, capped at half the buffer, as a soft reserve. The skip probe discounts progressively more credit as the next periodic IDR approaches. After consecutive all-skip pictures the extra MSE tolerance shrinks. Feedback holds off lowering QP when credit falls below the reserve. With less than twice the reserve available, a sudden rise in sampled luma difference from the last reference can raise the starting QP by up to 12. This uses the current input without lookahead. An over-budget P picture at QP 51 can retry once with the configured maximum relaxation. A rejected input leaves the motion estimate and reference intact.

Either policy can save credit for upcoming IDRs during sustained motion at low bitrate. It can also hide movement and fine detail. `max_rmse` bounds the extra skip allowance, and does not guarantee a decoded quality level. The option defaults to `None`. It leaves the bucket size, frame cadence and IDR policy unchanged. A packet that cannot fit still returns `BufferExceeded`.

With the Live ABR preset, a disposable B picture that still exceeds its budget at QP 51 can make one final attempt using the Thorough search on both reference lists. The extra work can save chroma residual bits when the coupled search misses a useful predictor. This retry requires the preset's motion and B prediction settings with no search time budget. It keeps the same references, quantizer and packet limits. If it also fails, the picture stays queued and `BufferExceeded` persists until reset.

## Inter-picture rate feedback

With ABR, `AbrTuning::response` defaults to `AbrResponse::Steps`. The optional `Overshoot` policy increases the next trial QP by roughly six steps per doubling above twice the inter bit goal, bounded to 3–9 steps for that case. Smaller inter packets retain the normal step rule. An IDR gets eight nominal frame budgets before the extra charge of up to eight steps on top of its usual two-step increase. These responses apply only after acceptance. They leave the hard packet limit intact.

`AbrResponse::Qstep` estimates the coding cost from accepted inter packets. The estimate gives the newest sample one quarter weight. It multiplies packet bits by `2^(QP/6)` at the controller's feedback QP, then divides the smoothed cost by the next bit goal to predict a quantization step. The first sample starts from the budget at its QP. Integer half-step boundaries round the resulting QP. The change is limited to two steps down and four up within the usual feedback range. An all-skip sample or a reserve deficit prevents a decrease.

This control defaults to off. Rejected trials cannot update the estimate. It resets on an IDR, an accepted rate change or a session reset. Paired feedback uses one combined sample at the pair's final feedback QP. Picture offsets and byte-exact buffer accounting still apply separately to each picture.

## Mode decision experiments

For Baseline or Main, `MotionTuning::residual_skip` extends the early P_Skip probe in a stationary run. The collocated reference block must have skipped with zero motion and the available left and upper neighbours must have skipped. For complete blocks at QP below 46 with an inferred zero vector, a larger error can reach a transform check. The check reuses the inter 4×4 discard price for luma and tests quantized chroma DC and AC on both planes when chroma exceeds the usual limit. A surviving level sends the block back to motion search. Passing this test can forgo a better moving prediction. The option defaults to off.

These independent experiments need `Tools::mode_decision`. Both are off by default.

- `Tools::rdo` requires High in Live or Recording. It compares competing I/P modes using reconstructed YUV squared error and the fractional CABAC cost of the complete macroblock. It considers Intra16×16 on smooth regions, tightens the early skip test and reduces rounding bias for 8×8 inter residuals. With AQ, one-step P block QP changes reuse the previous signalled value. Recording can also compare transform sizes, test a shortlisted older reference, and refine P partitions using the gradients of interpolated neighbours.
- `Tools::directional_intra` adds six directions for Intra4×4 with CAVLC, including ZeroLatency. High in Live or Recording supports this search for both Intra4×4 and Intra8×8. The search checks reconstructed edge availability and skips additional directions when an orthogonal or DC prediction already has low cost.

Under High RDO, `tuning.structural_rdo` blends plain squared error with a local contrast penalty when comparing reconstructed macroblocks. Each visible 8×8 luma region contributes its mean error at the original price. Loss of contrast increases the price of the remaining error. Chroma and bit costs are unchanged. Zero keeps plain SSE and skips the extra work. Set 16 for full weighting. This experimental score is distinct from the benchmark's decoded SSIM.

Set `tuning.motion.skip_rdo = Some(Default::default())` to compare an inferred P_Skip prediction with the winning coded candidate in High RDO when the primary candidate is inter. Screen all three planes at the squared SATD bit price and measure the skip flag in the current CABAC interval. The default trial gives bits half their usual price for this last comparison. Coded candidates retain their original ranking. Set `structural_rdo` independently to include contrast in both reconstructions. The trial is disabled by default.

Use `motion.skip_rdo_min_qp` to restrict that comparison to coarse macroblocks. The default of zero preserves the full range. For High profile mode decision, `motion.zero_mvd_min_qp = Some(36)` also lets the original motion predictor compete from QP 36. The predictor can differ from both the search winner and P_Skip when a zero neighbour forces P_Skip to zero. The predictor needs a zero motion vector difference (MVD) even if it specifies fractional displacement. This option defaults to `None`. Both thresholds use the local luma QP after adaptive quantization and are evaluated again on VBV retries. Neither changes the early P_Skip test.

Under High RDO, `tuning.inter8_rate = 16` enables a two-state coefficient trellis for P-picture 8×8 luma with the full RDO price. The unit is 1/16 of that price. Zero keeps the existing rounding path. CABAC contexts stay frozen during coefficient search. See [quality and CPU results](../wmedia_bench/research/video/enc/common/mode_decision.md#coefficient-rounding).

With that price enabled, `tuning.inter4_trellis = true` extends the search to 4×4 P inter luma. The ordinary quantizer screens out empty blocks. For the rest, the search compares zero, the nearest level and the next smaller magnitude and chooses where to end the scan.

With RDO and a nonzero `inter8_rate`, `tuning.local_trellis = true` lowers the P inter bit price in smooth regions. In Recording, it also prices directional intra coefficients and compares the cost of chroma residuals with the reconstruction gain. The local luma distortion weights are 19/16, 16/16 and 14/16 in early, middle and late scan positions.

The Recording search emits significance flags in forward scan order and estimates magnitude costs in reverse order. It tracks up to eight level contexts while holding the CABAC probability models fixed. The full macroblock trial uses the CABAC writer and reconstructed pixels. The optional `tuning.game_detail` requires Recording RDO and local trellis. It adapts the weights to QP and variance and increases temporal AQ credit for reused blocks. Both flags default to false. The CLI enables local trellis in Recording. Pass `--tune game` to enable the game settings and raise the B partition cost.

With Recording CRF 12 through 44, reordering, RDO, local trellis and no B pyramid, an anchor may use up to two independently aligned neighbours to reduce uncorrelated luma detail. An IDR can use the following pictures. A P picture coded ahead of a B group can use the preceding B pictures in display order. The check skips either dimension below 48 pixels. Patch tests protect repeated and inverted detail, including stationary overlays. Sparse sampling can miss small patterns. The original inputs, chroma planes and queued frames remain intact. Serial encoding reuses one internal I420 frame. The frame pipeline allocates a slot on demand for each concurrent filtered anchor and reuses it after publication.

If the adjustment succeeds and the independent detail is strong, the encoder can coarsen the anchor and give the B pictures up to one QP step. The anchor uses a lower rate cost for chroma residuals. With Recording RDO, weighted P prediction, variance AQ and CABAC, slice QP starts near the mean AQ target when the base QP is 12 through 49. This changes the initial probability states and the predictor for the first coded QP. Frame rate control retains its original target.

With RDO and nonzero `inter8_rate`, set `tuning.b_prediction.inter_trellis = true` to extend inter coefficient pricing to both reference and disposable B pictures. Split predictions can use the 8×8 transform. The 4×4 path follows `inter4_trellis`, and `local_trellis` applies the same local bit price as in P pictures. Each trial starts from the original motion predictor so scoring an alternative cannot contaminate a later replay.

With High RDO, `tuning.intra_trellis = true` applies the coefficient search to Intra4×4 and Intra8×8 luma. This works independently of inter pricing. Later blocks can predict from the reconstructed edges. To protect these samples the search uses three quarters of the RDO bit price, reduced further for smooth 8×8 regions. Each group of four 4×4 blocks shares one local price. The final mode contest still measures the full CABAC cost and reconstructed distortion. Intra16×16 and chroma keep their original quantizers.

With the optional `residual_stats` feature, `encoder.residual_bits_q8()` reports the last output's CABAC residual costs in 1/256 bits, ordered as intra Y, inter 4×4 Y, inter 8×8 Y and combined chroma. It returns `None` for CAVLC, before the first output and after reset. This diagnostic excludes block patterns, QP deltas, PCM and NAL overhead.

With Recording and RDO enabled, set `tuning.inter4_rdo` to `tuning::Inter4Rdo::Incremental` to try experimental 4×4 P-picture luma refinement. At QP 12 and above it compares the original block with up to four independent one-level reductions using clipped pixel error and frozen CABAC estimates. `Full` recomputes each inverse for comparison. Both preserve whole-block discard and skip intra, B pictures, chroma and 8×8 transforms. The default is `Off`. See the [Windows search and quality results](../wmedia_bench/research/video/enc/common/mode_decision.md#lowering-the-last-44-coefficients).

## Tuning and reference capacity

The examples in this document write `tuning` for `config.search`, a `SearchTuning`. `SearchTuning::default()` preserves the measured policy. `SearchTuning::preset(mode)` returns the one of a [default preset](#default-presets). Invalid combinations leave the previous settings intact. Reset preserves the policy. Changing costs leaves the stream snapshot intact.

```rust
use std::time::Duration;
use wmedia_h264_enc::{EncodingMode, H264Encoder, SearchTuning};
# fn configure(encoder: &mut H264Encoder) -> Result<(), wmedia_h264_enc::Error> {
// The encoder uses mode decision and has no pictures scheduled at once.
let mut config = encoder.config().clone();
config.mode = EncodingMode::Live;
config.search = SearchTuning::live_game();
config.search.motion.live_iteration_floor = 3;
config.search_budget = Some(Duration::from_millis(15));
encoder.reconfigure(config)?;
# Ok(())
# }
```

`SearchTuning::live_game()` adds three estimated bits of cost to zero displacement during priced motion search. It leaves the coding tools and buffering mode to the caller. A negative `motion.zero_penalty` penalizes nonzero displacement instead. See the [quality and speed trials](../wmedia_bench/research/video/enc/common/rate_allocation.md).

The optional Live budget measures work inside receive for each emitted picture, including retries. It excludes input submission, time in the queue and application work. When cumulative excess time reaches one budget, the next picture gets one fewer diamond iteration per scale. At two budgets the cap drops to the configured floor, bounded by the original cap. All slices and retries use the same policy. Spare time restores depth. Inspect `effective_motion_tuning()` for the next picture. This soft target cannot guarantee a deadline and can change the encoded bytes between runs. The default `None` avoids clock reads. Reset clears accumulated debt and keeps the target. Selecting an encoding mode disables feedback. Timed search requires Live with mode decision on a native target.

For High sessions, the default `PReferences::Auto` allows up to four short-term P references in reordered Recording CRF with RDO and flat B groups or a GOP of recurring poses. It allows two in other reordered Recording RDO sessions and one elsewhere. The available history grows after each IDR. `PReferences::Two` reserves two slots even without B pictures and lets RDO search both. `One` restricts P prediction to the most recent anchor while keeping both prediction directions for B pictures. Configure reference capacity and reordering before taking the stream snapshot, since either can replace the parameter sets. P search depth alone leaves timestamps and input limits unchanged.

Reordered Recording CRF without a B pyramid signals explicit P weighting and implicit B weighting. With RDO, each P slice fits a gain and offset per component for the most recent reference. The weights stay at identity unless they reduce the sampled prediction error enough. Older references keep identity weights. Bidirectional predictions use the relative picture order counts of the anchors.

When two P references are active, `tuning.motion.older_threshold = Some(64)` lets the older reference compete at a lower recent prediction cost. The threshold multiplies the bit price at the current QP. The default `None` follows the intra threshold. The [comparison](../wmedia_bench/research/video/enc/common/motion_search.md#a-second-older-reference) also sets `tuning.motion.older_reference_bits = 1` to lower the estimated cost of signalling this reference. These settings can increase motion search and reconstruction work.

## Adaptive B pictures

Set `tuning.b_prediction.deblock = true` to filter B pictures at the signalled QP. Both reference lists contribute to the edge strength. A change of active references or a motion difference of at least one luma pixel on either axis can introduce a weak edge filter. Filtering stops at slice boundaries. The two children of a reference B picture use its filtered reconstruction.

With RDO, `tuning.b_prediction.intra8x8 = true` allows spatial prediction on B pictures, including reference midpoints. If no motion split competes, a local activity test can nominate Intra8×8. The encoder compares reconstructed YUV error and CABAC cost with the whole-block inter candidate, including the skip alternative for inferred motion. When deblocking is also enabled, filtering waits until the last neighbouring block has read its unfiltered prediction samples. This requires one more row of motion vectors per slice and adds no queued pictures. Both options default to off.

```rust
use wmedia_core::{Encoder, TimeBase, Video};
use wmedia_h264_enc::{EncodingMode, H264Config, H264Encoder, Profile, RateControl, Tools};
let size = Video { width: 1280.try_into().unwrap(), height: 720.try_into().unwrap() };
let interval = TimeBase::new(1, 60).unwrap();
let clock = TimeBase::new(1, 90_000).unwrap();
let config = H264Config {
    mode: EncodingMode::Recording,
    profile: Profile::High,
    slices: 4,
    tools: Tools {
        subpixel: true, mode_decision: true, spatial_aq: true, ..Default::default()
    },
    b_frames: 1,
    ..H264Config::basic(RateControl::Crf(27))
};
let encoder = H264Encoder::new(config, size, interval, clock).unwrap();
let stream = encoder.stream().clone();
```

Changing the advertised layout with `reconfigure` replaces the immutable stream description. Share the new snapshot with downstream consumers. ZeroLatency does not allow B pictures. Input timestamps must be present and strictly increasing in the packet clock. Select a clock fine enough for the nominal frame period.

For display frames 0, 1, 2 the encoder can deliver I0, P2, B1. In frame ticks this gives PTS 0, 2, 1 and DTS −1, 0, 1. The first DTS may be negative even if no pair is ultimately selected. Consume packets in decode order and associate `reconstruction()` with the returned packet's PTS. Drain the queue on finish. Both modes keep their original input bounds.

With RDO enabled, the default policy uses spatial Direct for coded B blocks when both lists match the inferred motion, even if coefficients remain. Recording CRF with RDO permits small-motion pairing. Live ABR with RDO also permits it in GOPs that start with motion, subject to the VBV headroom and QP checks. Multi-slice Live ABR with reordered RDO screens for quiet GOPs, frames and bands before relaxing the per-block YUV skip threshold.

Live ABR needs at least half the average buffer to start a B group. With both `max_bitrate` and `vbv_skip`, pairing above the conventional QP ceiling (`tuning.groups.pair_qp[0]`) also needs peak credit once the controller QP reaches `VbvSkip::first_qp`. The required amount is the smaller of half the peak buffer and the nominal peak bits for a future anchor plus the maximum number of B pictures. Below that threshold the encoder keeps the adjacent P predictor.

Set `tuning.b_prediction.temporal_direct_min_qp = Some(0)` to evaluate temporal Direct on flat disposable B slices with RDO. A higher threshold restricts it to slices at or above that QP. Live requires a midpoint one frame from each anchor. Recording supports one to three intervening B pictures and selects the direct mode per slice from the future anchor's motion field. The slice header and motion search use the same decision on each retry.

Temporal Direct scales the collocated vector by the picture order distances with signed rounding, then subtracts that vector to obtain the backward prediction. Recording can also project distinct 8×8 quadrant vectors. A collocated block using an older reference, fine subpartitions or unavailable samples can rule out this candidate. Explicit motion remains available. At macroblock QP 48 and above, the motion price cap rises from 12 to 40 to discourage expensive explicit vectors.

In a reference pyramid, an evenly spaced midpoint can use temporal Direct. Its two children use spatial Direct. With `tuning.b_prediction.temporal_8x8 = true`, the midpoint can derive separate quarter-sample vectors for the four 8×8 quadrants. All four pairs share a single Direct or Skip decision. Skipped blocks with differing vectors can still need filtering on internal edges.

The [Recording experiment](../wmedia_bench/research/video/enc/common/b_pictures.md#temporal-and-spatial-direct) uses `temporal_direct_min_qp = Some(36)` with `temporal_min_coverage = Some(35)` on the same B prediction policy. Each slice checks the future anchor band. At least 35% of its blocks must be non-skipped, have a uniform recent-reference projection with no fine subpartitions, and travel at most 16 pixels horizontally and vertically combined. Intra blocks count with zero motion. Other slices keep spatial direct prediction.

The [Live experiment](../wmedia_bench/research/video/enc/common/motion_search.md#search-longer-only-on-future-anchors) sets `motion.paired_search_min_qp = Some(34)`. At or above that slice QP, a P picture encoded ahead of its dependent B pictures raises the early exit divisor and RDO skip discount to at least 12. Each VBV retry evaluates the threshold again. Ordinary P pictures keep the existing limits. The option requires High profile with mode decision and subpixel search and defaults to `None`.

The [Live experiment](../wmedia_bench/research/video/enc/common/b_pictures.md#sharing-bits-between-anchors-and-b-pictures) enables `b_prediction.live_midpoint` for disposable B pictures one frame from each anchor in Live ABR with RDO. It reduces a positive QP offset by up to four steps below nominal QP 34 and caps single-list and bidirectional costs at 8 and 10 through slice QP 39. The option defaults to false.

The [Live experiment](../wmedia_bench/research/video/enc/common/motion_search.md#rms-error-on-pictures-that-others-depend-on) sets `motion.paired_rms = true`. It uses quadrant RMS error for B motion decisions and for the future P anchor at macroblock QP 20 or higher. Each qualifying P block also considers unrounded vectors from the left, upper, upper-right and collocated positions. It requires High profile with mode decision and subpixel motion search. The option defaults to false.

When both `motion.paired_rms` and `b_prediction.live_midpoint` are enabled in Live ABR with RDO, a flat single-B group uses each picture's nominal QP before offsets and retries. Below 26, the future P anchor uses SATD and the midpoint uses SAD. The midpoint also subtracts one more step from a positive offset at QP 25, or two at QP 24 and below, stopping at zero. The P offset stays unchanged. The paired search threshold still uses the actual slice QP.

For spatial prediction, `spatial_probe_percent = Some(90)` lets the inferred joint prediction compete after the individual list searches. It must cost at most 90% of the selected motion cost. This can reuse motion even when the explicit searches favour different vectors. The probe applies to spatial direct prediction with RDO, including both children in a pyramid. Both percentage settings default to `None`.

In reordered Recording with RDO, eligible P macroblocks can test older short-term references. Disposable B pictures never displace those anchors. In motion-heavy GOPs, CRF can give more weight to the IDR and alternate the QP offsets of paired anchors. With temporal AQ and a limit of two or three B pictures, the default Recording CRF group planner compares costs over at most twelve inputs. See the [earlier measurements and limitations](../wmedia_bench/research/video/enc/common/b_pictures.md#references).

With Recording CRF, RDO, temporal AQ and a limit of three, `tuning.groups.motion_groups = true` selects group length from motion consistency and repeated previews. Two copies between distinct anchors can form a two-B group. Smooth changes or coherent motion can allow three. When the policy caps long motion paths, a repeat in the next eight transitions can relax that cap for the current decision. Forced cuts, rate changes and detected scene boundaries limit the search. The flag defaults to false in the library.

`b_frames` is the largest number of B pictures in a group, from 0 to 3. For example, with a limit of three, I0, P4, B1, B2, B3 have PTS 0, 4, 1, 2, 3 and DTS −1, 0, 1, 2, 3. Only one future anchor waits for presentation. Reset preserves the limit.

Each slice retains reference pictures as needed and reuses storage for trial and disposable output. A B picture uses one reference in each direction. Each 16×16 block can select forward, backward or bidirectional prediction using luma error and the estimated costs of motion and prediction direction. Direct skip is used when the inferred motion matches and no coefficients remain. A disposable B picture never becomes a reference. By default it skips deblocking. Outside fixed QP the default B offset is +9 from that picture’s own nominal QP. The final gap to a neighbouring P can differ under rate control. Set `qp.disposable_b` for the base offset and `qp.outer_b_delta` for the additional offset at the two outer positions of a three-B group. These offsets apply to disposable B pictures. The group planner checks motion or repeat cadence and rate-control headroom. Cuts, flash detection, queued controls and the GOP boundary can shorten a group.

### Small updates across repeated pictures

With B pictures and temporal AQ enabled, `tuning.groups.sparse_groups = true` lets a small local update start or continue a B group even when adjacent frames repeat. It checks the motion-compensated preview error over the current picture and at most three following pictures within the control interval. The peak must exceed 0.05 and stay below one luma level. A completely static interval keeps its normal prediction order. Cuts, forced IDRs, rate changes, pan limits and keyframe spacing still apply.

In Recording CRF this option also redistributes bits toward the less predictable pictures. Below one level of peak error, grouped P anchors use a +2 QP offset and individual P pictures add two to the usual offset. A B picture with less than one level of prediction error adds three to its configured offset. Live keeps its existing rate controller and offsets. The option defaults to false and uses the existing lookahead.

### Optional partitions and hierarchical B groups

Set `tuning.b_prediction.partition_cost = Some(8)` to try 16×8, 8×16 and 8×8 B partitions. Each can select either list or their bidirectional blend using the two whole-block motion winners. With RDO, the winner challenges the unsplit prediction on reconstructed YUV and CABAC cost. Setting `tuning.motion.subpartition_cost = Some(3)` also lets High RDO try 8×4, 4×8 and 4×4 P partitions where coarse motion differs. Both values price each extra partition in estimated bits. Both default to `None`. See [measured tradeoffs](../wmedia_bench/research/video/enc/common/b_pictures.md#partitions).

```rust
use wmedia_h264_enc::{EncodingMode, H264Config, Profile, RateControl, Tools};
let mut config = H264Config {
    mode: EncodingMode::Recording,
    profile: Profile::High,
    tools: Tools { subpixel: true, mode_decision: true, ..Default::default() },
    b_frames: 3,
    b_pyramid: true,
    ..H264Config::basic(RateControl::Crf(27))
};
config.search.qp.reference_b = 6;
config.search.b_prediction.partition_cost = Some(8);
```

A full group emits I0, P4, B2, B1, B3 with DTS −2, −1, 0, 1, 2 in frame ticks. B2 can be referenced by B1 and B3. By default shorter groups use disposable B pictures and retain two slots of initial DTS lead. The stream advertises four reference slots. The encoder holds up to five pictures per slice for the two P anchors, the midpoint, the last output and ongoing work. Reset preserves the option. It needs a limit of three B pictures. The group planner may still select a shorter interval.

With temporal AQ and the pyramid enabled, `tuning.groups.adaptive_pyramid = true` can shorten a four-step interval. Recording CRF with RDO moves the next P to the midpoint and retains one disposable B. The other modes retain two B pictures, keeping the P cadence lower for rate control. The encoder follows up to 512 motion tracks across the proposed group. If a step of at least 12 pixels is followed or preceded by a weak match, that track is at risk. The encoder shortens the group when those tracks cover at least one fifth of the moving area and 5% of the picture. A steady pan with reliable matches can keep the longer interval.

In a two-B group the output becomes I0, P3, B2, B1. B2 predicts from I0 and P3, and B1 can use I0 and B2. The QP offset for B2 is the midpoint of `reference_b` and `disposable_b`. The same order applies when an IDR, rate change or drain leaves only two B pictures. A single B remains disposable. Decoder slots, initial DTS lead and the maximum keyframe interval stay unchanged.

Set `tuning.groups.full_span = true` to choose the longest eligible group without pricing the shorter alternatives. Motion, pans, cuts, rate changes, GOP boundaries and the available lookahead can still shorten it. For B1, each quadrant of B2 supplies its list 0 motion or the reversed list 1 motion when only that list is present. For B3 the motion seed comes from P4, scaled to the shorter distance between B2 and P4. Spatial direct still uses the original collocated zero test.

## Immediate IDR/P encoding

```rust
use wmedia_core::{TimeBase,Video};
use wmedia_h264_enc::{H264Config,H264Encoder,RateControl};
let size=Video{width:1280.try_into().unwrap(),height:720.try_into().unwrap()};
let interval=TimeBase::new(1,60).unwrap();
let clock=TimeBase::new(1,90_000).unwrap();
let rate=RateControl::Cbr{bitrate:6_000_000,vbv_size:6_000_000};
let mut encoder=H264Encoder::new(H264Config::basic(rate),size,interval,clock).unwrap();
encoder.set_bitrate(4_500_000).unwrap();
encoder.request_idr();
```

An ABR target can also have a separate maximum. The larger `vbv_size` lets a difficult scene borrow from quiet seconds before it, while no burst exceeds the maximum plus its own buffer. Without a maximum the behaviour is unchanged.

```rust
use wmedia_core::{TimeBase,Video};
use wmedia_h264_enc::{EncodingMode,H264Config,H264Encoder,RateControl,Vbv};
let size=Video{width:1920.try_into().unwrap(),height:1080.try_into().unwrap()};
let interval=TimeBase::new(1,60).unwrap();
let rate=RateControl::Abr{bitrate:5_000_000,vbv_size:20_000_000};
let mut config=H264Config::preset(EncodingMode::Live,rate);
config.slices=8;
config.max_bitrate=Some(Vbv{bitrate:10_000_000,buffer_bits:10_000_000});
let encoder=H264Encoder::new(config,size,interval,interval).unwrap();
```

`keyframe_interval` counts pictures. With `None`, the encoder uses `mode.recommended_keyframe_interval(frame_interval)`. The frame interval is in seconds per picture, e.g. `TimeBase::new(1001, 30000)` for 30000/1001 fps. The streaming modes allow up to two seconds (59 frames here) and Recording allows four seconds (119 frames).

The GOP length includes the IDR. The next accepted frame consumes an IDR request and restarts the GOP. Backpressure, unsupported input and failed encoding leave the previous reference and request intact. A reset clears both and starts at an IDR. Bitrate updates affect the next accepted frame. The queued packet stays unchanged.

- One filtered short-term reference, 16×16 full-pel diamond search within ±16 samples, chroma interpolation, motion-vector prediction, CAVLC residuals and P_Skip. The reconstructed planes include in-loop filtering.
- `Cqp` sets the slice QP. `Crf` adjusts a base factor by sparse luma activity and picture type. Both accept 0–51. The factor is specific to this encoder.
- `Cbr` starts with a full bit budget. Each accepted frame refills it at the nominal frame interval, carrying fractional bits. The controller adjusts QP, retries over-budget frames up to QP 51 and adds filler NALs for unused credit when space permits. An impossible frame returns `SubmitError::Failed(frame, Error::BufferExceeded)`. Re-encoding can increase latency. Targets are capped at 50 Mbit/s and buffers at 62.5 Mbit. The buffer must hold at least one nominal interval and the interval must allow at least 48 bits.
- A filler NAL takes at least six bytes including its Annex B start code. It must fit before the next refill. If a one-frame buffer cannot pay for rounding up, the encoder fills to the last whole byte that fits. The output can then fall slightly below the target.
- This is an initial frame-level controller. No wall-clock pacing or HRD signalling. Signalled level alone does not guarantee rate conformance.

## Optional coding tools

Choose the profile and the `Tools` in the settings. Baseline uses CAVLC. `Profile::Main` and `Profile::High` use CABAC with initialization set 0 on P slices. Contexts restart on each slice and retry. The frame context and range tables use numeric data from [OpenH264 v2.6.0](https://github.com/cisco/openh264/blob/v2.6.0/codec/common/src/common_tables.cpp). Include [the BSD notice](LICENSE-OpenH264) in distributions.

Enable `subpixel` to refine the integer winner at half- and quarter-sample offsets. A sparse diamond search nominates a candidate for a full visible-block cost check. The reference path uses six-tap luma filtering with an unrounded diagonal intermediate and bilinear chroma interpolation at eighth-sample resolution. Motion prediction and deblocking use quarter-sample units. Both entropy modes support refinement.

`tuning.motion.strategy` defaults to `MotionSearch::Local`. High profile with `subpixel` and `mode_decision` also supports wider searches. These extend the anchor search to 96 pixels and replace the B-picture local fallback with separate integer and fractional searches on each reference list.

- `Independent` uses a staggered set of samples to select the fractional displacement, then compares forward, backward and blended predictions at full resolution.
- `Projected` uses 32×32 motion guides in P pictures. A short integer search feeds horizontal and vertical fractional proposals directly into partition selection. It compares spatial and temporal SATD estimates before paying for two complete coding trials. For B pictures it projects motion from the future reference and checks whether a direct prediction is already competitive. An unsplit prediction can omit residual coding when all four luma quadrants and both chroma planes have low error.
- `Coupled` keeps the projected search for P anchors. It couples the two B lists on disposable pictures and on reference B pictures during a coherent pan. The pan test samples up to 63 positions across a band. It requires travel of at least four luma samples and two thirds of the positions within one sample of the median on both axes. A projected vector can avoid a list search only when both the spatial predictor and the scaled translation agree with it to within three quarter samples. The forward result seeds the backward search. If that prediction is inexpensive and agrees with the projected trajectory, the encoder can use its time-scaled opposite directly. The split and intra comparisons still run for large residuals.
- `Hierarchical` adds a quarter-resolution luma grid. Forward and reverse passes track 32×32 regions and each 16×16 block can refine its own prediction. Bands smaller than 32 pixels on either axis skip this grid. The B search also projects each future 8×8 vector to the intermediate picture, then checks the resulting trajectory against the independent predictions. These hints never change how a decoder infers Direct motion. With mode decision and RDO in flat Recording CRF groups, this search uses the same CABAC motion prices and early B residual checks as `Thorough`. P motion normally uses the lighter search. With `motion.thorough_anchors` enabled for these groups, the P that crosses one or more B pictures uses `Thorough` with gradient refinement. Its B pictures and consecutive P pictures keep the configured search. The library leaves the option off.
- `Thorough` also traces the first motion step into the recent reference and starts a second search on the older P anchor. After fractional refinement, the predicted vector and zero motion can still win on SATD. With RDO it compares Intra16×16 with angular prediction and competitive inter candidates using the reconstructed pixels and CABAC bit count. On an expensive split it can test both transform sizes and recover the whole-block predictor when its estimated cost was within 25% of the winner. Each trial starts with the original prediction and entropy state.

`Coupled` and `Thorough` score whole P candidates with 4×4 Hadamard transforms and round each quadrant separately. This distinguishes an edge concentrated in a few coefficients from diffuse residual noise of the same energy. Scale distortion by 19/16 against the vector price to account for future reuse of the anchor. With these strategies `paired_rms` still changes B matching and adds unrounded P neighbours at QP 20 and above.

With the default `satd_refinement = None`, `Coupled` and `Thorough` estimate quarter-sample corrections from the source and the initial P prediction. They fit one displacement per 8×8 quadrant and a common displacement from the same sums. Each correction is limited to one sample per axis. The original prediction stays in the comparison. By default, `Coupled` takes alternating samples and replaces local integer searches with these proposals. `Thorough` and strategies with explicit partition probes or flow use every interior sample and keep the local searches. An explicit axial threshold selects the four-neighbour method instead. With RDO both strategies can retry a close whole-block P prediction.

Before transforming an uncontested whole B block, both strategies can keep the prediction without a coded residual. All four luma quadrants and both chroma planes must pass QP-dependent error bounds. The bounds are tighter on the reference B, whose error can propagate to its children. `Thorough` also screens the motion cost. A non-direct prediction still signals its vectors.

With RDO, `Coupled` and `Thorough` price each whole B direction from the current CABAC contexts. The forward, backward and averaged predictions compete with the cost of the actual vector differences for each list. The estimate uses the neighbouring skip and Direct flags, direction bins, unary prefixes, bypass tails and signs. An exact Direct match needs no explicit vector. All three estimates see the same probabilities. Only the subsequent coding trial changes the arithmetic state. The configurable list costs still govern partition screening.

Enable `mode_decision` for rate-weighted motion search and SATD comparisons between 16×16, 16×8, 8×16 and 8×8 P partitions. Single-slice Baseline and Main also use the early skip probe, intra mode prices and chroma prediction choices. The encoder tries Intra4×4 on expensive P macroblocks and estimates the cost of dropping weak inter luma residuals. P_Skip still requires its inferred vector and zero coded residual. This is a single-reference approximation with a shared candidate set. It can trade quality for bitrate at the same QP.

Under RDO, `tuning.b_prediction.challengers` controls how many reconstructed alternatives an expensive B block may compare. `BChallengers::One` keeps a single alternative. `Intra` compares a split, Intra8×8 and Intra16×16 side by side. `All` adds Intra4×4, the other prediction direction and the inferred motion without residual. The intra choices also need `b_prediction.intra8x8`.

`tuning.motion.intra_clusters = Some(Default::default())` spends additional P trials only where motion search already failed nearby. It counts intra blocks to the left, above, above right and at the same position in the reference. Trials stop at coarse QPs and once most of the slice is intra. Both options default to the previous behaviour.

With High profile, subpixel search and mode decision, set `tuning.motion.satd_refinement = Some(0)` to test the four axial quarter-sample neighbours of the initial P search result. Skip exact and simple blocks. A positive threshold restricts this work to whole-block SATD above that multiple of the local bit price. Each distinct, in-bounds prediction also competes for the split partitions. The default `None` omits this step.

With mode decision enabled, set `tuning.motion.partition_flow = Some(Default::default())` to refine each local 8×8 integer vector. A least-squares fit to luma gradients proposes one extra quarter-pixel vector. The default gain is 10/8 and the correction is capped at one pixel on each axis. Raise `threshold` to limit this work to quadrants with a large prediction error. The integer candidate still competes on the original SATD and signalling costs. This option is off by default.

On High, the motion search probes spatial and temporal neighbours when the initial match is poor. A partition can reuse a neighbour or a strip translation even when the whole block preferred another vector. This changes encoder decisions only. The decoder still infers the same motion predictor from the coded neighbours. See the [P-picture comparison](../wmedia_bench/research/video/enc/common/motion_search.md#neighbours-and-the-previous-vector-field).

Enable `spatial_aq` to adjust QP by at most three steps per macroblock. The activity is the integer log₂ of one plus visible luma variance. Weight the frame mean by activity to keep flat backgrounds from dominating screen content. Low-activity areas receive lower QPs. The offsets taper to zero at base QP 51. A skipped or zero-pattern block inherits the running QP. The slice QP remains available via `last_qp()`.

```rust
use wmedia_core::{TimeBase, Video};
use wmedia_h264_enc::{H264Config, H264Encoder, Profile, RateControl, Tools};

let size = Video { width: 1280.try_into().unwrap(), height: 720.try_into().unwrap() };
let interval = TimeBase::new(1, 30).unwrap();
let config = H264Config {
    profile: Profile::Main,
    tools: Tools {
        subpixel: true,
        mode_decision: true,
        spatial_aq: true,
        ..Default::default()
    },
    ..H264Config::basic(RateControl::Cqp(30))
};
let encoder = H264Encoder::new(config, size, interval, interval).unwrap();
```

## P2.1 scalar search and skip

The integer search checks a horizontal or vertical scroll candidate within ±16 pixels after the diamond search. A staggered 16×16 luma sample grid per 256-pixel-wide strip keeps a static sidebar independent of a moving viewport. Quiet or narrow strips omit the strip candidate. A candidate must halve the sampled difference from zero motion and win on full macroblock cost to replace the local result.

When the best match still has a high cost, the search also considers the previous picture's co-located vector and individual neighbours. A 64×64 region can request a sparse two-dimensional search in its interior. The result is cached across macroblocks and QP retries for this input. Only the full-block cost can select the vector.

`RateControl::Abr` bounds bursts with the same bit credit as CBR and emits no filler. A cold start estimates QP from bits per pixel. Feedback repays a burst over subsequent frames and treats IDR cost separately. The target is a long-run aim. Static sequences may undershoot and short sequences can spend initial credit.

CBR and ABR retries reuse the slice allocation and motion hints. At row boundaries, a lower bound on Annex B size can reject an over-budget trial before it finishes. The encoder increases QP by eight on early overruns below QP 36 and by four otherwise, up to 51. Completed trials are checked again after escaping. Rejected trials never become references.

The CBR controller responds to a bitrate drop on the next accepted frame, including a forced IDR. The starting QP increases by roughly six per halving, capped at twelve. It compares the last accepted rate with the latest request, so superseded updates and rejected submissions do not compound the increase. All-skip P pictures stop lowering QP once it reaches 26 or below. The [live diagnostic](../wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets) reports the trade-off between peak packet size, quality and subsequent buffer use.

In the exact-match path a zero-cost luma match can bypass the transform and entropy trial only for complete macroblocks with the inferred skip vector, integral chroma positions and identical U and V. Separately, the early P_Skip probe checks visible luma and chroma error at the inferred vector. A zero-vector probe on cropped blocks copies the complete reference footprint to preserve coded padding. Zero luma coefficients bypass inverse transformation. An all-skip slice has zero boundary strengths throughout.

## P0 intra-only compatibility

A keyframe interval of one without the loop filter keeps the constant-QP, all-IDR comparison path. Submission and draining work the same way in every mode.

```rust
use wmedia_core::{Encoder, FramePool, Output, Session, TimeBase, Timestamp, Video, Yuv420p};
use wmedia_h264_enc::{H264Config, H264Encoder, RateControl};

let size = Video { width: 320.try_into().unwrap(), height: 180.try_into().unwrap() };
let interval = TimeBase::new(1, 30).unwrap();
let clock = TimeBase::new(1, 90_000).unwrap();
let mut config = H264Config::basic(RateControl::Cqp(26));
config.keyframe_interval = Some(1);
config.tools.deblocking = false;
let mut encoder = H264Encoder::new(config, size, interval, clock).unwrap();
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

- Even visible dimensions, with edge replication and SPS cropping to cover non-multiple-of-16 sizes.
- QP 0–51, Constrained Baseline, one slice, CAVLC, Intra4×4 vertical/horizontal/DC luma selection, chroma DC prediction, integer transforms and in-loop reconstruction. An oversized or unrepresentable block uses I_PCM. QP 0 is still lossy. Deblocking is disabled in the slice header.
- One output slot. Drain it before sending again or recover the frame from `SubmitError::Full`. PTS maps directly to the configured packet time base. Raw Annex B cannot preserve arbitrary application timestamps by itself.
- Picture buffers are reused. Output bitstreams still allocate. Use the settings above for inter prediction and rate control.

To compare all three reconstructed planes against a separately installed FFmpeg executable, run the following command from the repository root.

```sh
cargo test --locked --release -p wmedia_h264_enc --test intra -- --include-ignored
```

## Automatic level selection

Constrained Baseline, Main and High select the lowest supported level from 1 through 5.0 for the padded macroblock dimensions, nominal frame rate and decoder slots. Frame rates above 172 fps and configurations beyond Level 5.0 return `Error::Invalid`. For example, 2340×1080 fits Level 5.0 at 30 fps and exceeds the macroblock rate at 60 fps. The frame interval is independent of the packet clock.

ABR and CBR also check the target bitrate and VBV capacity against the profile's VCL limits. For example, at 1080p30 High, a 25 Mbit/s target with a one-second buffer fits Level 4.0. A 26 Mbit/s target requires 4.1. Changing the reference layout before encoding regenerates the SPS. Read the stream descriptor after configuration. A runtime `set_bitrate` above the published level returns `Error::Invalid` and preserves any pending request. Open a new stream to raise the level.

CRF and CQP have no bitrate or VBV bound. Level selection does not constrain their output or certify conformance of individual access units.

## Profiles and slice workers

`slices` divides every picture into independent rows of blocks. In Baseline and Main, several slices use the same rate-weighted search as High, with a more permissive zero-motion error budget on near-static regions. All three planes are checked before committing a skip. At coarse QPs the motion price and skip error budget are capped to protect moving detail. Non-High profiles lift the cap from QP 46 to leave room for tight buffer retries.

The High subset uses 8-bit 4:2:0 and flat scaling. With mode decisions enabled, smooth intra regions can use Intra8×8 with filtered DC, horizontal or vertical prediction. Sharp edges retain Intra4×4. Correlated whole-block inter residuals can use the 8×8 luma transform. The PPS advertises transform-size signalling. It can seed the search with a shared translation up to 48 pixels and uses a QP-dependent motion cost. Mode decisions include an early P_Skip test on all three planes, directional chroma prediction and a signalling cost for Intra4×4 luma modes. Each access unit contains one to sixteen row slices, at most one per macroblock row. Wasm supports a single slice.

Each slice owns its reference, entropy state and motion search. Multi-slice encoding uses scoped workers including the caller, with no global pool. AQ statistics are local to a slice. Prediction and filtering respect independent slice boundaries. A frame commits all references together after the complete packet fits the VBV budget. The optional contiguous reconstruction is assembled on first access. Slice count can change the encoded bytes and compression efficiency.

### Shared scheduling

For buffered temporal AQ without a time budget, `encoder.input_analyzer()` can prepare adjacent inputs when there is at most one B picture or the group policy uses `full_span` or Recording `motion_groups`. The Recording CRF preset can still prepare consecutive pairs. The encoder prices longer distances against the reduced images it actually accepted. Explicit multi-distance group search returns `None`. Call `producer.prepare(frame)` in display order on the input thread, then pass each result to `encoder.send_prepared(input)` on the encoding thread. The application controls the handoff and its capacity. For one extra frame in flight, provide one extra input pool slot. The producer stores reduced luma grids and can release the previous full-size frame immediately.

Preparation computes motion between adjacent inputs and measures spatial activity per macroblock. The encoder checks the predecessor and allocation policy, applies scene and rate boundaries and normalizes activity within the final slice layout. A missing or incompatible prediction is recomputed. Ordinary `send` can be interleaved with prepared input. On backpressure, `send_prepared` returns the original frame for retry with `send`. Queue depth, packet order and VBV acceptance are unchanged.

On native targets, enable the optional `rayon` feature (also `rayon` on the facade) and pass an application-owned `Arc<rayon_core::ThreadPool>` in `config.threads`. Multiple sessions can share the same fixed worker budget. Without a pool, scoped workers code the slices. The pool schedules the existing slice partition, so a different worker count does not change the bitstream. By default, a single-slice encoder codes the picture on the caller. The encoder never initializes a global pool.

With the native `rayon` feature, `parallel_lookahead` allows temporal AQ of the newest queued input to run alongside an independent encoding decision. `parallel_b_frames` overlaps the first B picture's spatial AQ and forward motion hints with coding of its future anchor. This also works with a single B picture. Only the committed past anchor and source pixels are needed. A three-B pyramid prepares its reference midpoint first. Groups with two disposable B pictures may also encode them together, reserving one extra working picture, scratch storage and slice payloads on demand. Each output still commits in decode order. A QP mismatch or insufficient VBV credit can discard speculative work. Both default to off, use only an injected pool with at least two workers, and stay inactive under a Live time budget. Neither changes queue depth. All work finishes inside receive.

### Frame parallelism

For buffered High with B pictures and a pool, `threads.pictures` schedules that many pictures at once. One slice per picture gives frame parallelism alone. With more slices, the pool schedules each row band independently. After P4 and the reference B2, for example, workers can encode bands of B1, B3 and the next P anchor together. When two neighbouring bands finish filtering, the worker copies their shared search margins. A dependent band starts as soon as its own references and margins are ready, even if other bands of the parent are still running. The last worker assembles the packet in slice order. The session recycles a picture’s buffers once all of its consumers have finished.

The depth counts pictures scheduled but still awaiting output. It ranges from one to the mode's lookahead. `Some(0)` codes one picture after another. `None` lets the encoder choose: five in Live and twelve in Recording if the settings allow it and there are several slices, otherwise one after another. An explicit number that the settings do not allow is an error. The input limit remains `lookahead + 1`, including these jobs. Increasing the depth reserves more working pictures and leaves fewer future inputs for new decisions. This can change the grouping, AQ and rate decisions. For fixed settings, changing the worker count preserves the bytes. The first successful input pins the pool until reset. Jobs can run between calls. Reset and drop wait for outstanding jobs.

Packets, `last_qp()`, reconstruction and rate feedback advance together in decoding order. ABR predicts the cost of queued packets from accepted packets of the same picture type. With `max_bitrate`, a P picture encoded with a relaxed `vbv_skip` threshold invalidates its cost estimate. The pipeline waits for an ordinary sample of that type before projecting past it again.

If an actual packet exceeds VBV credit, the encoder retries that picture at a higher QP. A speculative picture already at QP 51 can retry once at the same QP if committed credit allows a higher `vbv_skip` tolerance. On replacing a reference, the encoder recomputes unpublished descendants before they can reach the caller. A packet that still cannot fit returns `Error::BufferExceeded` and stays queued until reset.

The pipeline takes precedence over both overlap switches. It needs CRF, CQP or ABR, a fixed slice layout and an application pool. Live wall-clock feedback, scheduled dependency AQ and VBV recovery with reserved IDR credit or overflow skips require sequential decisions. ZeroLatency retains immediate output.
