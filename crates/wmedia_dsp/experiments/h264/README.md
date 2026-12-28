# H.264 encoder SIMD comparison

**Keep the production dispatch tables.** On 2026-12-28 this shared implementation increased process time in all 48 comparisons. The increase exceeded 5% in 19 of 24 cases on AMD EPYC 7B13 and all 24 on Google Axion (Neoverse V2). Even the best six-clip aggregate was +7.0%. This exceeded the 3% target and the 5% review range on both hosts, so we skipped the Mac run.

## Scope

The control uses the encoder at `7be16dc` with its existing AVX2 or NEON and dot-product paths. The [preparation script](prepare.py) creates an isolated workspace and directs the encoder's `DspFns::detect` to a new table. [The adapter](ops.rs) implements the operations in the [AVX2 schedule](../../src/h264/x86/avx2.rs) using the fixed-width vector types and operations of `fearless_simd` 1.4.0. The names preserve the original call sites. The candidate includes prediction, search, costs, transforms, quantization and filtering. It retains scalar fallbacks in that schedule, including 4×4 luma prediction. The decoder's `BlockFns` stays unchanged. Compiling the scratch copy emits dead-code warnings for the disconnected native encoder entries.

This measures the cost of sharing a mature schedule. It cannot establish a minimum overhead for the library. The x86 test keeps the block grouping, but some operations require several library calls. On Arm the candidate splits wide vectors and uses different grouping from the existing NEON implementation. It preserves Arm's sparse diamond entry and single-block fallback on two axial half-pixel phases. The first Arm test caught the latter difference. We corrected the candidate and reran the original checks. The fixed compile-time CPU token avoids per-operation selection. No per-architecture tuning of the translation was performed.

## Complete encodes

Linux, rustc 1.100.1, release, thin LTO, one codegen unit, Rayon, eight workers and eight slices. Both builds used `-Ctarget-cpu=x86-64-v3` on EPYC and the default AArch64 target on Axion. We used the [six regression inputs](../../../wmedia_bench/research/video/enc/protocols/regression_inputs.md), 120 frames each, `mac-dev4`, streaming at 4 and 8 Mbit/s for 720p and 1080p respectively, and Recording at CRF 27. This is a screening experiment. It does not compare against external encoders or use any held-out material.

Four paired rounds per point alternated order, with the benchmark load guard. All 384 encodes matched the corresponding SHA-256 across builds, repetitions and hosts. The candidate passed 39 DSP unit and 38 motion tests on EPYC, 42 and 38 on Axion. The process time changes below use the median control wall fps divided by median candidate wall fps minus one, then the geometric mean of ratios across clips. Positive means slower.

| Profile | EPYC process | EPYC encode only | Axion process | Axion encode only |
|---|---:|---:|---:|---:|
| ZeroLatency Baseline | +9.0% | +10.7% | +20.3% | +22.9% |
| ZeroLatency High | +9.5% | +10.6% | +21.7% | +24.2% |
| Live High | +7.0% | +8.5% | +26.3% | +29.9% |
| Recording High | +7.7% | +9.3% | +37.1% | +43.0% |

| EPYC | Camera 720 | Camera 1080 | Game 720 | Game 1080 | Screen 720 | Screen 1080 | Geomean |
|---|---:|---:|---:|---:|---:|---:|---:|
| ZeroLatency Baseline | +11.5% | +12.3% | +10.7% | +12.6% | +2.3% | +5.1% | +9.0% |
| ZeroLatency High | +10.5% | +12.2% | +9.1% | +10.4% | +5.9% | +8.9% | +9.5% |
| Live | +10.4% | +10.3% | +8.4% | +9.4% | +1.2% | +2.8% | +7.0% |
| Recording | +9.4% | +8.7% | +8.9% | +11.3% | +3.5% | +4.8% | +7.7% |

| Axion | Camera 720 | Camera 1080 | Game 720 | Game 1080 | Screen 720 | Screen 1080 | Geomean |
|---|---:|---:|---:|---:|---:|---:|---:|
| ZeroLatency Baseline | +25.9% | +30.2% | +26.4% | +29.8% | +5.6% | +6.7% | +20.3% |
| ZeroLatency High | +30.2% | +33.3% | +20.4% | +26.8% | +10.0% | +11.4% | +21.7% |
| Live | +35.3% | +36.3% | +32.4% | +36.8% | +10.6% | +9.7% | +26.3% |
| Recording | +39.5% | +38.5% | +41.9% | +54.5% | +25.6% | +24.8% | +37.1% |

