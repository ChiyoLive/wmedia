# GTE-6.1 Live scheduling and VBV recovery

> **Archived experiment.** Run these commands against `da554b1` with its research tools. See the [archive notes](../README.md).

Keep the default grouping policy. Offer low-credit P_Skip recovery as an
explicit option. These are separate experiments on the four locked GTE
development works, using Apple M1, 1080p at source cadence and the
[predeclared protocol](../../../../wmedia_h264_enc/RESEARCH.md#gte-61-live-reference-topology-and-vbv).
The [R6 control](../joint/quality.csv) at `1d7e69f` is the reference. Validation
and test remain sealed. These observations cannot establish x264 acceptance.

## Two-picture choice

Each [R3 anchor](../live/manifest.csv) fixes the prefix through picture t at
8 Mbps. Encode t+1 and t+2 as PP or BP in display order. BP codes the
future P first. Keep the anchor QP throughout, then repeat BP with the B
at min(51, QP+9). Match the unmodified BP bits and errors to [R6](../joint/groups.csv).
Decode the 96 branches independently with FFmpeg and check 3,093 pictures
including repeated prefixes. [Runs](runs.csv) contain the input, control and
decoded hashes. [Pairs](pairs.csv) contain actual packet bits and visible YUV
squared errors. Each cost sums both errors and both bit counts multiplied
by the common anchor price divided by 256. No later descendants enter this cost.

The preview compares three 32×18 luma grids from source pictures.
Let L and R be adjacent SADs, A the endpoint SAD and M the middle SAD
against the rounded endpoint average. Choose BP when both adjacent integer
mean changes are positive and floor(11A/10) + floor(min(L,R,M)/3) < L+R.
This uses the existing group weights. Offline choices have no rate or
boundary gates. [Regret](pair_scores.csv) averages the excess over the cheaper
of the two branches for each window, in the same fixed-price units.

| B QP | BP wins | Always PP | Always BP | Preview |
| --- | ---: | ---: | ---: | ---: |
| Anchor | 7/32 | 1,020,137 | 30,511,523 | 3,353,768 |
| Capped +9 | 13/32 | 2,357,414 | 26,397,469 | 4,870,805 |

The preview picked all eight shaka-driving windows and no others. All
eight lost at both offsets. It missed six ananta wins at equal QP and all
eight at +9. A lower estimated bridge cost gave a poor ranking here.
These constructed prefixes provide no estimate of the frequency of wins
under a free-running controller.

## Natural Live schedule

The ordinary one-B Live path tests each adjacent integer mean change
against a strict floor of 8 (adaptive 1). The trial substitutes the preview
above. Both retain controller QP at or below 32 (adaptive 40), at least half
the buffer, and ordinary access, cut, flash, drain and rate-change boundaries.
Only new heads count. A queued B consumes a packet without another decision.

| Control at 8 Mbps | Heads | Boundary | QP only | Motion only | Both | B pictures |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| exvs | 120 | 4 | 2 | 24 | 90 | 0 |
| ananta | 120 | 4 | 0 | 43 | 73 | 0 |
| ohka-art | 600 | 20 | 0 | 580 | 0 | 0 |
| shaka-driving | 571 | 20 | 27 | 3 | 492 | 29 |

Credit blocked no head at 8 Mbps. [All rates](gates.csv) show both
overlapping and exclusive counts after boundaries. Compressed CSV traces
retain head scores, attempts and packet sizes in decode order. The audit
reconstructs the schedule and integer credit with fractional refills.

Only three successful hashes changed. EXVS at 16 Mbps went from one B
to zero. Shaka-driving went from 29 to 37 at 8 Mbps and 48 to 290 at
16 Mbps. At the latter point bitrate fell from 15,855 to 15,567 kbps,
with losses of 0.856 dB PSNR, 0.002964 SSIM and 1.356 VMAF.
[Quality](quality.csv) reuses verified metrics only for identical streams.
[BD-rate](curves.csv) on shaka-driving rose 1.217% for PSNR, 1.594% for
SSIM and 0.486% for VMAF. Ananta and ohka-art matched exactly. EXVS
failed at 2 Mbps on both arms and has no curve. No work cleared both
quality gates. [Paired speed](speed.csv) at 8 Mbps averaged 1.041× wall
throughput across works, taking the median of two reversed-order ratios
per work. Even unchanged streams varied, so this short run supports only
the speed screen. The [decision](decision.csv) rules out a larger repeat.

## Independent recovery at EXVS 2 Mbps

After 31 accepted packets, credit was 62,045 bits. Reserving 20 bytes of
framing left 7,735 bytes. At QP 50 and 51 the complete unescaped payloads
were 23,362 and 22,157 bytes. A single additional QP 51 attempt with the
existing low-credit policy brought the payload to 2,993 bytes. The retry
kept the entire failure prefix, including both rejected attempts. Only
accepted packets update credit. The policy stays active until credit
recovers enough to zero the QP 51 tolerance, a bitrate change or reset.
At PTS 60 the next IDR used 27,820 bytes with 269,416 bits available.
All 120 pictures drained with two IDRs and 122 attempts.

| [Opt-in policy](recovery.csv) | kbps | PSNR | SSIM | VMAF |
| --- | ---: | ---: | ---: | ---: |
| Early 25,46,96 | 2819.596 | 23.703644 | 0.683421 | 37.100797 |
| After overflow 25,46,96,retry | 2820.440 | 23.516579 | 0.687978 | 37.300401 |

A full one-second initial bucket permits more than 2 Mbps over this
two-second clip. The audit checks every packet against the available
credit. There is no evidence here of sustained quality at 2 Mbps.
Both policies can conceal motion. The retry remains opt-in, can still
return `BufferExceeded` and does not rescue an oversized IDR. It preserved
all 15 previously successful stream and reconstruction hashes in a separate
full grid with independent FFmpeg decoding. No recovered point enters the
scheduler comparison.

## Reproduction

From the root, rebuild the PCHIP tool and audit the archive without media.

```sh
cargo build --locked --offline --release --features rayon -p wmedia_bench --example track_bd
uv run --no-sync python crates/wmedia_bench/tools/topology.py --audit
```

For new observations use a clean checkout of this revision on macOS with the
four [locked clips](../live/README.md), FFmpeg and libvmaf available.
Leave all `WMEDIA_BENCH_*` and `WMEDIA_GTE61_*` variables unset. Compile
the patch locally only. The trace and path switches are build-time flags.
The archived grid and timings predate the opt-in API. The commands below
use the same encoder decisions with that API disabled for both scheduler
arms. The audit requires exact control hashes. Timings will vary.

```sh
(
set -e
W=target/gte61
P=crates/wmedia_bench/results/gte/topology/trial.patch
mkdir -p "$W"
build_bench() {
    cargo build --locked --offline --release --features rayon -p wmedia_bench --bin wmedia_bench
    cp target/release/wmedia_bench "$W/$1"
}
build_bench control
cp "$W/control" "$W/recovery"
cargo build --locked --offline --release --features rayon -p wmedia_bench --example track_bd
git apply "$P"
trap 'git apply -R "$P"' EXIT
WMEDIA_GTE61_TRACE=1 build_bench trace
WMEDIA_GTE61_TRACE=1 WMEDIA_GTE61_PATH=1 build_bench pathtrace
WMEDIA_GTE61_PATH=1 build_bench path
uv run --no-sync python crates/wmedia_bench/tools/topology.py --collect "$W/new"
uv run --no-sync python crates/wmedia_bench/tools/topology.py --audit "$W/new"
)
```
