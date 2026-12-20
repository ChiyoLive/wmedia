# GTE-0 window QP experiment

> **Engineering archive.** Replay code, Python drivers and their tests live on `research/gte-h264`. For the original commands and patches in this directory use the shared revision `da554b1` in a separate checkout. Paths to research sources are relative to that revision. The engineering branch retains the measurements, negative results and trial patches.

The [GTE-1 Live experiment](live/README.md) tests whether geometric features improve reference block selection.
The [GTE-2 reconstruction experiment](tpl/README.md) measures error propagation.
[GTE-3](sharing/README.md) measures the incremental value of a second reference at matched B blocks.
[GTE-4](seeds/README.md) compares motion seeds at a fixed integer search budget and checks the existing temporal switch in Live.
[GTE-5](pruning/README.md) checks exact four-way SAD pruning and measures net Live throughput on Apple M1.
[GTE-6](joint/README.md) compares temporal QP, structural distortion and B direction RDO in Live and [matched P+B replays](joint/replay.md).
[GTE-6.1](topology/README.md) tests PP versus BP scheduling and independent low-credit recovery.

Does varying QP across pictures help once we have already selected the best
uniform QP for the same window? This test-only experiment (`crates/wmedia_h264_enc/src/gte.rs`)
at `3f826eb` isolates that question before introducing geometric features.
It uses the encoder from `e5f7d1b` on Apple M1 with Rust 1.98.1 and FFmpeg 7.1.1.

## Procedure

An opaque panel uncovers a synthetic texture that stays still or translates
two luma pixels per picture. Each 64×64 I420 sequence at 60 Hz starts at an
IDR with QP 28. Four P pictures independently choose from 25, 28 and 31.
One more P at QP 28 measures the effect on a dependent picture before the
stream ends. Every replay starts with a fresh encoder. Only the CQP controller
changes between pictures. Use one slice, CABAC, subpixel refinement and mode
decision with spatial AQ off. Reference topology and local coding algorithms
stay fixed.

Score all six pictures by `J = SSE + λ × bits` using unweighted visible YUV
squared error and every Annex B bit. The three fixed prices reuse the same
encodes. Lower is better. In the [measured rows](window_qp.csv), `gap` is
absolute excess J over the best of 81 schedules for that texture and price.

| Policy | Choice of the four variable QPs |
|---|---|
| fixed | Always 28 |
| uniform | Best of the three constant schedules, including tail cost |
| greedy | Keep only the cheapest prefix after each decision |
| beam2 | Keep two prefixes per step, then choose by cost including the tail |
| exact | Minimum full-window cost among all 81 schedules |

Beam policies use recorded prefix costs. They cannot see the tail until
after pruning. Ties favor lexicographically smaller QP sequences.
The test checks equal costs for shared prefixes, compares full-width search
with enumeration and verifies all 972 reconstructed pictures byte for byte
with FFmpeg. Separate replay checks cover identical output and prefix bytes.

## Results

| Pan | λ | Best uniform J | Exact J | Reduction from uniform |
|---:|---:|---:|---:|---:|
| 0 | 17 | 669390 | 669390 | 0% |
| 0 | 34 | 1067870 | 1067190 | 0.064% |
| 0 | 68 | 1805448 | 1805448 | 0% |
| 2 | 17 | 1120900 | 1120900 | 0% |
| 2 | 34 | 1923572 | 1900437 | 1.203% |
| 2 | 68 | 3403844 | 3386775 | 0.501% |

Beam width two beat greedy in all six comparisons but never beat the best
uniform schedule. Keep a uniform control when testing richer candidates.
These are two related synthetic inputs and three prices. The measurements
establish neither a BD-rate gain nor a speed result. Geometry, B pictures,
VBV, real footage and the three product comparisons remain untested here.

## Reproduction

From the repository root with FFmpeg on PATH, run the tests before extracting
the CSV so a decoder error cannot be hidden by a successful filter.

```sh
cargo test --release --locked -p wmedia_h264_enc --lib gte:: -- --include-ignored --nocapture --test-threads=1 > target/gte0.log
grep -E '^(pan|0|2),' target/gte0.log > target/gte0.csv
diff -u crates/wmedia_bench/results/gte/window_qp.csv target/gte0.csv
```
