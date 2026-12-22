# Live P-picture intra probe

The [Live gates](tracks_protocol.md) are unchanged. On Apple M1, build `ded53ab` used one configuration for both the six [regression inputs](mac_protocol.md) and six [supplemental captures](native_inputs.md). Four workers, GOP 60, 120 frames at 60 Hz and x264 veryfast with the same VBV settings. All comparisons use actual Annex B rates. The inputs remain local.

```sh
export WMEDIA_BENCH_B_PARTITION=8 WMEDIA_BENCH_OVERLAP=1
export WMEDIA_BENCH_VBV_SKIP=25,46,96 WMEDIA_BENCH_SCROLL=256
export WMEDIA_BENCH_INTRA_PROBE=12
B=crates/wmedia_bench
cargo build --locked --release -p wmedia_bench --features rayon --bins --example track_bd
python3 "$B/tools/tracks.py" live quality "$D"/*.yuv --tools aq-tree-b-rdo-angles > quality.csv
python3 "$B/tools/tracks.py" live screen "$D"/*.yuv --tools aq-tree-b-rdo-angles > speed.csv
python3 "$B/tools/report.py" quality.csv speed.csv
```

Use a separate input directory and output files per set. Both sets contain an unrelated game clip with the same geometry. The archived comparisons pin the existing reference curves so repeated x264 ABR runs cannot change the ranking.

## Why test intra sooner

A wider two-dimensional motion search alone gave little benefit on the fast game capture. At an 8 Mbps target a 96-pixel coarse search raised PSNR from 33.68 to 33.91 dB. Lowering the threshold for a full directional intra comparison raised it to 36.60 dB but increased work. A cheaper estimate uses the same SATD scale as the inter decision. Each of the four 8×8 regions competes against its own mean. Add a price for signalling intra. A winning estimate selects a single spatial mode family. Only reconstructed neighbours supply predictions. Never use the new path below QP 12.

## Activation and trade-offs

[Always testing this candidate](intra_probe_unconditional.csv) at a 12-bit price helped the fast game capture but regressed the original game720 VMAF gap from +8.94% to +14.23%. The adaptive policy compares frame change with local spatial detail, measured four pixels horizontally and vertically from the preview positions. Activate at 250% and sustain at 100% while evidence remains in the bounded queue. Forced IDRs separate detection history. These are experimental policy values exposed through `IntraProbe`. Unset `motion.intra_probe` keeps the previous behaviour.

| Supplemental content | Policy | PSNR BD-rate % | SSIM BD-rate % | VMAF BD-rate % |
|---|---|---:|---:|---:|
| Fast game | Off | +66.12 | +113.22 | +41.68 |
| Fast game | Always, 24 bits | +18.48 | +32.66 | +10.56 |
| Fast game | Always, 12 bits | +10.66 | +22.05 | +7.93 |
| Fast game | Adaptive, 12 bits | +10.66 | +22.05 | +7.93 |
| Fast stream | Off | +25.56 | +78.66 | +25.31 |
| Fast stream | Always, 24 bits | +6.12 | +31.24 | +7.88 |
| Fast stream | Always, 12 bits | +4.62 | +26.47 | +6.56 |
| Fast stream | Adaptive, 12 bits | +11.39 | +44.81 | +11.94 |

The stream has 54 near-still transitions out of 119. Those transitions cannot sustain the adaptive probe by themselves. Both high-motion curves still fail the +10% per-metric requirement. A short segment can spend part of the initial VBV credit. At the 2 Mbps target, actual rates were 2.807 and 2.840 Mbps respectively. These are burst measurements.

## Regressions

All 24 regression streams reproduced the [scroll quality sweep](scroll_quality.csv) byte for byte. The other four supplemental streams also matched their verified pre-probe outputs at every point. The eight changed points passed independent reconstruction checks. The complete 48-point replay checked the Live packet budget and matched all verified stream hashes. The experimental controls remain off by default.

## Process timings

The [regression timings](intra_probe_screen.csv) and [joined results](intra_probe_summary.csv) use the [verified regression points](scroll_quality.csv). Paired process timing includes startup and drain. The supplemental rows below use anonymous labels. Only the desktop excerpt ran three pairs at every rate. All other rows show three pairs at the third bitrate only.

| Supplemental input | Target Mbps | Actual Mbps | fps | x264 fps | Relative % | SSIM BD-rate % |
|---|---:|---:|---:|---:|---:|---:|
| Desktop | 2 | 1.776 | 270.6 | 248.9 | 108.7 | -21.56 |
| Desktop | 4 | 2.447 | 268.4 | 247.6 | 108.4 | -21.56 |
| Desktop | 8 | 3.389 | 231.2 | 227.7 | 101.5 | -21.56 |
| Desktop | 16 | 4.801 | 203.0 | 203.0 | 100.0 | -21.56 |
| Fast game | 8 | 7.785 | 64.3 | 67.9 | 94.6 | +22.05 |
| Portrait | 8 | 2.582 | 204.9 | 160.8 | 127.4 | -25.94 |
| Fast stream | 8 | 7.642 | 85.5 | 89.7 | 95.3 | +44.81 |
| Slow stream | 8 | 6.549 | 118.6 | 114.2 | 103.8 | +21.81 |
| Avatar | 8 | 5.680 | 143.7 | 150.5 | 95.5 | +11.19 |

Timing is sensitive to load. The earlier [scroll study](scroll_review.md) used the same desktop bitstreams with only scroll enabled. Before enabling the new policies by default, repeat all ladder timings, check longer captures for budget recovery and address the remaining quality gaps. Replaying 120 previous encodes with both new controls off reproduced their stream hashes and packet accounting across ZeroLatency, Live and Recording.

Earlier independent 8 Mbps pairs with the same adaptive configuration measured 95.5% of x264 on the fast game and 99.0% on the fast stream. The table retains the later full-set run, including slower measurements. Neither set of midpoint timings establishes a full speed pass.
