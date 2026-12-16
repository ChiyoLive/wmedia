# H.264 encoder research on shared information and rate-distortion decisions

English | [简体中文](RESEARCH.zh.md) · [Design targets](../../DESIGN.md#41-measurable-target) · [Acceptance protocol](../wmedia_bench/results/tracks_protocol.md)

**Research question.** Which information can be reused across source pictures? Where would extra reference bits lower the total window cost? What can geometry add beyond pairwise matching and conventional coding methods?

**Progress.** [G1.2a](../wmedia_bench/results/gte/g1/graph/README.md) passed both source recovery panels. Only three of eight natural crops improved with the graph candidate. Five were required. Retain the representation and controls, stop expansion of this predictor and isolate geometry with fixed candidates in G1.2b.

**History.** R1–R6.1 are complete. The default Live configuration remains unchanged. R6 found a benefit from B direction RDO on fixed windows, with limited opportunities on the natural schedule. R6.1 retained the original scheduler and added opt-in VBV recovery. The [experiment archive](../wmedia_bench/results/gte/README.md) records the evidence behind these decisions.

## Branch plan

The former `codex/gte-h264-macos` branch was fast-forwarded into `codex/h264-macos` and deleted. Both lines of work start from the same code and R6.1 evidence at `d1396ff`. This split applies to internal H.264 development. Changes to `main` still follow the [contribution guide](../../CONTRIBUTING.md).

| Branch | Purpose | Next step |
|---|---|---|
| `codex/h264-macos` | Deliver a maintainable Rust software encoder. Prioritize Live and evaluate each mode against its own quality, throughput and resource targets | Continue the P2 milestones with R7. Hold coding decisions fixed and measure the end-to-end benefit of frame scheduling, analysis reuse and SIMD |
| `research/gte-h264` | Explore the Geometric Tensor Encoder. Analysis, search and decisions may be redesigned freely within the constraints of a standard H.264 stream and verifiable reconstruction | G1.2b fixes candidates and budgets to isolate the effect of geometric cost |

G1 proposes sharing relationships from source pictures before asking how efficiently H.264 can express them. Keep the existing encoder as a control and derive those relationships independently of its chosen macroblocks and references. Expensive offline searches can estimate the opportunity within a finite candidate set. Compare geometric features against simple predictors, report analysis costs and distinguish hypotheses inspired by the papers from refinements of established coding methods.

### Bringing research into engineering

1. Record the hypothesis, control revision, input hashes, commands, costs and failures on the research branch. Identify the implementation to replace and the intended benefit. Screen on development data and keep validation and test separate under the [corpus rules](../wmedia_bench/datasets/README.md).
2. Start from the current engineering branch. Port only the candidate, necessary dependencies, regression tests and evidence. Use `git cherry-pick -x` for self-contained commits. For prototypes coupled to research code, reimplement the idea against engineering interfaces and cite the source revision. Avoid merging the entire research branch.
3. Compare against the current engineering implementation with matched inputs and budgets. Verify reconstruction with an independent decoder and check timing, VBV, forced IDR and drain. Require identical bitstreams for optimizations that preserve decisions. For changed decisions, compare full quality curves at measured rates. Measure throughput, CPU, peak memory and tail latency separately. Retain changes with reproducible net gains. Product acceptance still follows the [existing protocol](../wmedia_bench/results/tracks_protocol.md).

### Keeping the engineering branch clean

Remove unsuccessful runtime paths and their dedicated switches. Keep negative results, reproduction steps, correctness tests and reusable replay tools. Keep code specific to a single experiment on the research branch or in an archived patch. Before removing it, verify that the recorded revision or patch can reproduce the experiment.

R5 [NEON pruning](../wmedia_bench/results/gte/pruning/trial.patch), R6 [direction trials](../wmedia_bench/results/gte/joint/trial.patch) and R6.1 [dynamic scheduling](../wmedia_bench/results/gte/topology/trial.patch) are already archived. The [GTE replay entry point](src/lib.rs) is gated by `#[cfg(test)]`. The optional `VbvSkip::after_overflow` has a separate recovery test and defaults to off.

## GTE architecture hypothesis

The Geometric Tensor Encoder (GTE) starts with shared information in a video and searches for decisions that a standard decoder can reconstruct within compute, memory, latency and rate budgets. H.264 is the first output target. Analysis can use any representation. Search must account for what the target can express.

1. **Represent information.** Describe shared regions in a bounded window using motion paths, visibility, texture and confidence. Several regions may share a source. Keep those hypotheses separate from the actual coding reference graph. Start with translation and matching error as controls.
2. **Choose jointly.** Compare reference links, motion, partitions and quantization in the same window. Prioritize decisions that affect later reconstructions. A factor graph could represent local distortion, reference dependencies, syntax costs and legality. Minimizing the sum of costs uses min-plus operations. Applying algebraic tensor theorems directly would require further justification.
3. **Consult the backend during search.** Reject infeasible plans using decoded picture buffer limits, decode order and buffer credit. Trial encodes return actual bit counts and reconstruction error. Isolate reference pictures, entropy contexts and rate control between candidates. Commit only decisions due now and revise the remaining plan as inputs arrive. The decoder never needs the internal representation.

Start with GTE-0 to measure the opportunity within a finite candidate set. R1–R2 check propagation estimates, R3–R4 test candidate generation using shared information and R5–R6 evaluate pruning and joint optimization. **Toggle geometric features with the solver and budget held fixed.** Compare with simple features and include analysis time. The minimum over a restricted set cannot establish a bitrate lower bound for H.264 as a whole. If R7 explores GPU execution, report data movement and synchronization separately and keep a CPU control.

## Second phase of GTE research

**New question.** Which information can we describe once and reuse across regions? At a given distortion tolerance, how cheaply can H.264 reconstruct them? The R series below remains a historical control. G1 is distinct from the earlier GTE-1.

| Stage | Objective and deliverable |
|---|---|
| G1 | Discover sharing across source pictures and isolate any additional contribution of geometry |
| G2 | Jointly choose reference topology, motion, partitions and quantization under H.264 constraints. Compare enumeration, beam search and approximations |
| G3 | Design reference reconstructions and measure current loss against downstream savings |
| G4 | Choose quantized coefficients across pictures and compare with local residual RDO |
| G5 | Approximate, prune, reuse and accelerate. Measure the gap to small-window optima and resource curves |
| G6 | Return to Live and Recording and compare with x264 under the original product protocol |

Separate spatiotemporal analysis, shared representation, geometric cost, joint optimization and the H.264 backend. Try the decomposition `X_t ≈ Σ_k M_kt ⊙ W_kt(S_k) + E_t`. S is shared content, W a geometric transform, M visibility or mixing weight and E the remaining information. A hyperedge links several observations of one source. Allow gaps and alternative sources. Test original, motion-aligned, feature and coding-cost coordinates separately. Approximate sharing is a hypothesis. Ordinary low-rank fits and quantization error cannot establish that arithmetic tensor geometry applies to video.

Minimize total window distortion plus λ times actual bits, with optional prices for compute and latency. Set those two prices to zero offline within stated window and candidate limits. Keep legality, reference dependencies and applicable VBV constraints hard. Return actual bits and exact reconstruction from trial encodes. Measure idealized models outside the target syntax separately. Keep the product path native Rust and standard decoders independent of the representation.

### G1 experiments and independent criteria

| Experiment | Controls and targets |
|---|---|
| G1.0 | Deterministic Rust scenes with per-pixel provenance, motion, visibility and mixing. Construct (XA, XB, XC) and (XY, XZ, YZ) from independent uniform bits. Each frame has entropy 2 bits and each pair shares 1 bit of mutual information. Distinguish joint entropies 4 and 3 bits from observations alone and recover common versus pairwise sharing |
| G1.1 | Use only luma for multiscale bidirectional matching, tracking, occlusion and reappearance. Compare pairwise SAD and a local rank-one model. Hide generator labels, encoder MVs, QPs, partitions and references. Require F1 ≥ 0.90 on each identifiable scene |
| G1.1b | Test multi-source tracks, weighted components and held-out prediction against the independent criteria below |
| G1.2 | Compare A pairwise SAD/SATD, B trajectories, C adding visibility, D sharing hypergraph, E adding geometric cost and F adding multiple approximation scales. Fix candidates, solver and budget. Reduce mean regret at least 10% against the strongest non-geometric control. Regret is chosen RD cost minus the candidate minimum. Claim no improvement over zero regret |
| G1.3 | Trial encode to separate absent, missed and uneconomical sharing. Vary reference positions, quality, hierarchy, partitions, motion and residuals. Independently decode every stream and match reconstructions exactly |
| G1.4 | Compare the original encoder, conventional search and small enumerable subsets at square sizes 64/128/256, lengths 4/8/16 and QP 22/28/34/40. Find better plans and quantify the remaining gap. At measured rates require equal-work development mean SSIM BD-rate ≤ −3% without material PSNR or VMAF regression. Freeze regression tolerances and candidate budgets before encoding |

### First G1.0 and G1.1 protocol

- Fix 96×96, 8 and 16 frames and seeds 1/2/3. Primary scenes are static, translation, a fixed HUD over a pan, occlusion then return, and a brightness ramp. Report rotation with scale, repeated texture, particle noise and a two-layer mixture separately to stress resampling, ambiguity, negatives and multiple sources. Enumerate the bit experiment in four luma levels and measure the joint distribution directly.
- Probe centers every four pixels in frame zero against all later frames. Truth is a visible site with the same source and texture coordinates. Cropping and occlusion remove sites. Count per source, allowing each prediction to match at most one. A wrong location incurs both a false positive and a miss. Pool counts per scene and report `2TP/(2TP+FP+FN)` or undefined for zero denominator. Also report recall after a gap, whole-track recovery and false positives. Judge the visibility-aware tracks with reconnection across gaps, without per-scene selection.
- Use the original development works ohka-art, shaka-driving, exvs and ananta. Freeze the method before checking ileheart-milk-crown, ikiru, shaka-apex and mini-metro. Use only the central 96×96 luma crop of the middle 16 frames of each locked dev input. Without labels report only coverage and cost. Record input hashes, commands, elapsed time, CPU, peak memory and failures. Seal validation and test. G1 has no real-time gate. Evaluate synthetic recovery, geometry and compression independently.

### G1.1b Multi-source separation and identifiability

**Hypothesis.** Can two independently translating luma contributions recover the failed G1.1 mixture tracks and reduce prediction error on unseen frames? Start with global constant velocities and weights. Defer spatially varying opacity. Expose only luma and time indices. Hide scene, textures, motion and weights except in an explicit oracle control.

- Reuse 96×96, 8/16 frames and seeds 1/2/3. Cross first-layer weights 1/4, 1/2 and 3/4 with three pairs of image velocities in pixels per frame, (−1,0) and (0,1), (0,0) and (2,−1), (1,1) and (−1,−1). The first equal mixture must match Blend byte for byte. Stress a weak 1/8 layer and unequal contrasts. Check rejection on a single layer, shared velocity and independent noise.
- Withhold t=N/2 completely from fitting, tuning and selection. Use its predecessor for inner selection. Require a strict reduction of at least 10% in inner MSE to select two layers. Refit on all remaining frames. Avoid wraparound and score the same interior with a four-pixel margin. Compare the previous frame, a single aligned mean, two aligned contributions summed directly, blind alternating least squares and a two-layer fit with known motion. Report both unconditional and selected results.
- Retain the G1.1 anchor lattice and compare visible site sets in every target. Permit one layer permutation per window. Also report the lower correlation of the two separately demeaned weighted components on the missing frame. Count wrong motion or a missing layer as zero. Infer weights from component standard deviations only under independent equal-variance assumptions. Exhibit identical observations with distinct weights and contrasts to separate weighted contributions from physical opacity.
- Pool six runs per primary motion and weight cell for the selected model. Require source F1 ≥ 0.90, mean lower correlation ≥ 0.90, first-weight MAE ≤ 0.05 and ≥ 3 dB gain from pooled held-out SSE against one layer. Require no false split on the three rejection controls. Report stress cases separately. After freezing, reuse the eight dev crops for held-out error and costs only. Infer neither true layers nor bitrate from those crops. G1.2a builds a sharing hypergraph, G1.2b isolates geometric cost and G1.2c varies approximation precision.

### G1.2a Local sharing hypergraph

**Hypothesis.** Can a common source link luma observations across occlusion while two sources contribute to one observation and physically distinct substitutes stay available? Infer from visible original pictures only. Each source hyperedge joins observations at the same integer velocity and motion-aligned position. Keep exact nonflat 3×3 within-frame alternatives separate from physical identity. Permit observations without reliable support. Retain incidence for G1.2b.

- Reuse all nine G1.1 scenes and add Panels with independent quadrants for static, horizontal pan, vertical pan and an equal blend. Use 96×96 at lengths 8/16. Pool seeds 1–3, freeze the implementation and repeat separately on 4–6. Always hide t=N/2. Estimate local motion within ±2 pixels/frame on 8×8 regions. Withhold t−1 again for model choice and refit afterwards. Never wrap borders.
- From the G1.1 frame-zero grid, compare sites reachable along source edges in each later visible frame with pixel provenance. Credit each source at most once per frame. Charge missing, duplicate and wrong sites. Exclude the hidden frame. Require on each panel F1 ≥ 0.90 separately on static, pan, HUD, reveal, ramp, repeat and blend, and ≥ 0.80 on Panels. Require ≥ 0.80 recall on the first visible return after occlusion, ≥ 0.90 retrieval on nonflat interior Repeat probes with a substitute and ≤ 1% noise links per anchor and visible target pair. Report rotation with scale separately. Ablate by restricting each observation to at most one source.
- Score the hidden frame inside the same four-pixel margin. Compare copying, two-frame motion compensation, short-step tracking, single aligned mean, three-sample cancellation, the global G1.1b selector and the local graph. Compare tile selectors with the same inner holdout before and after adding the graph. Report wrong choices and hindsight minimum error. Judge prediction separately. Require strictly lower SSE on at least five of the eight locked dev crops and lower equal-work mean MSE to expand prediction trials. These tests address representation and prediction only. Geometry and coding gains remain open. Keep validation and test sealed.

## Start with an observable effect

Consider display order `P0 B1 B2 B3 P4`. When encoding P4, the encoder has already reconstructed P0. The three B pictures can use either anchor. P0 alone may preserve a static HUD, while only P4 shows texture revealed by a pan. Even if all three B pictures reference both regions, extra bits may have very different returns. Hold P0 fixed, change the reconstruction quality of P4 and measure changes in rate and distortion for the three B pictures and later dependents.

[Euclidean geometry in the asymptotic spectrum of tensors](https://github.com/openai/math/blob/main/preprints/Euclidean-geometry-in-the-asymptotic-spectrum-of-tensors-November-24-2026/paper.pdf) assigns a geometric cost to a shared index. In the plane this is half the perimeter of the sites' convex hull times the base-two logarithm of the number of possible index values. [Arithmetic tensor geometry](https://github.com/openai/math/blob/main/preprints/Arithmetic-tensor-geometry-December-11-2026/paper.pdf) studies lower bounds under specific approximation errors. These [research manuscripts](https://github.com/openai/math) motivate asking when references can substitute for one another. They supply neither a mapping from video blocks to sites nor an equivalence between geometric cost and H.264 bit count. Compare any geometric feature against simpler predictors.

The current [MB-tree](src/lookahead/tree.rs) estimates prediction savings on luma downsampled by four along each axis and propagates them backwards in display order. Optional two-reference analysis assigns weights by match strength and temporal distance. In [earlier trials](../wmedia_bench/results/policy_review.md) this reduced the Recording VMAF bitrate gap on camera720 while slightly widening the SSIM gap. A separate [early skip experiment](../wmedia_bench/results/motion/README.md#early-residual-screening-diagnostic) lost 1.383 dB PSNR at 4 Mbps on camera1080. These results motivate R1 and R5 respectively.

## Research sequence

| Stage | Experiment and control | Evidence to proceed |
|---|---|---|
| R1 Measure dependency | Compare marginal benefit from paired encodes with reference counts and current MB-tree scores | Unchanged replays reproduce the control. Identify ranking errors and their cost |
| R2 Reconstruction baseline | Following the [TPL paper](https://arxiv.org/abs/2108.11586), predict from original and reconstructed reference blocks to estimate extra rate and distortion due to quantization | Improve ranking over the simple R1 controls on matched samples. Report CPU and memory overhead |
| R3 Shared information across references | Compare past only, future only and both available. Measure the incremental gain of another reference, then test local covariance or low-rank features after motion alignment | Distinguish redundant texture, newly visible detail and occlusion better than R2 and simple bidirectional costs. Improve actual encoding curves |
| R4 Structured motion prediction | Model global motion, local motion and residuals. Compare existing temporal seeds, global translation and local low-rank candidates. Keep the original search in uncertain regions | Find more high-quality candidates under equal search budgets or reduce end-to-end time at equal quality |
| R5 Search bounds | Build SAD lower bounds from partition sums and compare with exhaustive evaluation of the same candidates | Preserve winners, tie handling and identical bitstreams while saving time overall. Evaluate approximate pruning separately as a lossy change |
| R6 Joint temporal decisions | Test temporal QP, structure-aware distortion and candidate rescoring across pictures separately and together against [layered RDO](../wmedia_bench/results/rdo_review.md) | Isolate each gain, check for double counting of reference value and inspect VBV, tail latency and per-clip curves |
| R7 Parallelism and SIMD | Freeze winning decisions. Evaluate frame scheduling, reuse of analysis and vectorization of hot kernels in turn | Compare against serial and scalar paths for determinism, reconstruction, throughput and resource costs before formal acceptance |

R4 and R5 can run independently. If R3 cannot consistently beat a simpler model, carry the cheaper model into R6. Investigate tensor decomposition for small integer transforms only if profiling identifies a bottleneck there.

## GTE-1 first experiment

**Result.** All [512 paired replays](../wmedia_bench/results/gte/live/README.md) completed. C scored positively and beat all controls on 0/4 clips. It changed B's four choices in only three of 32 windows, winning one, tying one and losing one. Equal-clip mean net savings per block were −6414.16 for A, −18733.62 for B and −14997.38 for C. Zero means leaving the block alone. These rate-distortion costs cannot establish bitrate savings at equal quality. Retain the existing MB-tree and simple statistical controls. Leave the hull feature offline.

**Goal.** Given 16 candidate reference blocks in a picture and four slots for protection, does the spatial distribution of dependents improve net window savings for the selected blocks? In GTE-0 a width-two beam never beat the best uniform QP in six comparisons. Measure savings with R1 first, then test one geometric feature offline on the same samples. Leave the online solver and product defaults unchanged.

### R1 paired replay

1. **Pin inputs and control.** Start with Live on `ohka-art`, `shaka-driving`, `exvs` and `ananta` from the [lock file](../wmedia_bench/datasets/wmedia-bench.lock.csv). These cover static avatars, pans with overlays, particles and cuts. Preserve frame rates and counts. Start at 8 Mbps for 1080p with four workers, four slices and `aq-tree-b-rdo-angles`. Record the current commit and all settings. Use the [development baseline](../wmedia_bench/results/development/README.md) at `7216b5f` for historical context only.
2. **Verify replay.** Declare a sampling rule for reference macroblocks spanning dependency scores and motion strengths. Replay identical inputs from identical state with no intervention first. Require matching bitstream and reconstruction hashes. Fix the GOP, reference relationships and target QPs of other blocks. Allow subsequent prediction modes to change. Stop at cuts, IDRs, rate changes or the window boundary.
3. **Change one block.** Lower the target QP of one eligible reference block by one step in the trial relative to the control. Log effective QP, whether reconstruction changed, reference links and retries. Follow coding dependencies, including B pictures displayed before the future anchor. Measure visible YUV squared error and actual Annex B bits separately for the entire current picture and its dependents. Keep and label unchanged, failed and budget-exhausted samples.
4. **Compute labels.** Use each control picture's slice QP to price bits in both runs at `λ = price_q8(QP) / 256` squared-error units per bit. Subtract trial cost from control cost on dependent pictures. Subtract the extra cost of the current picture to obtain net window savings `−ΔJ` for one block. Leaving QP unchanged saves zero.

Sample eight P anchors with dependents at evenly spaced positions per clip. Split full macroblocks into four groups at the picture medians of MB-tree score and motion magnitude. Take four evenly spaced blocks per group and fill shortages in raster order. Save the sample manifest before collecting the planned 512 pairs. Replay from identical state with Live's ten-picture lookahead. Require byte-identical unmodified replay and verify both reconstructions with independent FFmpeg decoding. Keep unchanged observations. Investigate missing pairs, failures and mismatches before drawing conclusions from a partial sample.

### Geometric feature comparison

Before deciding anchor QP, trace regions back to the anchor block along existing low-resolution preview paths. Compensate global translation using component-wise medians of reliable vectors at each step. Place the resulting centers and the anchor block center in one plane in macroblock units. Use zero translation for a step without reliable vectors. Exclude trial outcomes and actual reference links discovered after the decision from all predictors.

| Policy | Ranking |
|---|---|
| A | Current continuous MB-tree importance score. Also report preview reference count alone |
| B | Predict net savings from MB-tree score, preview reference count, dependency duration in frames and maximum compensated displacement |
| C | Add only half the convex hull perimeter of the points to B. Use zero for one point and the maximum pairwise distance for collinear points |

Use the same ridge regression for B and C. Standardize on training data and minimize mean squared error plus `0.01 × sum of squared weights`, excluding the intercept from the penalty. Fit on three development works and score the fourth, rotating through all four. Break ties in raster order. Keep validation and test sealed.

**Decision rule.** Average the four highest ranked individual savings per picture, then weight pictures equally within each clip. Require C to score positively and strictly beat A, count alone and B on at least three clips. Its equal-clip mean must also be positive and beat each control. Report paired differences, Spearman correlation, gap to the best four observed labels, misrankings and feature overhead per clip. This is an exploratory screen. Separate block savings cannot establish the effect of changing four blocks together.

Only after a pass, encode the selected four blocks together under normal rate control and check interactions and full curves. Otherwise keep the simpler model for R2 and record the lack of additional evidence for this feature. All three product targets remain unchanged.

## GTE-2 reconstruction error in Live

Reuse all 512 GTE-1 probes and their individual savings, including unchanged outcomes. Freeze the four folds, ridge penalty, tie rule and four picks per window. Require identical inputs, control streams, reconstructions, schedules and samples. Keep validation and test sealed.

- D adds the control anchor block's visible luma SSE to B. This control isolates the value of knowing local error alone.
- T adds two signed sums to D. Follow the same admitted preview paths as R1. Where a future block projects onto its assigned anchor, predict each overlapping 4×4 luma tile twice with fixed motion, first from original and then from reconstructed anchor pixels. Use the anchor slice QP for both residuals. Sum differences (reconstructed reference minus original reference) in post-quantization SSE and CAVLC residual bits at fixed `nC = 0`.

This [TPL-inspired](https://arxiv.org/abs/2108.11586) proxy needs a preliminary anchor encode. Exclude future reconstructions, subsequent coding decisions and trial outcomes from its inputs. Report analysis time and memory separately from the offline harness.

**Advance T only if** it scores positively and strictly beats A, count, B and D on at least three works and on the equal-work mean. Report selected gains, ties and losses, rank correlations and missed opportunities. A pass warrants a joint encode with normal rate control. A failure keeps the simple comparisons for R3. Product targets stay unchanged.

## GTE-3 reference availability in Live

**Result.** [Matched B decisions](../wmedia_bench/results/gte/sharing/README.md) improved over past alone at 324 of 512 coordinates, including 117 of 163 without preview links. Ranked by raw SAD improvement the selected positions averaged 23026.13 in net savings, ahead of S (19791.32) and G (19022.69). G cleared all controls on zero works. Normal access lost to the better single direction in hindsight at 132 positions. Carry these failures into R6 for candidate rescoring. No online change follows.

Only Shaka Driving has B pictures in the sampled GTE-1 windows. To cover all four development works, replay each original prefix through anchor t, including reordered pictures, then encode t+2 as P and t+1 as disposable B at the accepted anchor slice QP with spatial AQ. Keep the 512 raster positions, including those without preview links. These are new B decisions at the same coordinates. Original P intervention labels do not transfer.

At each sampled B block freeze the two motion candidates found by the ordinary search. Measure past alone, future alone and normal access to both lists. A single list uses its whole-block candidate. Normal access retains direct, blend and partition decisions. Re-encode the rest of the picture freely. Verify all streams from IDR with FFmpeg and require an unchanged unrestricted replay after the trials.

Use visible whole-B YUV SSE plus actual Annex B bits priced at the B slice QP as J. Rank by the incremental gain of allowing the future, `J_past − J_both`. Separately report `J_future − J_both` and `min(J_past, J_future) − J_both`. Keep negative gains. Compare raw MB-tree, the R2 feature set refit on this task, raw SAD improvement over past, and S (the two aligned luma SADs, rounded blend SAD and target QP). G adds only the correlation of the two centered prediction residuals to S, zero for constant residuals.

Keep the GTE-1 ridge, folds, raster tie break and four picks per window. G must be positive and strictly beat every control and the mean of all candidates on at least three works and on the equal-work mean. Only a pass warrants an online curve experiment. Report the unlinked subset and analysis costs separately. This screen measures the value of list access given a search pair, without a claim about optimal motion, true occlusion or default Live performance.

## GTE-4 motion seeds in Live

**Result.** On [3222 searches](../wmedia_bench/results/gte/seeds/README.md), the temporal path reached 80.22% hits, the local median 79.71%, the rank-one fit 79.40% and the common search 79.30%. Every global median was zero. L passed on zero works. In a separate production comparison at the 8 Mbps target, enabling the existing temporal option improved PSNR, SSIM and VMAF together only on EXVS. Keep defaults unchanged.

Replay the same 32 P anchors against their actual reconstructed references. Keep the 512 prior coordinates and add 128 evenly spaced full blocks per anchor from the remaining raster positions before observing motion costs. Record early skips separately. Use all sampled blocks that reach motion search. Keep the development split, locked control hashes and independent decoder checks.

Compare five seed policies in one diagnostic integer search. C uses the Live predictor, zero, colocated, strip and neighbor seeds. At the existing difficult-block gate, offer one extra seed before the neighbors. T follows the optional preview path to the actual reference. G uses the component median of the frame's valid paths. M uses the median of a 5×5 neighborhood excluding the center. L fits a local affine displacement with rank-one spatial variation to the same neighbors. Require at least eight valid neighbors for M and L. Reject singular fits and L fits with RMS vector error above four pixels. Missing or rejected seeds leave the common search intact.

Spend exactly 24 distinct valid full-block SAD evaluations per policy, including seeds. Refine with a common diamond and fill unused slots deterministically. Compare with exhaustive integer search in the same legal ±48 pixel range, using the encoder's predictor-relative vector price. Count cost ties as hits. Report mean excess cost, hits, fallback coverage, analysis overhead and losses. Average blocks within each anchor, then anchors within each work, then works equally.

Advance L to an online test only if it strictly improves hit rate and does not increase mean excess cost against **each** simpler policy on at least three works and on the equal-work mean. Retain the simpler controls otherwise. A fixed evaluation budget isolates proposals. It cannot establish end-to-end speed, fractional-pixel quality or bitrate savings.

## GTE-5 exact diamond pruning

Freeze the Live control at `0219ee5` on the four GTE development works, 1080p, 8 Mbps, four workers and slices. Keep the ordinary motion policy. Single-candidate SAD already stops early. Target the four-way NEON integer diamond on complete interior blocks. Leave partial blocks, boundaries, fractional search, SATD and reconstruction alone.

Compare C (unchanged), P (sum absolute differences of horizontal pixel-pair sums on eight alternating rows), H (exact SAD of those rows, reusing the partial sums) and F (full SAD before vector pricing). Reject a batch only if the minimum of all four lower bounds strictly exceeds the incumbent including vector cost. Nonnegative vector costs make rejection safe. Retain original order and tie handling for survivors. Cross-check every batch against the unbounded kernel in a separate run. Require identical decisions, stream bytes and decoded pixels.

Use release builds without counters for timing. Rotate four orders to balance positions within work. Compare median paired wall throughput ratios and CPU seconds per second of video. To follow up, require a speed win on at least three works, at least 1% improvement on the equal-work mean and no mean CPU increase. Repeat a qualifying result independently before keeping a hot-path change. These thresholds govern this experiment only.

**Result.** Each trial checked 21,591,136 batches and matched the control stream and reconstruction on all four works. H skipped the remaining eight rows in 23.80% of batches. Equal-work wall throughput changed by −1.60% for P, −0.36% for H and −0.59% for F. Mean CPU cost increased in all three trials. [None qualified for a repeat](../wmedia_bench/results/gte/pruning/README.md). Keep the existing NEON kernel.

## GTE-6 joint decisions across pictures

Freeze Live at `d207efe` on the four GTE development works. Compare all eight subsets of three changes to `aq-tree-b-rdo-angles`. Q narrows the disposable B offset from +9 to +6. S uses the existing full structural weight 16/16. D rechecks the past, future and blend of the same two motion winners using reconstructed YUV and CABAC cost from the same committed state. Keep the original winner on ties. Keep MB-tree, GOP rules, motion search, four workers and slices fixed. Do not force B pictures in Live.

Use 1080p at 2/4/8/16 Mbps, one-second VBV, native cadence, FFmpeg reconstruction checks and per-work BD-rate against the unmodified encoder. Report missing curves, unchanged streams and interactions. At 8 Mbps separately measure paired throughput, CPU, RSS and p95/p99 latency. Consider a follow-up only with valid curves on all works, lower SSIM and VMAF BD-rate on at least three, lower equal-work means for both, mean PSNR BD-rate regression ≤1%, mean paired speed ≥95% and valid VBV. No default changes on development evidence alone.

Separately replay the 32 R3 windows. Check D at the original 512 B positions against unrestricted and single-list results, with no hindsight in D. For a two-picture bound, compare a P at the anchor QP or one step finer followed by a disposable B at the anchor QP. Choose P by its own cost or by P plus B, holding the price at the anchor QP and counting each picture once. Repeat with D and S independently and together. Report changes of winner, gains and losses, including high-QP cases. This offline bound uses decoded outcomes and cannot select the online policy. Keep validation and test sealed.

**Exploratory follow-up.** After inspecting the first two replay works, test whether a P selector can estimate the B contribution without encoding B. Use the admitted B source, the committed past and each reconstructed P. On the upper-left 4×4 luma tile of each 8×8 cell compare colocated past, future and rounded mean. Z uses the minimum prediction SSE. T uses the minimum reconstructed SSE plus residual price at the anchor QP with the R2 transform and CAVLC proxy. Scale by four. Compare against P alone and half the measured P distortion reduction credited once to B. Score every choice on actual P+B cost, with ties keeping the original P. Report the cost of the extra P separately. This analysis cannot promote a policy. Reconsider on fresh windows only if it beats both controls on three works and the equal-work mean with the default distortion and directions.

**Result.** [Whole-picture direction RDO](../wmedia_bench/results/gte/joint/replay.md) reduced the fixed-price B cost in 32 of 32 constructed windows. Charging the B cost reversed the P-only QP choice in 5 of 32 control windows. Prediction SSE and the quantized residual estimate recovered the same three EXVS wins. Separate edge and texture weights from the local gradient structure tensor did not change those choices. The adaptive schedule emitted B pictures at only three of the fifteen completed control points. Q+D lowered SSIM BD-rate by 0.333% on Shaka Driving. [No Live arm cleared the screen](../wmedia_bench/results/gte/joint/README.md). EXVS exceeded VBV at 2 Mbps in every arm. Retain C. Investigate scheduling and VBV separately before extending B search.

## GTE-6.1 Live reference topology and VBV

Freeze `1d7e69f`, the four GTE development works and the original 2/4/8/16 Mbps Live grid. Trace each new grouping decision and every VBV attempt. Match all successful control hashes and the EXVS failure. Count overlapping gates as well as exclusive causes. Exclude pending B pictures from decision counts. Keep IDR, cuts, forced access, rate changes and the one-second packet budget as hard boundaries.

Replay the 32 R3 prefixes at 8 Mbps. Compare display-order PP and BP over exactly two new pictures at the same anchor QP, then repeat BP at the capped +9 B offset. Charge actual bits at a common anchor price and visible YUV SSE. Match BP to R6 and decode every branch independently. Measure the regret of a cheap preview decision against always PP and always BP. No actual trial output may enter preview selection.

Test a dynamic Live choice with ordinary rate and boundary checks. For a broader follow-up require valid matched curves on at least three works with lower SSIM and VMAF BD-rate on three, PSNR regression at most 1% on average, no new failures and at least 95% mean paired 8 Mbps throughput. Count missing points as failures. Treat EXVS recovery separately. Compare to existing low-credit skip relaxation, check retries and drain, verify every packet and decoded picture, and require unchanged hashes at previously successful control points before keeping any automatic fallback. No frame drops, filler shortcuts or extra credit. Validation and test stay sealed.

**Result.** In the [topology replay](../wmedia_bench/results/gte/topology/README.md), BP won 7/32 matched windows at equal QP and 13/32 at a capped +9 B offset. The preview selected eight losses in each comparison. In Live, none of three complete curves improved on both SSIM and VMAF. Mean paired throughput was 1.041×. Keep the current scheduler. Separately, `VbvSkip::after_overflow` allowed EXVS at 2 Mbps to drain after one additional QP 51 retry, preserving all 15 successful control hashes. The two-second clip spent initial credit and averaged 2.82 Mbps. The option can obscure motion and stays off by default. The original missing point remains a failure in the scheduler comparison.

## Decision model and implementation boundaries

Compare a candidate `a` with a control `b` from the same state. Each delta below is candidate minus control. A negative total favors the candidate. R1 reports `−ΔJ` as net window savings.

```text
ΔJ = ΔD_current + λ_current · ΔR_current
     + Σ i∈dependents w_i · (ΔD_i + λ_i · ΔR_i)
```

Set all `w_i = 1` in R1 and count each affected picture once. Test decay, edge and texture weights separately in R6. Use actual replays for offline checks and estimate costs only for competitive candidates online. In R5, disjoint partitions give the SAD bound `Σ |Σ residual| ≤ Σ |residual|`. Prune only when the bound strictly exceeds the incumbent cost. This SAD bound does not directly bound SATD or reconstruction error.

Keep analysis with the display-order input. Let GOP planning, rate control and motion search share read-only previews, motion fields, reference dependencies and structural features. Only committed reconstructions update reference state. Rejected candidates and VBV retries must never accumulate credit twice. Start inside `wmedia_h264_enc` without exposing these features to `wmedia_core`, decoders or applications. Preserve H.264 compatibility and follow the [clean-room policy](../../DESIGN.md#2-license-and-intellectual-property-constraints) for public literature and external controls.

| Mode | Reference | Analysis budget |
|---|---|---|
| ZeroLatency | OpenH264 2.7.0 | Current and historical information only, immediate output, no reordering |
| Live (priority) | x264 veryfast with VBV | 10 future pictures, test bounded approximations first |
| Recording | x264 medium with CRF | 40 future pictures, compare more complete joint decisions |

## Validation and experiment log

Follow the [corpus rules](../wmedia_bench/datasets/README.md). Tune on dev and check fixed inputs for regressions. Compare a small frozen shortlist on validation. Evaluate test once per release after freezing the release candidate. Use one configuration per mode across clips without clip-specific parameters.

Follow the [acceptance protocol](../wmedia_bench/results/tracks_protocol.md). Verify reconstruction with an independent decoder and check timestamps, forced IDR, rate steps and drain. Run quality and timing separately. At each resolution and for each clip, use measured rates and require BD-rate ≤ +10% separately for PSNR, SSIM and VMAF. Median throughput must reach both 60 fps and 95% of the reference at each of four points. Missing points, decode failures and invalid curves cannot pass. Report CPU, peak RSS, energy when available, peak queue depth and p95/p99 latency.

Archive commands, commit, machine and build settings, input hashes, parameter changes, raw results and failures in the benchmark results directory. Link findings below, including discarded ideas and what evidence would warrant revisiting them.

| Stage | Status | Evidence and next step |
|---|---|---|
| GTE-0 | Picture QP pilot complete | [Synthetic windows](../wmedia_bench/results/gte/README.md) beat the best uniform QP in three of six conditions. Geometry remains untested. Keep the uniform control |
| GTE-1 / R1 | Complete, hull feature failed | [Clip scores](../wmedia_bench/results/gte/live/scores.csv) and [misrankings](../wmedia_bench/results/gte/live/README.md). Stop before joint interventions |
| GTE-2 / R2 | Complete, 1 of 4 works passed | [Scores and failures](../wmedia_bench/results/gte/tpl/README.md). T trailed local error alone on average. Keep the simple controls and stop before joint interventions |
| GTE-3 / R3 | Complete, correlation failed | [Raw SAD improvement led all four works](../wmedia_bench/results/gte/sharing/scores.csv). Retain it as a control. Revisit direction choice at high QP in R6 |
| GTE-4 / R4 | Complete, local rank-one fit failed | [Fixed-budget scores](../wmedia_bench/results/gte/seeds/scores.csv) and [temporal switch measurements](../wmedia_bench/results/gte/seeds/live_scores.csv). Keep T optional |
| GTE-5 / R5 | Complete, exact but no net win | [Paired measurements](../wmedia_bench/results/gte/pruning/scores.csv) and [decision](../wmedia_bench/results/gte/pruning/decision.csv). Retain the original diamond search |
| GTE-6 / R6 | Complete, no qualifying Live arm | [P+B costs](../wmedia_bench/results/gte/joint/group_scores.csv) and [Live curves](../wmedia_bench/results/gte/joint/curves.csv). Keep the direction trial for comparison |
| GTE-6.1 / R6.1 | Complete, original scheduler retained | [Topology and VBV recovery](../wmedia_bench/results/gte/topology/README.md) were evaluated separately. Recovery remains opt-in |
| R7 | Engineering, pending | Evaluate scheduling, shared analysis and SIMD against the same serial decisions |
| G1.0 | Complete | [Four-level observations](../wmedia_bench/results/gte/g1/bits.csv) recovered one three-way source versus three pair-only sources. Joint entropy was 4 and 3 bits respectively under a known bit-plane representation |
| G1.1 | 5/5 primary scenes passed | Across [54 samples](../wmedia_bench/results/gte/g1/summary.csv), primary scene F1 was 0.969–1.000. Repeated texture scored 0.292 and the blend 0.004. Exploratory short steps with reconnection scored 0.957 on repeats against 0.980 for adjacent tracking. [Eight dev works](../wmedia_bench/results/gte/g1/development.csv) measure coverage only |
| G1.1b | 9/9 primary cells on both panels | [Original and new seeds](../wmedia_bench/results/gte/g1/layers/README.md) reached primary site F1 of 1 with 0/36 false splits. Only 6/12 weak layers selected. Unequal contrast makes opacity ambiguous. Retain copy and cancellation on natural crops |
| G1.2a | Recovery passed, prediction failed | [Both panels](../wmedia_bench/results/gte/g1/graph/README.md) passed 9/9 checks. Panels F1 was about 0.996, falling to 0.939 with shifted boundaries. Rotation with scale scored about 0.15. [Mean dev MSE](../wmedia_bench/results/gte/g1/graph/decision.csv) fell from 129.15 to 126.69, still above copy at 107.46 |
| G1.2b | Pending | Hold candidates and budgets fixed against the strongest non-geometric control. G1.2a held-out SSE cannot establish actual RD regret |
| G1.2c | Pending | Vary approximation precision and measure changes in sharing and decision quality |