## Kernel diagnostics

After the complete encodes, we ran the existing Criterion `motion/detected` cases separately, native then candidate. The table gives the central estimates in ns. These short runs locate large differences. They cannot apportion total time or establish small gains.

| Kernel | EPYC native → shared | Axion native → shared |
|---|---:|---:|
| Integer SAD | 22.9 → 32.8 | 15.8 → 16.0 |
| Early integer rejection | 21.2 → 20.3 | 15.8 → 7.3 |
| Four-way diamond | 39.1 → 88.0 | 27.6 → 38.6 |
| Axial batch | 60.7 → 111.9 | 110.5 → 179.4 |
| Quarter-pixel SAD | 120.9 → 241.4 | 197.4 → 537.6 |
| Chroma 8×8 | 32.2 → 39.2 | 17.4 → 34.9 |
| Macroblock SATD | 20.1 → 35.3 | 28.1 → 117.9 |
| Forward quadrant 8×8 | 24.2 → 29.7 | 23.6 → 34.4 |
| Inter levels | 101.2 → 113.3 | 137.8 → 160.1 |
| Vertical edge batch | 32.2 → 30.9 | 39.2 → 31.5 |

The adapter computes byte SAD with maximum, minimum, subtraction and widening pairwise sums. In disassembly of symbols under the motion backends, EPYC had 167 static occurrences of `vpsadbw` in the control and one in the candidate. Axion had 93 `udot` instructions in the control and none in the candidate. These counts describe code generation only. They depend on inlining and do not measure instruction frequency. The Arm SATD result also includes the choice of a 256-bit lane schedule on a 128-bit target. A separate NEON-shaped implementation would be needed to isolate that effect.

## Reproduce on the measured CPUs

From the workspace root with the six regression inputs prepared, extract the control at `7be16dc`. The historical preparation script expects that revision's motion module and feature names. Keep the two executable paths absolute.

```bash
set -eu
exp="$PWD/crates/wmedia_dsp/experiments/h264"
run=$(mktemp -d)
if [ "$(uname -m)" = x86_64 ]; then
    export RUSTFLAGS=-Ctarget-cpu=x86-64-v3
fi
mkdir "$run/control"
git archive 7be16dc | tar -x -C "$run/control"
python3 "$exp/prepare.py" "$run/control" "$run/candidate"
(cd "$run/candidate" && cargo test --release --locked -p wmedia_dsp --features opus --lib --test motion)
for tree in "$run/control" "$run/candidate"; do
    (cd "$tree" && cargo build --release --locked -p wmedia_bench --features rayon --bin wmedia_bench)
done
bash "$exp/compare.sh" "$run/control/target/release/wmedia_bench" \
    "$run/candidate/target/release/wmedia_bench" "$run/results"
for tree in "$run/control" "$run/candidate"; do
    (cd "$tree" && cargo bench --locked -p wmedia_dsp --features opus --bench h264 -- \
        'motion/detected/(integer_sad|integer_reject|diamond_batch|quarter_sad|mb_satd|chroma_8x8|inter_levels|forward_quadrant_8x8|edge16_v_batch|axial_batch)$' \
        --noplot --warm-up-time 0.15 --measurement-time 0.4 --sample-size 20)
done
```

## Replacing the scalar base

The production change keeps the handwritten motion kernels above. We compared release builds of `fda3e8c` and the new base with rustc 1.100.1 and the workspace target settings. The encoder used [compare.sh](compare.sh) with six 120-frame regression clips per route, eight workers, eight slices and four alternating rounds. ZeroLatency High, ZeroLatency Baseline and Live used 4 or 8 Mbit/s according to resolution. Recording used CRF 27. Each host produced 192 encodes across both builds, with identical streams in all pairs. The decoder passed all 418 checks per host on 209 pinned streams with one and eight threads, including the 103 streams where a refusal is permitted.

| Host | ZeroLatency High | ZeroLatency Baseline | Live | Recording | Decode, 1 thread | Decode, 8 threads |
|---|---:|---:|---:|---:|---:|---:|
| Linux EPYC 7B13 | 0.991× | 1.002× | 1.000× | 1.004× | +0.58% | +0.14% |
| Linux Axion | 0.980× | 0.988× | 1.003× | 0.995× | −1.16% | −1.47% |
| macOS Apple M1 | 1.007× | 1.007× | 1.005× | 1.000× | +0.34% | −1.21% |

