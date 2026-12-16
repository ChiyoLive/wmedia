# GTE-6 joint Live decisions

See the [matched replays](replay.md) for the R3 cases, the two-picture
bound and the separate preview experiment. The [research plan](../../../../wmedia_h264_enc/RESEARCH.md#gte-6-joint-decisions-across-pictures)
was fixed at `a217e70`. The preview extension at `60cd3ac` followed
inspection of two works. This development screen cannot establish product
acceptance against x264. Validation and test remain sealed.

## Live experiment

C is the unchanged Live encoder at `d207efe`. Use the four locked GTE
development sources, native frame rates, 1080p, ABR with one second of
VBV, four workers, four slices and `aq-tree-b-rdo-angles`. Leave the
existing MB-tree and one-B scheduling policy active. No extra lookahead.
Compare all eight combinations of the following switches.

| Switch | Variable | Change |
|---|---|---|
| Q | `WMEDIA_BENCH_B_QP=6,6,0` | Reduce both disposable B offsets from +9 to +6 |
| S | `WMEDIA_BENCH_STRUCTURAL_RDO=16` | Use the existing full contrast normalization of reconstructed luma AC error |
| D | `WMEDIA_BENCH_B_DIRECTION_RDO=1` | Recheck the three whole-block directions with reconstructed YUV and CABAC fractional bits |

Only D requires the experimental build. All D settings use the same
binary. C, Q, S and QS use the frozen control binary. D against C
therefore includes the overhead of the expanded decision loop even on
pictures where a candidate wins immediately.

[Quality records](quality.csv) include the number of B pictures, their
bits and mean slice QP. In this one-B arrangement only the disposable
B has PTS less than the zero-based decode index. Each successful point
passes packet length, timestamp, queue depth, drain and VBV checks.
Compare independent FFmpeg decoding with the encoder reconstruction
in display order. Reuse a verification and its metrics only for identical
stream and reconstruction SHA-256 on the same locked source. At 8 Mbps
C also matches the [original stream and reconstruction](../live/runs.csv).

[Curves](curves.csv) use actual Annex B rates, SSIM in dB and the same
Rust PCHIP integration as the track protocol. Negative BD-rate is better.
Each trial is compared to C. The `effect_*` columns give the isolated
one-switch differences and the remaining interactions in percentage
points. For example, QS subtracts the Q and S changes from the combined
change. QSD subtracts the three two-switch changes and adds the three
single-switch changes. The integration intervals can differ, so these
are descriptive contrasts. Invalid or incomplete curves stay blank.
The EXVS diagnostic grid was added after the original failure and never
enters the [decision](decision.csv).

[Timing](timing.csv) uses fresh processes without reconstruction I/O or
metrics. At 8 Mbps rotate the eight arms by two positions per work and
then reverse the order. Check each timed stream against the corresponding
quality hash. [Speed](speed.csv) gives raw medians and medians of the
within-round trial/control ratios. Use the equal-work mean wall FPS
ratio for the screen. Two rounds are exploratory. Unpaced p95 and p99
include time in the lookahead queue. CPU seconds per video second and
peak process RSS are reported separately. Energy was not measured.

## Reproduction

Apple M1, Rust 1.98.1, Rayon, FFmpeg 7.1.1 with libvmaf. The initial
replays and D build used `77000dc`. The first preview used `3816b51`
and the edge and texture repeat used `09f9b1a`. The [trial patch](trial.patch)
keeps the complete experiment reproducible after a squash. It includes
test-only access to the encoder. Audit the archived results without
media or network access from the repository root with cached dependencies.

```sh
T=crates/wmedia_bench/tools
cargo build --locked --offline --release --features rayon -p wmedia_bench --example track_bd
uv run --no-sync python "$T/joint.py"
uv run --no-sync python "$T/joint_estimate.py"
uv run --no-sync python "$T/joint_live.py"
```

For a new run use a clean checkout at the results commit, the same four
prepared clips and a fresh output directory. Unset all `WMEDIA_BENCH_*`
variables. Build the control before applying the patch. Run timing on
an idle machine. Quality collection in this archive used two batches
with overlap, followed by separate timings. The script runs sequentially.

```sh
set -e
T=crates/wmedia_bench/tools
D=target/gte6-repeat
mkdir -p target/gte6
cargo build --locked --offline --release --features rayon -p wmedia_bench --bin wmedia_bench
cp target/release/wmedia_bench target/gte6/control
patch=crates/wmedia_bench/results/gte/joint/trial.patch
git apply "$patch"
trap 'git apply -R "$patch"' EXIT
cargo build --locked --offline --release --features rayon -p wmedia_bench --bin wmedia_bench --example track_bd
uv run --no-sync python "$T/joint.py" --collect "$D"
uv run --no-sync python "$T/joint_estimate.py" --collect "$D"
uv run --no-sync python "$T/joint_live.py" --collect "$D"
```
