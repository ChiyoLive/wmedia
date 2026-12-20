# GTE-5 exact pruning of four-way integer motion search

> **Archived experiment.** Run these commands against `da554b1` with its research tools. See the [archive notes](../README.md).

**Keep the original NEON kernel.** All three trials preserved the stream
and reconstruction on the four development works. None met the
[predefined criteria](../../../../wmedia_h264_enc/RESEARCH.md#gte-5-exact-diamond-pruning)
for an independent repeat. The closest trial, H, skipped the second half
of 23.80% of the batches. Wall throughput changed by −0.36% and CPU time
per second of video by +0.37% on the equal-work mean.

| Trial | Batches rejected | Share | Works faster | Wall FPS change | CPU change |
|---|---:|---:|---:|---:|---:|
| P, sums of pixel pairs | 4,825,405 | 22.35% | 0/4 | −1.60% | +1.30% |
| H, reuse half SAD | 5,137,781 | 23.80% | 0/4 | −0.36% | +0.37% |
| F, skip vector pricing only | 10,569,731 | 48.95% | 1/4 | −0.59% | +0.38% |

Each trial saw the same 21,591,136 batches. Shares above pool batches.
The timing columns give every work equal weight.

| Work | H rejected | P wall FPS change | H wall FPS change | F wall FPS change |
|---|---:|---:|---:|---:|
| exvs | 5.21% | −1.63% | −0.17% | −0.23% |
| ananta | 30.66% | −1.80% | −1.08% | −2.05% |
| ohka-art | 62.92% | −1.93% | −0.14% | +0.25% |
| shaka-driving | 9.06% | −1.06% | −0.04% | −0.32% |

H avoids 11.90% of the pixel differences in this kernel overall, since
each rejected batch saves eight of sixteen rows. Even on ohka-art,
where it avoids 31.46%, the extra reductions and control flow yield no
measurable end-to-end win. P repeats the full SAD for every survivor.
F already paid for all pixels. Its rejection share measures how often
these SADs alone exclude the whole batch. The experiment cannot isolate
branch, dispatch or instruction scheduling costs. Four rounds on one M1
are insufficient to establish a small slowdown or predict other hardware.

## Exactness

C is the unmodified Live encoder at `0219ee5`. For complete interior
16×16 diamonds, compare the minimum bound across left, right, up and down
against the best cost so far, including its vector cost. On the eight
even rows, P accumulates `|r0 + r1|` for adjacent residuals. H accumulates
`|r0| + |r1|` and retains the sums for the odd rows. F computes the
full SAD. The triangle inequality and nonnegative costs give
`P ≤ H ≤ F ≤ SAD + vector cost` for every candidate. Strictly exceeding
the incumbent in all four directions ends only the current scale.
Otherwise evaluate the original ordered batch, including ties.
Boundary fallback, partial blocks, single-candidate early exits,
fractional motion search and SATD remain unchanged.

The instrumented test build recomputed every batch with the original
kernel. It asserted all four SADs exceeded the incumbent on rejection
and checked the exact four costs otherwise. [Counts](counts.csv) split
these checks by work and pixel step. The twelve [verification runs](runs.csv)
matched the frozen [Live inputs and hashes](../live/runs.csv), control
records and window manifests. Each stream and reconstruction also
matched a fresh C run with `cmp`. FFmpeg decoded each trial to the same
I420 SHA-256. Verification timings include instrumentation and file I/O
and are excluded from the speed screen.

## Measurement and decision

Apple M1, Rust 1.98.1, FFmpeg 7.1.1, Live 1080p, 8 Mbps ABR, one-second
VBV, four workers, four slices, `aq-tree-b-rdo-angles`, default motion
policy. exvs and ananta each use 120 frames at 60 Hz, ohka-art uses
600 at 30 Hz and shaka-driving 600 at 60 Hz. Only development clips
were opened.

The [64 release processes](timing.csv) had no verification counters.
All emitted the frozen stream hash for their work. The four orders
`CPFH PHCF HFPC FCHP` rotate by work, balancing positions and immediate
predecessors within rounds. For each work, take the median of the four
within-round trial/control ratios separately for wall FPS and CPU
seconds per video second. [Scores](scores.csv) also report unpaired
medians and encoder-only FPS for context. Average the four ratios with
equal work weights. An independent repeat requires strictly faster wall
FPS on at least three works, mean wall FPS ratio ≥ 1.01 and mean CPU
ratio ≤ 1. No [decision](decision.csv) qualified.

## Reproduction

From the repository root, audit the archived observations and regenerate
the scores in memory without media, network access or a Rust build.

```sh
uv run --no-sync python crates/wmedia_bench/tools/pruning.py
```

To repeat on Apple silicon use a clean checkout at the results commit,
the four prepared clips, cached Cargo dependencies, FFmpeg and about
18 GiB of scratch space. Leave `WMEDIA_BENCH_*` and `WMEDIA_GTE5` unset.
Build C before applying the [trial patch](trial.patch) from `3fb8046`.
The driver builds P, H and F separately using the compile-time selector,
runs timing first and verifies in temporary directories. Use a fresh
output directory. The patch is archived for reproduction after a squash.

```sh
set -e
cargo build --locked --offline --release --features rayon -p wmedia_bench --bin wmedia_bench
mkdir -p target/gte5-bin
cp target/release/wmedia_bench target/gte5-bin/control
patch=crates/wmedia_bench/results/gte/pruning/trial.patch
git apply "$patch"
trap 'git apply -R "$patch"' EXIT
uv run --no-sync python crates/wmedia_bench/tools/pruning.py --collect target/gte5-repeat
```