Encoder columns give the geometric mean of the throughput ratios (new / old). Decoder columns give the change in time per frame, using the geometric mean of the old / new median frame rates for five speed streams. The decoder also used four alternating rounds with the harness load guard. These comparisons isolate the change and leave the external acceptance measurements intact.

A diagnostic on the detected decoder table found smaller blocks sensitive to vector width. The 4×4 inverse-add saved 11%, 48% and 60% on EPYC, Axion and M1 respectively. The 8×8 inverse-add cost 17% more on EPYC and saved 3–5% on Arm. Scaling a 16×16 block saved 19–60%, while 8×8 scaling cost 10% more on EPYC and 18% more on M1. The probe used stride 32, scale 41, offset 1, shift 6 and signed residual coefficients from −255 to 255. It timed 300,000 calls per case over eight alternating rounds. The x86-64-v3 entry is limited to weighted prediction. Compiling every decoder operation for the wider vector level made inverse transforms slower. The base keeps wide accumulators for weights outside the proven 16-bit range.

## Preview and chroma costs

This follow-up compares the encoder at `d175529` with the [shared preview kernels](../../src/h264/portable/preview.rs). Both builds use the same handwritten motion kernels and the same presets. The encoder still owns sampling positions, border extension, scene decisions and search limits.

The table gives the change in median time over ten alternating rounds of an isolated release probe. Each SAD input had the same compile-time length in both builds. The [Criterion cases](../../benches/h264.rs) exercise these lengths, 16 histogram bins, a 32×18 grid for the five correlation sums and a 1,920-pixel input for a 480-cell row.

| Host | SAD 16 | SAD 28 | SAD 64 | SAD 576 | Histogram | Correlation sums | Preview row |
|---|---:|---:|---:|---:|---:|---:|---:|
| Linux EPYC 7B13 | −0.34% | +0.70% | −26.90% | +0.11% | −0.64% | −67.78% | −23.99% |
| Linux Axion | +0.48% | +8.11% | +5.26% | −44.33% | −0.01% | −42.89% | −49.30% |
| macOS Apple M1 | +0.27% | +13.36% | +7.41% | −3.67% | +0.04% | −43.95% | −62.71% |

The 28-byte case occurs when checking a possible cut for camera motion. It rose from 1.21 to 1.38 ns on M1. The 64-byte chroma block rose from 1.36 to 1.46 ns there. Keep these cases visible when testing changes to the reduction. For the full grid the kernel accumulates two independent groups of 32 differences before summing across lanes.

We then repeated [compare.sh](compare.sh) against `d175529` using normal dispatch. Each entry is the geometric mean of six throughput ratios (new / old) over four alternating rounds.

| Host | ZeroLatency High | ZeroLatency Baseline | Live | Recording |
|---|---:|---:|---:|---:|
| Linux EPYC 7B13 | 1.007× | 1.008× | 1.018× | 1.012× |
| Linux Axion | 1.006× | 1.005× | 1.019× | 1.012× |
| macOS Apple M1 | 1.006× | 1.008× | 1.016× | 1.024× |

For a separate correctness check we selected `DspFns::portable()` and `BlockFns::portable()` in a scratch build. One paired round against normal dispatch covered all 24 points on each host. Every stream hash agreed across dispatch paths, machines and the earlier comparison with `fda3e8c`. The portable decoder passed the same 418 checks per host. The scratch build supplies no timing evidence.

## Coefficient arithmetic and intra prediction

The comparison starts at `862ea84`. The [encoder](../../../wmedia_h264_enc/src/quant.rs) still selects matrices, biases and levels. It shares DC transforms and inverse scaling with the decoder. The handwritten prediction and batch-transform kernels are unchanged.

The tables give changes in median nanoseconds per call, with eight alternating rounds. The isolated release probe checks the result of each expression before timing. It compares the former codec-local expressions and the [portable kernels](../../src/h264/portable/mod.rs) in one binary, with the same fixed block sizes and runtime parameters. The [Criterion cases](../../benches/h264.rs) use the group `coefficients`.

