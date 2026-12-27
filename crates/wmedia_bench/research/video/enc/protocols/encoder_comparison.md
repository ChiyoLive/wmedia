# Four software H.264 encoders

[Encoder overview](../../../../../wmedia_h264_enc/README.md#choosing-a-software-encoder) · [Study driver](../../../../tools/video/enc/study.py) · [Report](../../../../tools/video/enc/study_report.py) · [Public inputs](../../../../datasets/README.md#public-encoder-comparison)

How much throughput, bitrate, CPU time, memory and buffering does each encoder need? The answers depend on the task. One worker isolates serial work, one session shows the parallelism an application can use, and concurrent sessions measure the capacity of one host. A separate preset sweep shows how much a different speed setting changes the answer.

These measurements complement [product acceptance](tracks_protocol.md). The four product references, per-clip thresholds, rate extensions, reconstruction checks and repeat policy are unchanged. This study never issues a pass or tunes an encoder. It uses a separate `comparison` split. The six-clip development pilot, validation inputs and sealed final tests contribute no rows.

## Results

[Per-clip CSV](encoder_comparison.csv) · [One session](#one-session) · [Rate control](#rate-control) · [Quality](#bitrate-at-equal-quality) · [Matched exports](#exports-near-vmaf-90) · [One worker](#one-worker) · [Concurrent streams](#concurrent-streams) · [Presets](#preset-choice) · [Longer clips](#longer-clips) · [Apple M1](#apple-m1-supplement) · [Exceptions](#exceptions)

We ran the comparison on 26–27 December 2026 with the wmedia encoder frozen at `766ce6b1`, x264 r3222, OpenH264 2.7.0 and rusty_h264 1.0.0. The main comparison uses 28 works from seven content groups. Each encoder gets the same eight virtual CPUs for one session. Different APIs use different amounts of that budget. For a serial comparison, start with [one worker](#one-worker). For export decisions, use [the runs at similar measured quality](#exports-near-vmaf-90). A fixed CRF and the same numeric QP can give very different pictures.

Throughout this study the reference is **x264 veryfast** for streaming, with zerolatency for both immediate-output tasks, and **x264 medium** for export. The OpenH264 and rusty_h264 rows in Live use their immediate-output paths. In Recording, rusty_h264 Fast allows adaptive B pictures. The row marked **GOP** uses its parallel batch path with B pictures disabled. See the [full settings](#design).

![Speed at the selected setting, VMAF BD-rate and valid clip count for each encoder on both Linux hosts](encoder_tradeoffs.svg)

The two columns answer separate questions. The speed bar shows what happened at the requested setting. The BD-rate uses the actual output rates across all four settings. For example, on EPYC wmedia ZeroLatency High used 32.2% fewer bits at equal VMAF across 24 usable curves. Yet at the timed request its paired VMAF score was 0.74 points below x264 across 28 works. The [rate control results](#rate-control) explain how these observations can coexist.

### One session

The timed settings are 4 Mbit/s at 720p, 8 Mbit/s at 1080p and CRF or base QP 27 for Recording. Absolute values are medians over clips. Paired speed is the median of each clip's fps divided by x264's fps on that clip. Dividing two column medians can give a different answer. A count beside fps marks incomplete coverage. MiB comes from the separate [peak memory measurement](#how-to-read-a-measurement).

For immediate output, **on time** counts clips that met the native frame rate in all throughput trials and had at most 1% late packets in every paced trial. P99 is the median across clips of their individual P99 measurements. The clock starts at the scheduled input time, so a slow encoder can accumulate seconds of delay.

<details>
<summary>Throughput, CPU use, peak memory and packet timing on both hosts</summary>

#### EPYC 7B13

| Task | Encoder | fps | Paired speed | CPU ms/frame | Cores | MiB | P99 ms | On time |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Zero Baseline | wmedia | 320.0 | 1.39× | 15.8 | 4.85 | 25 | 12.0 | 28/28 |
| Zero Baseline | x264 | 204.0 | 1.00× | 21.9 | 4.46 | 61 | 9.7 | 28/28 |
| Zero Baseline | OpenH264 | 272.5 | 1.23× | 8.4 | 2.42 | 66 | 12.6 | 27/28 |
| Zero Baseline | rusty_h264 | 27.6 | 0.14× | 36.2 | 1.00 | 25 | 227.7 | 7/28 |
| Zero High | wmedia | 186.4 | 1.03× | 33.0 | 5.89 | 25 | 18.1 | 25/28 |
| Zero High | x264 | 183.1 | 1.00× | 24.6 | 4.42 | 63 | 12.7 | 28/28 |
| Zero High | OpenH264 | 244.0 | 1.37× | 9.7 | 2.47 | 66 | 14.7 | 27/28 |
| Zero High | rusty_h264 | 22.5 | 0.14× | 44.5 | 1.00 | 50 | 2,563.1 | 7/28 |
| Live | wmedia | 201.3 | 0.99× | 33.3 | 6.55 | 138 | 410.1 | — |
| Live | x264 | 203.6 | 1.00× | 29.7 | 6.10 | 404 | 903.5 | — |
| Live | OpenH264 | 243.9 | 1.32× | 9.6 | 2.45 | 66 | 14.3 | — |
| Live | rusty_h264 | 22.5 | 0.13× | 44.5 | 1.00 | 50 | 2,536.0 | — |
| Recording | wmedia | 144.9 | 1.08× | 48.7 | 6.94 | 284 | — | — |
| Recording | x264 | 111.1 | 1.00× | 57.6 | 6.32 | 611 | — | — |
| Recording | OpenH264 | 343.6 | 2.91× | 7.4 | 2.57 | 66 | — | — |
| Recording | rusty_h264 | 72.9 (26) | 0.63× | 13.7 | 1.00 | 883 | — | — |
| Recording | rusty_h264 GOP | 148.1 | 1.18× | 15.5 | 2.10 | 1,127 | — | — |

#### Axion

| Task | Encoder | fps | Paired speed | CPU ms/frame | Cores | MiB | P99 ms | On time |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Zero Baseline | wmedia | 671.6 | 2.45× | 7.2 | 4.46 | 23 | 5.6 | 28/28 |
| Zero Baseline | x264 | 239.4 | 1.00× | 15.0 | 3.64 | 41 | 8.6 | 28/28 |
| Zero Baseline | OpenH264 | 339.8 | 1.29× | 7.8 | 2.65 | 65 | 9.2 | 28/28 |
| Zero Baseline | rusty_h264 | 33.4 | 0.15× | 30.0 | 1.00 | 24 | 46.0 | 10/28 |
| Zero High | wmedia | 403.4 | 1.84× | 14.6 | 5.52 | 24 | 8.2 | 28/28 |
| Zero High | x264 | 214.4 | 1.00× | 16.9 | 3.68 | 42 | 11.4 | 28/28 |
| Zero High | OpenH264 | 305.7 | 1.33× | 8.7 | 2.64 | 65 | 10.1 | 28/28 |
| Zero High | rusty_h264 | 24.3 | 0.11× | 41.2 | 1.00 | 49 | 2,223.5 | 6/28 |
| Live | wmedia | 417.3 | 1.56× | 15.0 | 6.23 | 137 | 406.3 | — |
| Live | x264 | 278.7 | 1.00× | 20.1 | 5.67 | 356 | 902.5 | — |
| Live | OpenH264 | 304.7 | 1.13× | 8.7 | 2.65 | 65 | 10.2 | — |
| Live | rusty_h264 | 24.3 | 0.10× | 41.2 | 1.00 | 49 | 2,228.0 | — |
| Recording | wmedia | 321.8 | 1.72× | 21.6 | 6.59 | 283 | — | — |
| Recording | x264 | 148.3 | 1.00× | 40.8 | 5.95 | 562 | — | — |
| Recording | OpenH264 | 423.7 | 2.53× | 6.6 | 2.81 | 65 | — | — |
| Recording | rusty_h264 | 50.6 (26) | 0.34× | 19.8 | 1.00 | 882 | — | — |
| Recording | rusty_h264 GOP | 138.6 | 0.72× | 18.7 | 2.19 | 1,124 | — | — |

</details>

On EPYC, wmedia and x264 were within 1% of each other's throughput on `epitome` in ZeroLatency High. The worst paced trial missed 3.8% of deadlines for wmedia and 0.2% for x264. The respective VMAF scores were 89.2 and 82.7 at 7.47 and 7.94 Mbit/s. This matters for a call where both picture quality and punctual delivery count.

On Axion, wmedia, OpenH264 and x264 each met the immediate-output deadlines on every clip in both profiles. In High, OpenH264 used the least CPU time per frame on both hosts. The highest median throughput came from OpenH264 on EPYC and wmedia on Axion. CPU generation, physical cores, SMT and instruction sets all differ between the hosts.

For Live, the measured maximum delay was 12 subsequent inputs for wmedia and 28 for the x264 CLI on every clip on both machines. Both used ten frames of lookahead. Packet reordering and buffering contribute to the difference between configured lookahead and observed output delay.

**1080p60 broadcast.** Only two works, `epitome` and `warhammer-iii`, have this format. In the Live test, wmedia, x264 and OpenH264 sustained 60 fps in all three unpaced trials on both hosts. On EPYC their respective P99 packet delays on `epitome` were 210, 453 and 14 ms. OpenH264 used immediate output and scored 81.8 VMAF, compared with 88.1 for wmedia and 85.5 for x264. The immediate rusty_h264 path managed 20.3 fps and accumulated over 20 seconds of P99 delay. These ten-second excerpts cannot predict sustained performance during a long broadcast.

The middle 50% spans the inclusive first to third quartiles of paired speeds. **Over 1×** counts works encoded faster than x264 at the timing point.

<details>
<summary>How much paired speed varies across works</summary>

| Task | Encoder | EPYC 7B13 speed | Middle 50% | Over 1× | Axion speed | Middle 50% | Over 1× |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Zero Baseline | wmedia | 1.39× | 1.21–1.73× | 27/28 | 2.45× | 2.09–3.12× | 28/28 |
| Zero Baseline | OpenH264 | 1.23× | 1.15–1.38× | 27/28 | 1.29× | 1.08–1.47× | 25/28 |
| Zero Baseline | rusty_h264 | 0.14× | 0.13–0.17× | 0/28 | 0.15× | 0.13–0.16× | 0/28 |
| Zero High | wmedia | 1.03× | 0.95–1.11× | 17/28 | 1.84× | 1.68–1.92× | 28/28 |
| Zero High | OpenH264 | 1.37× | 1.28–1.45× | 26/28 | 1.33× | 1.18–1.50× | 26/28 |
| Zero High | rusty_h264 | 0.14× | 0.12–0.15× | 0/28 | 0.11× | 0.10–0.12× | 0/28 |
| Live High | wmedia | 0.99× | 0.90–1.17× | 12/28 | 1.56× | 1.31–1.84× | 28/28 |
| Live High | OpenH264 | 1.32× | 1.11–1.40× | 24/28 | 1.13× | 1.05–1.22× | 23/28 |
| Live High | rusty_h264 | 0.13× | 0.10–0.15× | 0/28 | 0.10× | 0.08–0.10× | 0/28 |
| Recording High | wmedia | 1.08× | 0.91–1.18× | 16/28 | 1.72× | 1.53–1.92× | 28/28 |
| Recording High | OpenH264 | 2.91× | 2.56–3.13× | 28/28 | 2.53× | 2.43–2.71× | 28/28 |
| Recording High | rusty_h264 | 0.63× | 0.59–0.70× | 0/26 | 0.34× | 0.29–0.40× | 0/26 |
| Recording High | rusty_h264 GOP | 1.18× | 1.04–1.32× | 21/28 | 0.72× | 0.62–0.85× | 4/28 |

</details>

### Rate control

**Rate** is the median of actual bitrate as a percentage of the request at the timed setting. VMAF is measured at that same setting. **Over budget** counts settings that exhausted a common one-second bit budget across all four rungs. A stream can meet its average target and still exceed this budget during a burst. The OpenH264 and rusty_h264 streaming configurations are identical in High and Live. The table reports each task separately.

| Task | Encoder | EPYC 7B13 rate | VMAF | Over budget | Axion rate | VMAF | Over budget |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Zero Baseline | wmedia | 47% | 95.1 | 0/112 | 47% | 95.1 | 0/112 |
| Zero Baseline | x264 | 100% | 96.8 | 0/112 | 100% | 96.7 | 0/112 |
| Zero Baseline | OpenH264 | 77% | 94.9 | 12/112 | 77% | 94.9 | 12/112 |
| Zero Baseline | rusty_h264 | 100% | 96.2 | 20/112 | 100% | 96.2 | 20/112 |
| Zero High | wmedia | 41% | 96.0 | 0/112 | 41% | 96.0 | 0/112 |
| Zero High | x264 | 99% | 97.1 | 0/112 | 99% | 97.1 | 0/112 |
| Zero High | OpenH264 | 75% | 95.8 | 11/112 | 75% | 95.8 | 11/112 |
| Zero High | rusty_h264 | 100% | 96.8 | 15/112 | 100% | 96.8 | 15/112 |
| Live | wmedia | 39% | 96.3 | 0/112 | 39% | 96.3 | 0/112 |
| Live | x264 | 92% | 96.9 | 0/112 | 92% | 96.8 | 0/112 |
| Live | OpenH264 | 75% | 95.8 | 11/112 | 75% | 95.8 | 11/112 |
| Live | rusty_h264 | 100% | 96.8 | 15/112 | 100% | 96.8 | 15/112 |

The same request can lead to very different work. On EPYC, `mint-terminal` at 8 Mbit/s in ZeroLatency High produced 0.43 Mbit/s at VMAF 96.4 with wmedia and 1.62 Mbit/s at 97.3 with x264. Undershoot alone tells us neither the size of a quality improvement nor the speed at a matched output rate.

At the timed request, wmedia used a median 47%, 41% and 39% of the target for Baseline, High and Live on both hosts. The external budget showed no overdrafts for wmedia or x264 across the 336 streaming points per host. OpenH264 and rusty_h264 exceeded it at some settings, even though each used its own rate control as configured.

**Exploratory comparison near the requested rate.** Requiring both the timed and quality encodes of all four libraries to land within ±10% keeps just eight works for each immediate-output task and five for Live. On EPYC the paired wmedia speeds fall from 1.39×, 1.03× and 0.99× to 1.16×, 1.00× and 0.91×. On Axion the corresponding figures change from 2.45×, 1.84× and 1.56× to 2.07×, 1.75× and 1.40×. These samples contain only game and detailed camera footage. They do not represent the full mix.

Both hosts kept the same works. All three tasks retained `deadcore`, `epitome`, `starfield`, `caltrain` and `sohra`. The two immediate profiles also retained `neighbours`, `pigeon-river` and `madeira`.

<details>
<summary>Speed, actual bitrate and VMAF on the common subset within ±10% of the request</summary>

| Task | Encoder | EPYC 7B13 n | Speed | kbit/s | VMAF | Axion n | Speed | kbit/s | VMAF |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Zero Baseline | wmedia | 8 | 1.16× | 7,782 | 91.9 | 8 | 2.07× | 7,782 | 91.9 |
| Zero Baseline | x264 | 8 | 1.00× | 8,147 | 94.0 | 8 | 1.00× | 8,137 | 93.9 |
| Zero Baseline | OpenH264 | 8 | 1.16× | 7,947 | 90.7 | 8 | 1.08× | 7,947 | 90.7 |
| Zero Baseline | rusty_h264 | 8 | 0.19× | 8,020 | 90.5 | 8 | 0.18× | 8,020 | 90.5 |
| Zero High | wmedia | 8 | 1.00× | 7,668 | 95.5 | 8 | 1.75× | 7,668 | 95.5 |
| Zero High | x264 | 8 | 1.00× | 8,140 | 95.0 | 8 | 1.00× | 8,137 | 95.0 |
| Zero High | OpenH264 | 8 | 1.35× | 7,875 | 92.2 | 8 | 1.18× | 7,875 | 92.2 |
| Zero High | rusty_h264 | 8 | 0.18× | 8,016 | 93.7 | 8 | 0.13× | 8,016 | 93.7 |
| Live High | wmedia | 5 | 0.91× | 7,436 | 96.5 | 5 | 1.40× | 7,436 | 96.5 |
| Live High | x264 | 5 | 1.00× | 8,014 | 95.7 | 5 | 1.00× | 8,010 | 95.6 |
| Live High | OpenH264 | 5 | 1.41× | 7,974 | 95.5 | 5 | 1.10× | 7,974 | 95.5 |
| Live High | rusty_h264 | 5 | 0.19× | 8,016 | 93.9 | 5 | 0.13× | 8,016 | 93.9 |

</details>

### Bitrate at equal quality

Each entry gives median BD-rate and the number of usable comparisons out of 28. Negative values mean fewer bits for equal measured quality over the shared interval. **VMAF overlap** is the median percentage of the reference quality range covered by a valid pair. The percentage is a bitrate difference, never a change in the VMAF score.

<details>
<summary>PSNR, SSIM and VMAF BD-rate by task and processor</summary>

**EPYC 7B13**

| Task | Encoder | PSNR BD-rate | SSIM BD-rate | VMAF BD-rate | VMAF overlap |
| --- | --- | ---: | ---: | ---: | ---: |
| Zero Baseline | wmedia | -9.0% (24) | +5.9% (24) | -13.8% (24) | 88% |
| Zero Baseline | OpenH264 | +12.0% (22) | +26.0% (22) | +5.6% (22) | 83% |
| Zero Baseline | rusty_h264 | +27.3% (24) | +46.2% (24) | +15.5% (23) | 89% |
| Zero High | wmedia | -22.0% (24) | -10.7% (24) | -32.2% (24) | 77% |
| Zero High | OpenH264 | +16.8% (22) | +35.5% (21) | +10.2% (22) | 82% |
| Zero High | rusty_h264 | +27.2% (24) | +44.5% (23) | +7.2% (23) | 90% |
| Live High | wmedia | -18.6% (28) | -10.4% (28) | -23.6% (28) | 88% |
| Live High | OpenH264 | +45.9% (22) | +68.9% (20) | +20.4% (21) | 87% |
| Live High | rusty_h264 | +54.6% (26) | +79.9% (25) | +34.8% (23) | 92% |
| Recording High | wmedia | -3.8% (28) | +0.2% (28) | -5.7% (28) | 61% |
| Recording High | OpenH264 | +56.4% (28) | +78.9% (28) | +64.8% (28) | 89% |
| Recording High | rusty_h264 | +49.2% (26) | +60.6% (26) | +35.2% (26) | 94% |
| Recording High | rusty_h264 GOP | +46.8% (28) | +64.1% (28) | +45.4% (28) | 94% |

**Axion**

| Task | Encoder | PSNR BD-rate | SSIM BD-rate | VMAF BD-rate | VMAF overlap |
| --- | --- | ---: | ---: | ---: | ---: |
| Zero Baseline | wmedia | -9.0% (24) | +5.3% (24) | -14.6% (24) | 88% |
| Zero Baseline | OpenH264 | +11.8% (22) | +24.8% (22) | +4.7% (22) | 83% |
| Zero Baseline | rusty_h264 | +26.0% (24) | +44.7% (24) | +14.3% (23) | 88% |
| Zero High | wmedia | -22.7% (24) | -11.3% (24) | -32.7% (24) | 77% |
| Zero High | OpenH264 | +15.8% (22) | +34.0% (21) | +9.0% (22) | 82% |
| Zero High | rusty_h264 | +25.9% (24) | +43.0% (23) | +6.4% (23) | 89% |
| Live High | wmedia | -19.7% (28) | -11.2% (28) | -24.9% (28) | 87% |
| Live High | OpenH264 | +44.6% (22) | +66.2% (20) | +19.5% (21) | 87% |
| Live High | rusty_h264 | +52.5% (26) | +76.9% (25) | +32.8% (23) | 92% |
| Recording High | wmedia | -3.4% (28) | +0.2% (28) | -5.4% (28) | 61% |
| Recording High | OpenH264 | +56.5% (28) | +78.0% (28) | +64.7% (28) | 89% |
| Recording High | rusty_h264 | +49.2% (26) | +60.6% (26) | +34.9% (26) | 94% |
| Recording High | rusty_h264 GOP | +46.8% (28) | +64.0% (28) | +44.6% (28) | 94% |

</details>

The medians hide large differences by work. On EPYC, ZeroLatency High used 23.0% fewer bits than x264 at equal VMAF on `deadcore`, but 12.1% more on `neighbours`. On the latter, wmedia ran at 0.72× x264's speed. A result for a category with only one or two usable comparisons is particularly fragile.

For both immediate profiles on both machines, the x264 VMAF curve was nonmonotonic on `blender-lesson`, `inkscape-drawing`, `mint-terminal` and `hak-cipta`. These four works keep their measured timing and quality scores. They cannot contribute VMAF BD-rate against that reference.

As a sensitivity check, requiring at least half of the x264 VMAF range keeps all 24 wmedia pairs for each immediate profile and all 28 for Live. For Recording it keeps 19 of 28 on each machine and gives −3.9% VMAF BD-rate on both. The full 28 give −5.7% on EPYC and −5.4% on Axion. Recording SSIM BD-rate is +0.2% on both, so the choice of metric matters.

<details>
<summary>VMAF BD-rate by content on EPYC 7B13</summary>

![VMAF BD-rate against x264 by task and content group on EPYC 7B13, including the count of usable comparisons](encoder_content_epyc.svg)

</details>

<details>
<summary>VMAF BD-rate by content on Axion</summary>

![VMAF BD-rate against x264 by task and content group on Axion, including the count of usable comparisons](encoder_content_axion.svg)

</details>

### Exports near VMAF 90

The search runs separately for each work and encoder. Each row reports how many of 28 works reached 89–91 VMAF. Calculate every other column over just the works where all five configurations reached the band. The chart uses speed and bitrate ratios to x264 medium on those same works. Actual scores differ within the band.

On both hosts, 137 of 140 encoder and work pairs qualified. The 25 common works exclude `mint-terminal`, `starfield` and `sohra`. Median VMAF across the five configurations ranged from 89.84 to 90.17. OpenH264 had the highest throughput and used about 66% more bits than x264 medium. The parallel GOP path of rusty_h264 ran at 1.20× x264 on EPYC and 0.73× on Axion. wmedia ran at 1.17× and 1.83× while using about 5% fewer bits.

Peak memory also varies by interface. Across the common works, median peak RSS on EPYC and Axion was 288 and 285 MiB for wmedia, 615 and 562 MiB for x264 and about 65 MiB for OpenH264 on both. The two rusty_h264 batch paths used about 879 and 1,120 MiB respectively. See the [40-second windows](#longer-clips) for the effect of a longer input.

![Speed, bitrate and peak memory on the common set of exports within one VMAF point of 90](encoder_exports.svg)

| Encoder | EPYC 7B13 matches | fps | kbit/s | CPU ms/frame | Axion matches | fps | kbit/s | CPU ms/frame |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| wmedia | 27/28 | 152.9 | 709 | 47.6 | 27/28 | 329.4 | 709 | 20.5 |
| x264 | 28/28 | 117.0 | 831 | 52.4 | 28/28 | 158.2 | 830 | 37.6 |
| OpenH264 | 28/28 | 358.4 | 1,170 | 7.2 | 28/28 | 410.6 | 1,170 | 6.7 |
| rusty_h264 | 26/28 | 71.3 | 1,083 | 14.0 | 26/28 | 48.0 | 1,083 | 20.8 |
| rusty_h264 GOP | 28/28 | 158.3 | 1,089 | 14.8 | 28/28 | 151.6 | 1,089 | 17.6 |

### One worker

This control uses one slice and a restricted I/P tool set on eight works. The wmedia rows use the untuned `modes` configuration. Changing the controller can change the result considerably. On EPYC, wmedia ran at 0.98× rusty_h264 Fast's speed at High QP 34 and 3.97× at the High ABR timing point. On Axion the corresponding speeds were 2.19× and 5.08×. On both machines the paired bitrate ratios were 1.08× at fixed QP and 0.47× at the ABR setting. The ABR speed difference includes the cost of producing different amounts of data.

Both the tool set and the rate controller matter. For example, the restricted wmedia Baseline control used 48.9% more bits at equal VMAF than the restricted x264 control on EPYC at fixed QPs. The product presets allow different tools and use different rate ladders. Comparing these tables cannot isolate the effect of threading.

<details>
<summary>Single-worker throughput and VMAF BD-rate against the restricted x264 control</summary>

| I/P control | Encoder | EPYC 7B13 fps | Paired speed | VMAF BD-rate | Axion fps | Paired speed | VMAF BD-rate |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Baseline QP | wmedia | 212.3 | 0.92× | +48.9% (8) | 298.8 | 1.35× | +47.7% (8) |
| Baseline QP | x264 | 193.2 | 1.00× | ref. | 181.0 | 1.00× | ref. |
| Baseline QP | OpenH264 | 205.4 | 1.05× | +15.9% (8) | 176.1 | 0.97× | +15.1% (8) |
| Baseline QP | rusty_h264 | 184.0 | 1.00× | +25.4% (8) | 159.3 | 0.93× | +24.6% (8) |
| High QP | wmedia | 203.1 | 0.96× | +10.0% (8) | 299.1 | 1.44× | +9.2% (8) |
| High QP | x264 | 179.0 | 1.00× | ref. | 169.7 | 1.00× | ref. |
| High QP | OpenH264 | 199.0 | 1.13× | +13.6% (8) | 173.2 | 1.02× | +12.6% (8) |
| High QP | rusty_h264 | 147.8 | 0.85× | +23.6% (8) | 97.7 | 0.60× | +22.1% (8) |
| Baseline ABR | wmedia | 100.4 | 1.31× | +24.7% (6) | 132.5 | 1.88× | +23.4% (6) |
| Baseline ABR | x264 | 63.0 | 1.00× | ref. | 61.5 | 1.00× | ref. |
| Baseline ABR | OpenH264 | 131.7 | 2.14× | +32.6% (7) | 120.8 | 2.06× | +31.9% (7) |
| Baseline ABR | rusty_h264 | 27.2 | 0.43× | +44.2% (7) | 32.1 | 0.53× | +44.8% (7) |
| High ABR | wmedia | 99.5 | 1.34× | +4.0% (6) | 135.9 | 1.95× | +2.7% (6) |
| High ABR | x264 | 54.2 | 1.00× | ref. | 53.9 | 1.00× | ref. |
| High ABR | OpenH264 | 116.1 | 2.18× | +30.5% (7) | 111.3 | 2.14× | +29.0% (7) |
| High ABR | rusty_h264 | 24.3 | 0.45× | +40.8% (7) | 26.0 | 0.48× | +39.9% (7) |

</details>

### Concurrent streams

Each entry shows the highest number of sessions that met **both** scheduling criteria, followed by the highest that sustained the frame rate in every unpaced trial. We tested 1, 2, 4, 8 and 16 sessions. A zero means no tested count qualified. The two clips differ in content as well as frame rate. Capacity estimates apply only to these two workloads.

| Encoder | EPYC 7B13 30 fps | EPYC 7B13 60 fps | Axion 30 fps | Axion 60 fps |
| --- | ---: | ---: | ---: | ---: |
| wmedia | 1 / 4 | 0 / 2 | 4 / 8 | 2 / 4 |
| x264 | 2 / 4 | 1 / 2 | 4 / 8 | 2 / 4 |
| OpenH264 | 2 / 8 | 1 / 4 | 4 / 8 | 2 / 8 |
| rusty_h264 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

![Aggregate fps for one to sixteen High sessions on two 1080p game clips. Filled points also met the scheduling criteria.](encoder_streams.svg)

On EPYC, four wmedia sessions on `deadcore` achieved about 128 fps in total. The slowest session still ran at 31.3 fps in the worst trial. With clocked input the worst stream missed 96% of its deadlines. One session met both criteria. The shared CPU, simultaneous raw-frame copies and packet observation all affect this test.

On Axion, wmedia, x264 and OpenH264 each sustained four on-time sessions on `deadcore` and two on `epitome`. On the 30 fps clip, rusty_h264 scaled from 16.8 fps in one session to 132.2 fps in aggregate with eight sessions. The slowest of those eight streams managed only 16.5 fps in the worst trial. Running more sessions can help an offline queue even when it cannot meet live deadlines.

### Preset choice

These are fresh runs on seven works with the default configurations in the same trials. The speed reference is x264 veryfast with zerolatency for immediate output and x264 medium for Recording. The count beside each BD-rate is out of seven. The CLI can signal a lower profile than the requested High limit.

On EPYC, moving x264 Recording from medium to veryfast raised paired speed to 2.30× and added 17.8% to VMAF BD-rate. Moving from medium to slow reduced speed to 0.79× and saved 2.7%. Changing rusty_h264's adaptive batch preset from Fast to Quality reduced its median throughput from 73.7 to 46.9 fps. Its VMAF BD-rate against x264 medium fell from +28.3% to +11.1%.

On each machine OpenH264 medium and high complexity produced identical bytes in all 56 pairs in this sweep. This observation applies to these inputs and the selected camera settings. The x264 ultrafast streams signalled Baseline (`profile_idc = 66`) at all 56 settings per machine, even though the command allowed High.

<details>
<summary>Speed and VMAF BD-rate by preset on the seven-work panel</summary>

**ZeroLatency High**

| Encoder | Setting | EPYC 7B13 fps | Paired speed | VMAF BD-rate | Axion fps | Paired speed | VMAF BD-rate |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| wmedia | mac-dev4 | 194.4 | 1.06× | -33.8% (6) | 390.7 | 1.87× | -34.5% (6) |
| x264 | ultrafast | 428.2 | 2.33× | +14.2% (6) | 350.7 | 1.68× | +13.3% (6) |
| x264 | superfast | 261.8 | 1.42× | +3.9% (6) | 284.8 | 1.36× | +3.8% (6) |
| x264 | veryfast | 184.0 | 1.00× | ref. | 209.3 | 1.00× | ref. |
| x264 | faster | 117.0 | 0.66× | -16.3% (6) | 135.0 | 0.68× | -16.3% (6) |
| x264 | fast | 77.5 | 0.46× | -19.2% (6) | 94.1 | 0.48× | -19.1% (6) |
| x264 | medium | 65.3 | 0.37× | -19.6% (6) | 80.8 | 0.39× | -19.6% (6) |
| x264 | slow | 37.7 | 0.22× | -21.1% (6) | 47.8 | 0.24× | -21.4% (6) |
| OpenH264 | low | 342.2 | 1.82× | +12.1% (6) | 349.5 | 1.49× | +11.9% (6) |
| OpenH264 | medium | 290.7 | 1.49× | +8.5% (6) | 309.1 | 1.30× | +7.7% (6) |
| OpenH264 | high | 298.9 | 1.50× | +8.5% (6) | 309.1 | 1.32× | +7.7% (6) |
| rusty_h264 | fast | 20.7 | 0.12× | +1.6% (6) | 21.3 | 0.11× | +1.5% (6) |
| rusty_h264 | balanced | 15.1 | 0.09× | -9.5% (6) | 13.3 | 0.07× | -10.1% (6) |
| rusty_h264 | quality | 14.3 | 0.08× | -15.9% (6) | 11.0 | 0.06× | -16.6% (6) |

**Recording High**

| Encoder | Setting | EPYC 7B13 fps | Paired speed | VMAF BD-rate | Axion fps | Paired speed | VMAF BD-rate |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| wmedia | mac-dev4 | 150.2 | 1.10× | -7.4% (7) | 325.5 | 1.77× | -7.8% (7) |
| x264 | ultrafast | 717.7 | 6.53× | +59.1% (7) | 723.7 | 5.00× | +59.2% (7) |
| x264 | superfast | 356.0 | 3.24× | +34.2% (7) | 471.9 | 3.26× | +34.9% (7) |
| x264 | veryfast | 253.1 | 2.30× | +17.8% (7) | 326.0 | 2.25× | +19.3% (7) |
| x264 | faster | 149.1 | 1.38× | +9.5% (7) | 199.6 | 1.38× | +10.5% (7) |
| x264 | fast | 122.8 | 1.12× | +5.9% (7) | 163.3 | 1.15× | +5.9% (7) |
| x264 | medium | 109.8 | 1.00× | ref. | 144.6 | 1.00× | ref. |
| x264 | slow | 86.2 | 0.79× | -2.7% (7) | 111.4 | 0.77× | -3.2% (7) |
| OpenH264 | low | 462.2 | 4.15× | +61.3% (7) | 488.6 | 2.92× | +61.3% (7) |
| OpenH264 | medium | 440.7 | 3.54× | +53.8% (7) | 438.3 | 2.44× | +53.9% (7) |
| OpenH264 | high | 445.9 | 3.48× | +53.8% (7) | 441.5 | 2.45× | +53.9% (7) |
| rusty_h264 | fast | 73.7 | 0.67× | +28.3% (7) | 52.8 | 0.37× | +27.7% (7) |
| rusty_h264 | balanced | 51.2 | 0.45× | +18.0% (7) | 35.8 | 0.25× | +17.8% (7) |
| rusty_h264 | quality | 46.9 | 0.34× | +11.1% (7) | 23.7 | 0.12× | +10.9% (7) |
| rusty_h264 | Fast GOP | 164.4 | 1.12× | +29.5% (7) | 160.1 | 0.74× | +29.5% (7) |

</details>

### Longer clips

These two 40-second windows are separate from the main set. Memory here uses the timed process peaks. In particular, small values can include launcher memory. Each rusty_h264 batch includes the whole raw input in the process peak.

On `dean-baker-extended`, the adaptive and parallel GOP paths of rusty_h264 produced identical bytes at all four QPs on both machines. Both used more than three effective CPU cores at the timing point. On `wing-it-extended` the adaptive path used one core. Disabling B pictures raised throughput from 39.7 to 117.6 fps on EPYC and 25.4 to 113.0 fps on Axion. Both peak memory readings for the parallel path exceeded 3,600 MiB on this clip. wmedia used about 290 MiB.

| Work | Encoder | EPYC 7B13 fps | Cores | MiB | VMAF BD-rate | Axion fps | Cores | MiB | VMAF BD-rate |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| dean-baker | wmedia | 502.3 | 6.54 | 147 | -21.8% | 1059.4 | 6.12 | 146 | -21.5% |
| dean-baker | x264 | 482.9 | 5.97 | 278 | ref. | 658.1 | 5.91 | 245 | ref. |
| dean-baker | OpenH264 | 1168.4 | 2.11 | 35 | +47.4% | 1485.4 | 2.40 | 34 | +47.2% |
| dean-baker | rusty_h264 | 435.4 | 3.30 | 1,819 | +46.1% | 504.7 | 3.06 | 1,819 | +46.1% |
| dean-baker | rusty_h264 GOP | 483.4 | 3.55 | 1,818 | +46.1% | 597.9 | 3.44 | 1,818 | +46.1% |
| wing-it | wmedia | 87.1 | 7.49 | 290 | -8.2% | 195.7 | 7.37 | 289 | -8.2% |
| wing-it | x264 | 58.7 | 6.63 | 643 | ref. | 81.7 | 6.53 | 593 | ref. |
| wing-it | OpenH264 | 233.6 | 3.20 | 77 | +33.7% | 214.6 | 3.35 | 78 | +33.6% |
| wing-it | rusty_h264 | 39.7 | 1.00 | 3,030 | +35.7% | 25.4 | 1.00 | 3,030 | +35.6% |
| wing-it | rusty_h264 GOP | 117.6 | 4.37 | 3,713 | +31.4% | 113.0 | 4.13 | 3,696 | +31.3% |

### Apple M1 supplement

We also ran the four main tasks on the eight works in the [one-worker panel](#design), using the whole Apple M1 with four performance and four efficiency cores. The native arm64 builds ran on macOS 27.2.1. The x264 log reports NEON and DotProd. The [M1 CSV](encoder_comparison_m1.csv) covers only these eight works. The Linux speed columns below use the same eight works. All ratios are relative to x264 on the respective machine.

All 544 fixed points and 40 export matches passed verification. We discarded 13 disturbed timing groups and retained 64 complete groups under the same load limits. The 128 wmedia streams at fixed settings matched the corresponding Axion SHA-256 hashes. The two platforms differ in scheduling and pipe overhead. Compare paced delays within each host.

<details>
<summary>Eight-work comparison of Apple M1, EPYC and Axion</summary>

| Task | Encoder | M1 fps | M1 speed | EPYC speed | Axion speed | M1 P99 ms | On time | M1 VMAF BD-rate |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Zero Baseline | wmedia | 577.0 | 2.75× | 1.53× | 2.76× | 21.3 | 8/8 | -16.0% (7) |
| Zero Baseline | x264 | 189.0 | 1.00× | 1.00× | 1.00× | 21.7 | 8/8 | ref. |
| Zero Baseline | OpenH264 | 326.8 | 1.65× | 1.26× | 1.28× | 24.2 | 7/8 | -0.1% (7) |
| Zero Baseline | rusty_h264 | 39.6 | 0.20× | 0.15× | 0.14× | 52.0 | 3/8 | +3.8% (7) |
| Zero High | wmedia | 305.4 | 1.57× | 1.07× | 1.91× | 23.1 | 7/8 | -33.8% (7) |
| Zero High | x264 | 177.9 | 1.00× | 1.00× | 1.00× | 22.7 | 8/8 | ref. |
| Zero High | OpenH264 | 299.2 | 1.63× | 1.36× | 1.33× | 25.3 | 7/8 | +5.5% (7) |
| Zero High | rusty_h264 | 25.0 | 0.14× | 0.13× | 0.11× | 366.4 | 1/8 | +3.2% (7) |
| Live High | wmedia | 335.4 | 1.79× | 1.11× | 1.73× | 418.3 | — | -23.6% (8) |
| Live High | x264 | 176.5 | 1.00× | 1.00× | 1.00× | 912.7 | — | ref. |
| Live High | OpenH264 | 298.5 | 1.63× | 1.36× | 1.13× | 25.4 | — | +16.2% (7) |
| Live High | rusty_h264 | 25.0 | 0.14× | 0.13× | 0.09× | 416.9 | — | +24.2% (7) |
| Recording High | wmedia | 277.0 | 1.73× | 1.10× | 1.77× | — | — | -8.8% (8) |
| Recording High | x264 | 124.6 | 1.00× | 1.00× | 1.00× | — | — | ref. |
| Recording High | OpenH264 | 431.1 | 3.39× | 3.19× | 2.47× | — | — | +49.2% (8) |
| Recording High | rusty_h264 | 61.4 | 0.47× | 0.64× | 0.35× | — | — | +30.5% (8) |
| Recording High | rusty_h264 GOP | 161.9 | 0.92× | 1.18× | 0.73× | — | — | +31.4% (8) |

</details>

At the timed High request, wmedia used a median 34% of the target rate and x264 used 101%. On `epitome`, wmedia encoded 241 fps unpaced, yet its worst paced trial delivered 2% of packets late at 60 fps. At VMAF 90 ±1, paired export speed and bitrate were 1.95× and 0.95× for wmedia, 3.33× and 1.51× for OpenH264, 0.46× and 1.33× for rusty_h264 Fast and 0.97× and 1.44× for parallel GOPs.

To reproduce the supplement, use the [main loop](#run-the-study) with `main="$panel epitome"` immediately before the loop. Run only the `m-` and `r-` commands and their combined report. Omit the Linux-only `--memory-bin` option.

### Exceptions

Each Linux architecture completed 3,308 fixed settings, counting the main comparison and supplementary panels. Of those, 3,298 passed verification. The same ten settings failed on both architectures. The separate quality search and the Apple M1 supplement have their own counts.

- **Display count.** At QP 22, 27, 32 and 37, the adaptive rusty_h264 Fast batch path produced the expected packet count on `starfield` and `sohra`. The default FFmpeg 7.1.1 decoder returned 299 of 300 and 239 of 240 display pictures respectively. Both hosts showed the same short counts. All eight points per host remain failed, with no timing, curve or matched export credit. The parallel GOP path and the streaming paths passed the count on these works.
- **Single-worker ABR.** On `epitome` at 2 Mbit/s, wmedia's diagnostic configuration returned `BufferExceeded` at zero-based input 344 in Baseline and 366 in High. Each affected curve is unavailable. The 8 Mbit/s timings remain valid. The product presets are measured separately.
- **Matching a discrete quality setting.** On `mint-terminal`, wmedia CRF 42 scored 91.16 and CRF 43 scored 88.34. Neither falls in the band. The search records an unmatched result.
- **Scope.** All sources had undergone lossy compression. Treat the scores as preservation of the locked inputs. This study measures the software encoder paths and host processes. It does not exercise network transport, loss recovery, player compatibility or audience preferences.

In a separate [display count check](#reproduce-the-display-count) on both Linux hosts, decoding the same bytes with `-strict strict` returned every picture at all four QPs. Frame MD5s agreed for all shared pictures. The extra display indices were 9 for `starfield` and 105 for `sohra` (zero-based). At QP 27 the recovered streams scored 94.79 and 97.93 VMAF. This is a decoder interoperability observation. It does not establish where the issue originates. Those scores are diagnostic only.

## Design

All four programs read the same locked 8-bit 4:2:0 input and write Annex B. The main set has one continuous window per work, about ten seconds each. Keep native frame rates including fractions. Use each work once per summary, with equal weight. The two 40-second windows have their own results. See [sources](#sources) for the choice of material.

| Task | wmedia [mac-dev4](../../../../presets/video/enc/h264/mac-dev4.json) | x264 | OpenH264 | rusty_h264 |
|---|---|---|---|---|
| `baseline` | ZeroLatency Baseline | veryfast, zerolatency, Baseline | Camera RTC, medium, Baseline | Fast, Baseline, immediate |
| `zero` | ZeroLatency High | veryfast, zerolatency, High | Camera RTC, medium, High | Fast, High, immediate |
| `live` | Live High, 10-frame lookahead | veryfast High, 10-frame lookahead | Same as `zero` | Same as `zero` |
| `recording` | Recording High, 40-frame lookahead | medium High, 40-frame lookahead | Camera RTC, high complexity, QP | Fast batch with adaptive B pictures, plus Fast without B pictures for parallel GOPs |

- **Streaming.** Target 1, 2, **4**, 8 Mbit/s at 720p and 2, 4, **8**, 16 Mbit/s at 1080p. Time the bold point. Maximum GOP is the floor of two seconds of input. Request ABR without dropping frames. wmedia has a bounded budget, x264 uses a one-second VBV with the maximum rate equal to the target, and the other two use their native bitrate controllers. Count every output byte. Independently start with one second of credit, debit packets in decode order, replenish one frame at a time with exact fractional carry and record the first overdraft and peak debt in bits. A target alone cannot establish rate compliance.
- **Recording.** Use 22, **27**, 32 and 37, with a four-second maximum GOP. The knobs are CRF for wmedia and x264, and base QP for OpenH264 and rusty_h264. Equal numbers have no quality equivalence. Separately search for VMAF 90, using at most four additional integer settings from 12 through 47 per encoder. Interpolate inside a bracket or step out by five. Stop within 0.5, at an adjacent pair or at a bound. Time the closest measured point within ±1, breaking ties toward the lower setting. Missing or unsuccessful matches stay visible. Never interpolate speed. Extra points stay out of the fixed four-point curves.
- **Single worker.** Use `ip-base-qp`, `ip-high-qp`, `ip-base-abr` and `ip-high-abr`. One worker, one slice, one reference, no B pictures, no lookahead, no weighted P prediction, no AQ or tree propagation. Use periodic IDR every 60 frames regardless of rate. Use QP 22, 28, **34**, 40 or the streaming ladder. Check profile, entropy mode, reference count, first macroblock, picture type, periodic IDR and fixed slice QP from the headers. The [I/P diagnostic](single_slice.md) uses wmedia's untuned `modes` tool set, x264 veryfast with psy disabled, OpenH264 medium and rusty_h264 Fast. The study includes both OpenH264 profiles. Other decisions such as motion search still differ. Changing tools as well as thread count precludes deriving parallel speedup from the product and single-worker tables.
- **Concurrent sessions.** Use the High immediate-output path at 8 Mbit/s on `deadcore` (1080p30) and `epitome` (1080p60). Start 1, 2, 4, 8 or 16 independent processes on the same host with one clip per trial, synchronized before encoding. For multiple sessions request max(1, floor(logical CPUs / sessions)) workers per process. This deliberately oversubscribes at 16. Measure aggregate frames until the last process finishes, the slowest individual rate and deadline misses. A tested count qualifies only if the slowest stream sustains the native rate in all three trials and every stream in every paced trial misses at most 1% of its deadlines. Use the largest qualifying count among the tested levels. Zero means even one did not qualify. This criterion assesses scheduling only. Compare quality, bitrate and debt separately.
- **Presets.** Test High immediate output and Recording on the first seven clips of the panel below. Repeat the entire group including defaults. x264 runs ultrafast, superfast, veryfast, faster, fast, medium and slow. OpenH264 uses low, medium and high complexity. rusty_h264 uses Fast, Balanced and Quality, plus the Fast parallel-GOP alternative for Recording. wmedia uses the frozen preset for each task. Compare modes only with their own delay and rate constraints. A High limit can produce a lower signalled profile, for example with ultrafast. Read `sps` for the three profile, constraint and level bytes.

The single-worker panel is `glam-call`, `wiki-watchlist`, `deadcore`, `fantastic-contraption`, `wing-it`, `caltrain`, `hak-cipta` and `epitome`. The first seven cover all content groups. The last adds 1080p60 game footage. Use `dean-baker-extended` and `wing-it-extended` to examine the long batch paths.

## How to read a measurement

**Throughput.** With one session, let each implementation use the whole host. wmedia requests a Rayon pool of eight and eight slices. x264 uses auto, observed as eight sliced workers for zero delay and twelve frame threads for veryfast Live and medium Recording. OpenH264 requests eight fixed slices and auto workers, which read back as four on these hosts. It uses one spatial layer, one temporal layer, one reference, frame skip off, no adaptive quantization, scene detection, load balancing, LTR or denoising. This differs from the four-slice product control.

The rusty_h264 [immediate API](https://github.com/Remade-With-Rust/rusty_h264/blob/1561cf1be16e1c1724995518f817f2832894ff11/crates/rusty_h264-encoder/src/lib.rs#L1040) emits one packet per input on one encoding thread. The [batch API](https://github.com/Remade-With-Rust/rusty_h264/blob/1561cf1be16e1c1724995518f817f2832894ff11/crates/rusty_h264-encoder/src/lib.rs#L1375) holds the input in memory. B pictures use the sequential reorder path. Disabling B pictures at constant base QP permits [independent GOPs](https://github.com/Remade-With-Rust/rusty_h264/blob/1561cf1be16e1c1724995518f817f2832894ff11/crates/rusty_h264-encoder/src/lib.rs#L1603) with `RUSTY_THREADS` set to the CPU budget. The [adaptive setting](https://github.com/Remade-With-Rust/rusty_h264/blob/1561cf1be16e1c1724995518f817f2832894ff11/crates/rusty_h264-encoder/src/lib.rs#L1481-L1495) can also select that path when it rules out B pictures for every GOP. The number of useful workers depends on the number and length of the GOPs. RAM and CPU time show the cost of that choice.

**Timing.** Each unpaced trial starts a fresh process, reads the input from disk cache, writes the elementary stream and drains once. Include startup, input and output handling and wrapper overhead. No decode, quality measurement or paced feeds run in that interval. Run three rounds in forward, reverse and forward order. Compare medians within the same host and task. CPU ms/frame includes user and system time. Effective cores equal CPU time divided by wall time. All timings use the [existing load guard](../../../../tools/common/cpu_load.py). Require at most 0.8 background cores before starting, 1.0 on average and 1.5 during any trial. Retry a disturbed group as a whole.

**Memory.** Peak resident memory includes the executable, input and output buffers, wrapper and codec. On Linux the timed process's high-water mark can include inherited memory before the executable starts. On the EPYC host, allocating another 70 MiB in the Python parent raised the reported peak for `/usr/bin/true` from 13,968 to 85,792 KiB. With GNU time as the immediate launcher it stayed near 1.2 MiB. For the main and matched-quality tables we therefore replay each distinct verified single-session point once through `/usr/bin/time -f %M`. Recheck the build and output as for a timing trial. Reuse a reading when the quality search chose the same point. Keep these observations separate from the timing samples. The supplementary panels retain the original process peaks. Small peaks there may reflect the launcher. Concurrent peaks sum across processes, so shared pages can count more than once.

**Latency.** The [paced probe](../../../../tools/video/enc/study_latency.py) runs separately. Schedule raw frames at the exact input rate. Measure from the scheduled time of each picture to observation of the corresponding packet event on stderr. Use the encoder's display index or FFprobe packet positions to handle reordering. P50 and P99 use nearest ranks within a trial, then the median of three trials. This includes pipe copies, observation overhead and accumulated backpressure. It excludes transport, display, playback buffering and decoder cost. In immediate modes a packet is late if it arrives more than one source frame period after the scheduled input. Zero lookahead can still miss deadlines. For buffered Live, compare P99 and the separate maximum number of later inputs before output, including reordering and drain. The x264 [frame probe](tracks_protocol.md) includes CLI buffering.

**Quality.** Verify each point outside timing. Check IDR spacing, packet counts, byte totals, SPS, format and absence of reordering for immediate modes. Count decoded pictures with `ffprobe -count_frames` before combining two inputs in any quality filter. A bitstream can have the expected packet count while the decoder delivers fewer frames. A filter can repeat the last frame and hide the loss. Reject such a point. Decode with FFmpeg and align by display index. Use all frames for all-plane PSNR, all-plane SSIM and the default libvmaf model at the source dimensions. SSIM is exported in linear units and integrated in dB.

**Repeatability.** Compare the timed streams' SHA-256 hashes to the quality encode. When multithreaded x264 produces different bytes, check the settings, coded picture count and IDR spacing. Use the actual rate of the quality encode for the curve. The timing runs have their own rate column. Each failed point remains in the denominator, receives no quality or speed score and makes that curve unavailable. A failure away from the timing point leaves a verified timing point usable.

**BD-rate.** The graph reference is x264 veryfast with the matching profile and task, or medium for Recording, even where the product reference is OpenH264. The [Rust integrator](../../../../src/curve.rs) uses PCHIP on log bitrate over each pair's shared quality range. Positive means more bits at the same quality. Require four valid, strictly monotonic points on each side. No overlap, repeated scores, nonmonotonic points and failed encodes yield `n/a` for the affected comparison. Report coverage together with the median. Different pairs can cover different quality intervals and clips. Do not subtract two such medians to rank encoders against one another. A high score on a platform transcode describes preservation of that rendition.

**Aggregation.** Compute each speed or bitrate ratio on the same clip, then take the median of those ratios. For the near-VMAF-90 comparison, use the intersection of clips where all five Recording configurations reached the target on that machine. Report the number matched by each configuration too. Report the two longer windows individually. The groups are deliberately balanced examples, with no weighting by duration, popularity or resolution.

**Checking the effect of rate control.** After seeing substantial undershoot, we also looked at the streaming clips where all four encoders came within 10% of the requested rate. For each clip require both `kbps` and `timed_kbps` for every encoder to lie between 0.9 and 1.1 times `point / 1000`. Apply the filter separately for each host and task. This exploratory subset favors challenging footage. It keeps the original settings and measurements and cannot establish how fast a different rate controller would run.

### How we verified the published run

We added the independent display count after investigating an unexpectedly low score on `starfield` during the run. The frozen encoder binaries, inputs and timing code stayed the same. We kept the original checkpoints apart from the verified results. The current driver performs the count up front and the report rejects the older protocol.

1. Recreate each successful quality stream on its original host. Retain the measurements when its SHA-256 matches and the independent decode count is correct. A repeated digest on the same host can reuse the check for that exact stream.
2. For threaded x264 ABR, require the same settings and measure fresh quality, actual bitrate, debt and delay. Retain the separate guarded timing trials, including their original rates.
3. If a stream fails the new check or differs unexpectedly, repeat the whole affected clip and task with the new driver, including all competing encoders, all four settings, matched-quality searches and timings. Keep the failures visible. See [how to reproduce the display count](#reproduce-the-display-count).

Both Linux hosts verified 1,896 of the 1,904 main fixed points. The matched export search measured an additional 166 points on EPYC and 168 on Axion. All 448 main wmedia streams had the same SHA-256 across the two hosts. The corresponding counts were 448/448 for OpenH264, 440/440 for verified rusty_h264 Fast and 112/112 for its parallel GOP variant. The x264 streams differed across architectures. Each comparison uses that host's own reference.

Across the main and supplementary panels we kept 2,565 throughput trials and 1,128 paced trials per architecture, plus 411 separately timed near-target exports. On each architecture, 596 distinct memory replays covered 611 rows because 15 matched exports reused the fixed setting. We checked the published summaries against the checkpoints and independently integrated the piecewise cubic log-rate curves with two-point Gaussian quadrature on each interval between knots.

After all original timings and the 56 main verification groups, a storage read error interrupted the Axion verification of a supplementary input. We restarted the same instance, checked the source and decoded hashes, original results archive, CPU, binaries and driver hashes, then resumed at the first incomplete group. The interruption was outside the timed trials.

## Reproduce

Use the frozen mac-dev4 implementation with the pan and scroll search included in this checkout. The comparison changes the benchmark and its wrappers only. The measured encoder source was fixed at `766ce6b1`. Use [Rust 1.100.1](../../../../../../rust-toolchain.toml), Python 3.14, native x264 `0.165.3222 b35605a` on `PATH`, FFmpeg and FFprobe 7.1.1 with libvmaf 3.0.0. The Linux runs used Ubuntu 24.04, an AMD EPYC 7B13 with four cores and SMT, and a Google Axion Neoverse V2 with eight cores. Both expose eight vCPUs. The x86 primary and supplementary runs used separate hosts of the same type. Every comparison runs all four encoders on one host. The x264 logs identify AVX2 on x86 and NEON, DotProd, I8MM, SVE and SVE2 on Arm.

### Build the programs

Run from the repository root with a C++17 compiler, Make and NASM on x86. Use a fresh working directory outside the workspace packages. Keep the adapters external. The reference libraries never enter the wmedia dependency graph. Pin the [OpenH264 release](https://github.com/cisco/openh264/releases/tag/v2.7.0) and [rusty_h264 1.0.0](https://github.com/Remade-With-Rust/rusty_h264/tree/1561cf1be16e1c1724995518f817f2832894ff11). Use the upstream Rust workspace defaults, including its x86-64-v3 flags on x86 and default CLI SIMD feature.

```sh
(
set -eu
B=crates/wmedia_bench
T=$B/tools/video/enc
D=target/study-bin
mkdir -p "$D/oh" "$D/rusty"
unset RUSTFLAGS CARGO_BUILD_RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
cargo build --release --locked -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
cp target/release/wmedia_bench "$D/"
curl -fLsS https://codeload.github.com/cisco/openh264/tar.gz/refs/tags/v2.7.0 -o "$D/oh.tgz"
curl -fLsS https://codeload.github.com/Remade-With-Rust/rusty_h264/tar.gz/1561cf1be16e1c1724995518f817f2832894ff11 -o "$D/rusty.tgz"
echo "5178775c8b440073e70920e97d195efff721c0e56d0a78cc82c919e95d54924d  $D/oh.tgz" | shasum -a 256 -c -
echo "08c97e7dc0e01f2ae77f5dce0e54f2e6e628411a3a61f7dfc9257a5274436a65  $D/rusty.tgz" | shasum -a 256 -c -
tar -xzf "$D/oh.tgz" -C "$D/oh" --strip-components=1
tar -xzf "$D/rusty.tgz" -C "$D/rusty" --strip-components=1
arch=$(uname -m)
if [ "$arch" = aarch64 ]; then arch=arm64; fi
make -j4 -C "$D/oh" OS="$(uname -s | tr '[:upper:]' '[:lower:]')" ARCH="$arch" libopenh264.a
c++ -O3 -std=c++17 -I"$D/oh/codec/api" "$T/openh264.cpp" "$D/oh/libopenh264.a" -pthread -o "$D/ohbench"
mkdir -p "$D/rusty/crates/rusty_h264-cli/src/bin"
cp "$T/rusty_control.rs" "$D/rusty/crates/rusty_h264-cli/src/bin/"
(cd "$D/rusty" && cargo build --locked --release -p rusty_h264-cli --bin rusty_control)
cp "$D/rusty/target/release/rusty_control" "$D/"
x264 --version
"$D/rusty_control" --version
)
```

### Run the study

Prepare the [comparison split](../../../../datasets/README.md#public-encoder-comparison) once. Check that the preparation build of FFmpeg can decode AV1 in software. On the Linux hosts the system FFmpeg with dav1d prepared the six AV1 files. The quality build always decoded H.264. Both checks use the same locked pixel hashes. To test the pipeline with just one clip, substitute `deadcore` for the main input list below.

```sh
B=crates/wmedia_bench
D=target/study-bin
python3 "$B/tools/common/corpus.py" sync --split comparison
study() { python3 "$B/tools/bench.py" video enc h264 study --bin "$D" --split comparison --keep-going "$@"; }
tables() { python3 "$B/tools/bench.py" video enc h264 study-report "$@"; }
main=$(python3 -c 'import csv, sys
for r in csv.DictReader(open(sys.argv[1])):
    if r["split"] == "comparison" and not r["tags"].startswith("extended;"):
        print(r["clip_id"])' "$B/datasets/av.enc.csv")
panel="glam-call wiki-watchlist deadcore fantastic-contraption wing-it caltrain hak-cipta"
for id in $main; do
    study --input "$id" --mode baseline --mode zero --mode live --latency --output "target/study/m-$id"
    study --input "$id" --mode recording --match-vmaf 90 --output "target/study/r-$id"
done
for id in $panel epitome; do
    study --input "$id" --mode ip-base-qp --mode ip-high-qp --mode ip-base-abr --mode ip-high-abr \
      --output "target/study/i-$id"
done
for id in deadcore epitome; do
    study --input "$id" --mode zero --screen --streams 1 --streams 2 --streams 4 --streams 8 --streams 16 \
      --latency --output "target/study/c-$id"
done
for id in dean-baker-extended wing-it-extended; do
    study --input "$id" --mode recording --output "target/study/l-$id"
done
for id in $panel; do
    study --input "$id" --mode recording --presets --output "target/study/p-$id"
    study --input "$id" --mode zero --presets --output "target/study/z-$id"
done
tables target/study/m-*/ target/study/r-*/ --memory-bin "$D" --output target/tables/main
tables target/study/i-*/ --output target/tables/serial
tables target/study/c-*/ --screen --output target/tables/concurrent
tables target/study/l-*/ --output target/tables/long
tables target/study/p-*/ target/study/z-*/ --output target/tables/presets
```

The example uses POSIX shell word splitting. Put each run on a quiet host with no other benchmark in flight. Repeat an interrupted command with the same arguments and directory. The driver checkpoints verified points and complete guarded timing groups. Use a fresh directory after a driver, binary, preset or machine change. `--keep-going` records failed verification points and exits nonzero after the selected measurements. Inspect errors before proceeding. `--quality-only` omits timings. `--all-points` times every step. `--screen` measures the single speed anchor and requires the same switch when reporting.

Each export uses a new output directory. `run.json` pins build, host, drivers and rounds. `points.csv` contains one row per encoder and setting. `curves.csv` contains three BD-rates per comparison where available. `matches.csv` records actual near-target measurements or an unmatched row. `summary.csv` joins timing points, matches and curve statistics by clip. Omit `--memory-bin` to run `study-report` offline or outside Linux. With it, use the original host, media cache and binaries, plus GNU time at `/usr/bin/time`. Keep raw checkpoints, binaries, downloaded media and logs outside Git.

### Reproduce the display count

After building the adapters and syncing the comparison inputs, regenerate the Fast batch encode of `starfield`. Both probes read the same bytes. The second call changes only the decoder's compliance setting.

```sh
(
set -eu
clip=$(python3 -c 'import sys
sys.path.insert(0, "crates/wmedia_bench/tools/common")
import corpus
row = corpus.load(corpus.DEFAULT.with_suffix(".lock.csv"), locked=True)["starfield"]
print(corpus.clip_path(row, corpus.cache_root()).resolve())')
mkdir -p target/study-display
cd target/study-display
RUSTY_THREADS=8 ../study-bin/rusty_control "$clip" 1920 1080 30000 1001 300 recording fast qp 27 119
shasum -a 256 stream.264
count_frames() {
    ffprobe -v error "$@" -count_packets -count_frames \
        -show_entries stream=nb_read_packets,nb_read_frames -of json stream.264
}
count_frames
count_frames -strict strict
)
```

The measured stream's SHA-256 is `462db761539cf95663f9ce0f0b7699070d60358fdd1035bc3c5e21202d6f6eee`. With FFprobe 7.1.1 both runs see 300 packets. They report 299 and 300 display pictures respectively.

### Reading the CSV

The [published measurements](encoder_comparison.csv) combine the `summary.csv` exports with one header. Each row is one encoder on one clip at the bold timing point or a separately timed match. The key is `cpu, series, clip, mode, streams, encoder`. The CPU identifier `aarch64 0x41 0xd4f` denotes the Axion host. For dimensions and frame rates join `clip` to `clip_id` in the [manifest](../../../../datasets/av.enc.csv).

| Field | Meaning |
|---|---|
| `series` | `main`, `vmaf90`, `serial`, `screen` (concurrency), `extended` (40 s) or `presets` |
| `rc`, `point`, `status` | Rate controller and requested bits/s, QP or CRF. A failed anchor or unmatched target has no speed |
| `kbps`, `timed_kbps` | Actual kbit/s of the quality encode and median of the timed encodes |
| `fps`, `min_fps`, `max_fps`, `slowest`, `min_slowest` | Median and range of aggregate fps, then median and minimum fps of the slowest session |
| `cpu_ms`, `cores`, `rss_mib` | CPU ms per frame, effective cores and peak resident memory from the timing trials |
| `isolated_rss_mib` | Independent peak resident MiB for the main and matched-quality tables |
| `p50_ms`, `p99_ms`, `late_pct`, `worst_late_pct`, `realtime` | Paced delays, median percentage beyond one frame period, worst single session in any trial, immediate-mode qualification. Buffered Live intentionally exceeds one period. Use P99 and `delay` for Live |
| `threads`, `slices_per_frame`, `sps`, `idrs` | Encoder workers, mean VCL units per picture, profile/constraints/level in hex and IDR count |
| `decoded` | Independently counted display pictures. This must equal the locked frame count for each successful encode |
| `lookahead`, `reorder`, `delay` | Configured lookahead, FFprobe's `has_b_frames` reorder depth (zero by construction in I/P), and peak input-frame delay |
| `points`, `failed_points` | Number of verified fixed points and the settings that failed. A good timing point can still have an incomplete curve |
| `debt`, `overdrafts`, `peak_debt_bits` | Anchor debt in bits, number of verified settings that incurred debt and the largest debt across those settings |
| `psnr_pct`, `ssim_pct`, `vmaf_pct` | BD-rate against `reference` in percent. The single-point concurrency runs have no curves |
| `vmaf_status`, `vmaf_coverage_pct` | Valid (`ok`), `disjoint`, or the side with a failed or nonmonotonic curve. Coverage is the percentage of the reference VMAF span shared by the pair |

Blank fields are inapplicable or unmeasured. A zero is a measured value. The adapter pins rusty_h264 to Level 5.2. A requested profile alone does not guarantee that a particular WebRTC peer accepts the stream.

To reproduce a row of the speed and bitrate comparison, run this from the repository root. Change the CPU, task and encoder to inspect another row. Use `x264-medium` as the speed reference for `recording`.

```python
import csv
from statistics import median

path = "crates/wmedia_bench/research/video/enc/protocols/encoder_comparison.csv"
with open(path, newline="") as f:
    panel = {(r["clip"], r["encoder"]): r for r in csv.DictReader(f)
             if r["cpu"] == "AMD EPYC 7B13" and r["series"] == "main" and r["mode"] == "zero"}
speed, rate = [], []
for (clip, encoder), row in panel.items():
    if encoder != "wmedia-mac-dev4":
        continue
    reference = panel[clip, "x264-veryfast"]
    if row["fps"] and reference["fps"]:
        speed.append(float(row["fps"]) / float(reference["fps"]))
    if row["vmaf_status"] == "ok":
        rate.append(float(row["vmaf_pct"]))
print("Speed ratio", median(speed) if speed else "n/a", "on", len(speed), "works")
print("VMAF BD-rate (%)", median(rate) if rate else "n/a", "on", len(rate), "works")
```

## Sources

Each link opens the full work on Wikimedia Commons. The [recipe](../../../../datasets/av.enc.csv) records source filenames, start times, exact frame rates and licenses. The [lock](../../../../datasets/av.enc.lock.csv) pins source and decoded hashes. The two extra windows come from Dean Baker and Wing It. Keep them out of the 28-work summary.

| Group | Clip and source | Credit | Listed license |
|---|---|---|---|
| call | [schleip](https://commons.wikimedia.org/?curid=202150009) | Aleš Urbanczik (director) and Grzegorz Oleksa (camera and editing) | [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0) |
| call | [spillers](https://commons.wikimedia.org/?curid=170950131) | Zero Dark Nerdy | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| call | [glam-call](https://commons.wikimedia.org/?curid=198364117) | GFontenelle (WMF) | [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0) |
| call | [dean-baker](https://commons.wikimedia.org/?curid=100328637) | DavidMCEddy | [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0) |
| desktop | [blender-lesson](https://commons.wikimedia.org/?curid=34744719) | Lorenzoh | [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0) |
| desktop | [inkscape-drawing](https://commons.wikimedia.org/?curid=145480025) | Adam Coster | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| desktop | [wiki-watchlist](https://commons.wikimedia.org/?curid=65081989) | Elisabeth Mandl (WMDE) | [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0) |
| desktop | [mint-terminal](https://commons.wikimedia.org/?curid=65201859) | Info-farmer | [CC0](https://creativecommons.org/publicdomain/zero/1.0/deed.en) |
| action | [deadcore](https://commons.wikimedia.org/?curid=48476841) | BANDAI NAMCO Europe | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| action | [epitome](https://commons.wikimedia.org/?curid=181825754) | Epitome | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| action | [dark-souls-ii](https://commons.wikimedia.org/?curid=48477243) | Bandai Namco Entertainment America | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| action | [project-cars](https://commons.wikimedia.org/?curid=152962680) | BANDAI NAMCO Europe | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| tactics | [starfield](https://commons.wikimedia.org/?curid=193623037) | XboxBR | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| tactics | [warhammer-iii](https://commons.wikimedia.org/?curid=148055246) | Total War | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| tactics | [fantastic-contraption](https://commons.wikimedia.org/?curid=48146454) | Sarah Northway | [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0) |
| tactics | [neighbours](https://commons.wikimedia.org/?curid=147345036) | HandyGames | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| cartoon | [afternoon-class](https://commons.wikimedia.org/?curid=197148187) | Osro | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| cartoon | [lost-flower](https://commons.wikimedia.org/?curid=118777687) | Adisra Promthep (Peach) | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| cartoon | [wing-it](https://commons.wikimedia.org/?curid=137469478) | Blender Studio | [CC BY 4.0](https://creativecommons.org/licenses/by/4.0) |
| cartoon | [caminandes](https://commons.wikimedia.org/?curid=46670912) | Blender Foundation | [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0) |
| detail | [caltrain](https://commons.wikimedia.org/?curid=152947804) | Minh Nguyen | [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0) |
| detail | [pigeon-river](https://commons.wikimedia.org/?curid=84809808) | Liftoff Aerials - Cory Fechner | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| detail | [sohra](https://commons.wikimedia.org/?curid=146480929) | Wann Majaw | [CC BY 4.0](https://creativecommons.org/licenses/by/4.0) |
| detail | [madeira](https://commons.wikimedia.org/?curid=145012882) | Szabolcs Beki | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| broadcast | [inugami-korone](https://commons.wikimedia.org/?curid=190468837) | SEGA Europe | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| broadcast | [twitch-education](https://commons.wikimedia.org/?curid=147851994) | Christian Spannagel | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0) |
| broadcast | [hak-cipta](https://commons.wikimedia.org/?curid=156009463) | Imam dwi ajitama | [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0) |
| broadcast | [nasa-galaxies](https://commons.wikimedia.org/?curid=187903209) | NASA Goddard Space Flight Center | Public domain |
