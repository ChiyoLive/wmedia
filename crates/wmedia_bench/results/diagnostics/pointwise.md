# ZeroLatency comparisons on five previously unresolved windows

[Protocol](../tracks_protocol.md#quality-decisions) · [All measured matches and speed ratios](pointwise.csv) · [Original M1 baseline](gop.md)

All five windows pass by direct measurement under both worker schedules. All three BD-rates remain undefined on each window. The new decision comes from comparing actual outputs. The encoder settings and all three quality metrics at the original targets are unchanged.

## Five fresh comparisons per schedule

The table shows the largest actual wmedia bitrate as a percentage of its matched control (limit 110%) and the lowest speed as a percentage of OpenH264 at the **same target** across first runs and repeats (floor 90%). Both schedules cover all 22 control targets. Every matched wmedia output equals or exceeds its control on PSNR, SSIM and VMAF simultaneously.

| Window | Matched per schedule | Max rate 4×4 | Max rate 8×8 | Min speed 4×4 | Min speed 8×8 |
|---|---:|---:|---:|---:|---:|
| Mini Metro | 5/5 | 89.09% | 91.01% | 199.78% | 173.78% |
| Not Broken | 4/4 | 70.37% | 71.09% | 134.57% | 149.31% |
| Omuomu | 4/4 | 93.60% | 98.85% | 140.96% | 135.03% |
| Probably Stolen | 5/5 | 83.67% | 85.46% | 174.51% | 204.50% |
| Omuomu long | 4/4 | 94.46% | 98.29% | 129.73% | 123.64% |

* Not Broken and both Omuomu windows have duplicate OpenH264 streams at the top two targets. The original four wmedia measurements cover every target, including both copies.
* Mini Metro and Probably Stolen have reversals on the original control curves. Extending both sides from 8 to 16 Mbps and from 16 to 32 Mbps respectively covers the highest quality points. In both cases the added OpenH264 output repeats the previous top stream byte for byte.
* The targets can differ substantially from measured rates. For Mini Metro, the 4×4 output at the 16 Mbps target used 1,261.52 kbps and reached VMAF 96.971. OpenH264 at the same target used 1,445.024 kbps and reached 96.666. Pointwise coverage measures coding efficiency. It does not establish target tracking or equal quality at every identical nominal setting.

The CSV identifies the lowest-rate qualifying candidate target per reference target. Its speed columns compare both encoders at the reference target. Blank repeat fields indicate that the first result required no repeat. The speed check includes all candidate targets, even when no match selected their output.

## Coverage after replacing only these five decisions

All other rows retain their [original measurements](gop.csv). The totals below combine the existing baseline with this targeted rerun. Keep the two sets separate because they share source works. Counts in the two pass columns require quality, speed and immediate output together.

| Windows | Schedule | BD-rate passes | Pointwise passes | Joint | Unresolved |
|---|---|---:|---:|---:|---:|
| Original | 4×4 | 27 | 4 | 31/35 | 0 |
| Original | 8×8 | 28 | 4 | 32/35 | 0 |
| Continuous | 4×4 | 6 | 1 | 7/7 | 0 |
| Continuous | 8×8 | 6 | 1 | 7/7 | 0 |

On the original windows, Manifold Garden still exceeds the PSNR and SSIM limits. Ducks exceeds the VMAF limit. Shields misses throughput on both schedules. Ananta and Ducks also miss throughput at 4×4. Neither schedule has reached full acceptance.

## Reproduction

Use the [M1 setup and automatic OpenH264 2.7.0 control](gop.md#scope-and-reproduction), encoder revision `81755de`, the mac-dev3 preset and ZeroLatency only. The release benchmark SHA-256 was `2187be29fe35710e3e32938b55faff7cdb2683674f880af2bad4e62072d2b6a4`. The OpenH264 adapter and BD-rate helper hashes match the original baseline. Use the main manifest for `mini-metro`, `not-broken`, `omuomu`, `probably-stolen` and the continuous manifest for `omuomu-long`. All five are locked development clips. Validation and final test inputs stayed closed.

Run the four nominal targets again, with both schedules sharing deterministic reference observations. Verify the frame count, periodic IDRs, immediate output, one-second wmedia budget and reconstruction against FFmpeg. The original actual rates and all quality measurements matched the archived values on both sides. The control hashes also matched. Running `tracks.py zero quality --extend-from` on those nominal tables independently reproduced the selected extensions, stream hashes and measurements.

Apply [guarded timing](../tracks_protocol.md#timing-isolation) using the full extended tables. Across schedules, 44 first groups and 10 independent repeats yielded 324 accepted processes. Three groups were discarded for background load. Maximum accepted preflight, group and individual background usage was 0.7978, 0.8512 and 1.4247 cores. All timed hashes matched the verified streams.