| Host | Luma DC transform | Chroma DC round trip | Quantize 4×4 | Quantize 8×8 | Nearest levels 8×8 | Rescale 8×8 | Inverse step |
|---|---:|---:|---:|---:|---:|---:|---:|
| Linux EPYC 7B13 | −47.57% | −16.77% | −39.73% | −29.35% | +0.47% | +0.21% | −0.91% |
| Linux Axion | −77.31% | −15.35% | −22.29% | −10.88% | +5.30% | −6.00% | −1.84% |
| macOS Apple M1 | −70.00% | −8.59% | −32.96% | −5.40% | −5.39% | −4.54% | −3.40% |

| Host | Intra SAD 16×16 | Intra SAD 8×8 | Plane and SAD | Residual pairs | Edge strength | Reconstruction error 4×4 | Add DC 8×8 |
|---|---:|---:|---:|---:|---:|---:|---:|
| Linux EPYC 7B13 | −60.08% | −61.69% | −79.27% | −33.41% | −96.94% | −2.39% | −19.92% |
| Linux Axion | −49.19% | −71.63% | −68.07% | −8.22% | −87.14% | +0.62% | −51.28% |
| macOS Apple M1 | −66.35% | −83.17% | −64.51% | −20.57% | −89.84% | +9.49% | −44.72% |

Shifting the inverse factor before multiplying gives the same 32-bit result, even when a damaged stream causes wraparound. Scaling 8×8 blocks initially took 9.62% more time on Axion and 7.23% more on M1. Shifting the factor first eliminated those regressions. On M1 the 4×4 reconstruction error still took 2.08 ns per block, up from 1.90 ns.

The first 8×8 nearest-level kernel processed four coefficients at a time. That raised the cost on EPYC by 20.60%. A separate width sweep found that 16 coefficients per group took 18.91 ns, matching the former 18.91 ns. The table shows the subsequent integrated kernel. Its increase on Axion amounts to 0.44 ns per block. The group size lets the compiler schedule independent products together. It does not imply that the CPU executes one 16-lane multiplication.

### End-to-end checks

For each comparison [compare.sh](compare.sh) encoded the six regression clips on each of four routes for four alternating rounds. Each row below represents 192 encodes across the two builds. Ratios are geometric means of the candidate's median frames per second divided by the control's median on each clip. The decoder columns give the change in time per frame over five speed streams.

| Host | ZeroLatency High | ZeroLatency Baseline | Live | Recording | Decode, 1 thread | Decode, 8 threads |
|---|---:|---:|---:|---:|---:|---:|
| Linux EPYC 7B13 | 1.001× | 1.012× | 1.019× | 1.037× | −0.18% | −0.26% |
| Linux Axion | 0.997× | 1.017× | 1.000× | 1.001× | −0.26% | −0.54% |
| macOS Apple M1 | 1.012× | 1.009× | 1.017× | 1.007× | −0.45% | −0.17% |

We repeated the encoder comparison directly against `fda3e8c`, before the first H.264 base migration, with the same toolchain, worker count, slice count and presets.

| Host | ZeroLatency High | ZeroLatency Baseline | Live | Recording |
|---|---:|---:|---:|---:|
| Linux EPYC 7B13 | 1.010× | 1.030× | 1.040× | 1.050× |
| Linux Axion | 0.985× | 1.012× | 1.018× | 1.005× |
| macOS Apple M1 | 1.013× | 1.017× | 1.019× | 1.014× |

The lowest and highest ratios below are for individual clips in the direct comparison. Each host contributed 24 points. The load guard discarded entire groups on busy runs and repeated them. Each accepted group contains four pairs.

| Host | Lowest ratio | Highest ratio | Discarded groups |
|---|---|---|---:|
| Linux EPYC 7B13 | 0.999× ZeroLatency High, `game1080` | 1.091× Live, `camera1080` | 0 |
| Linux Axion | 0.972× ZeroLatency High, `screen1080` | 1.032× Live, `camera1080` | 0 |
| macOS Apple M1 | 0.991× ZeroLatency High, `camera1080` | 1.062× ZeroLatency Baseline, `screen1080` | 5 |

All encodes for each point produced identical Annex B bytes. One additional round per host selected the portable tables explicitly and reproduced all 24 stream hashes. The detected and forced decoder tables each passed 418 checks per host on 209 streams at one and eight threads. The checks include the 103 streams with permitted refusals. The forced runs check equality only. These are regression comparisons within wmedia and leave external acceptance results unchanged.
