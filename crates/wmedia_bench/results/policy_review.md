# H.264 reference and search policies on Apple M1

The [three targets](tracks_protocol.md) are unchanged. These are diagnostic runs on the six [resampled inputs](mac_protocol.md), 120 frames each at 60 Hz, GOP limit 60, four workers. The [previous comparison](dual_review.md) supplies both the baseline and the pinned x264 veryfast VBV and medium CRF [controls](dual_quality.csv). Lower BD-rate is better. All three metrics must be at most +10% on every clip and resolution. Every speed point must reach 60 fps and 95% of the reference.

## Live game policy

The candidate uses `aq-tree-b-rdo-angles` and `Tuning::live_game()` across **all six** inputs. It charges three additional estimated bits for zero displacement in priced motion search, including the fallback search for difficult B blocks. Skip tests and the initial B shortlist retain their own costs. Timing feedback is disabled. No content classifier or per-clip selection is used.

| Clip | PSNR | SSIM | VMAF | fps | x264 fps | Ratio |
|---|---:|---:|---:|---:|---:|---:|
| game720 | +7.15% | +5.10% | +8.76% | 209.6 | 271.7 | 77.2% |
| game1080 | +12.09% | +15.92% | +4.06% | 81.0 | 103.5 | 78.3% |
| camera720 | +15.17% | +36.79% | +4.56% | 170.1 | 225.4 | 75.5% |
| camera1080 | +10.17% | +33.55% | −4.98% | 85.7 | 87.6 | 97.8% |
| screen720 | −48.94% | −41.57% | −45.08% | 646.1 | 626.8 | 103.1% |
| screen1080 | −48.77% | −40.32% | −45.09% | 378.5 | 298.1 | 127.0% |

Three of six [quality curves](policy_game_quality.csv) and three of six [paired speed points](policy_game_screen.csv) met their respective thresholds. Only the two desktop inputs met both. The [summary](policy_game_summary.csv) checks candidate hashes against the verified sweep. The speed screen measured process throughput including startup and drain at 4 or 8 Mbps, with AB, BA, AB pairs. No complete track passes. The earlier baseline was timed separately, so the difference between speed screens cannot isolate the effect of the penalty.

Both game resolutions improved on all three quality measures. The 1080p game SSIM gap dropped from +16.61% to +15.92%. The camera720 SSIM gap rose slightly from +36.76% to +36.79%. Charging three bits to **nonzero** motion raised it to +37.68%. Charging six bits to zero displacement brought the camera1080 SSIM gap down to +33.02% but lost ground to the three-bit setting on both game resolutions on all three metrics. Keep zero extra cost as the general default.

## What changed the curves

The [trial table](policy_trials.csv) covers 70 curves (280 candidate encodes, including repeat configurations) and gives each configuration and its BD-rate against the pinned controls. The [point data](policy_points.csv) retains actual rates, scores and hashes. Columns `b_qp` and `search` follow the [driver argument order](../README.md), with slashes separating values. Each candidate was decoded independently with strict FFmpeg error handling and compared byte for byte with the internal reconstruction in display order. Quality runs may overlap and their timing is excluded.

- **B offsets.** The default +9 is relative to each picture's nominal QP. Moving anchors, AQ, rate control and retries can change the observed gap to P. Reducing the offset to +6 raised the game720 SSIM gap from +5.64% to +7.38% in Live and from +46.60% to +50.31% in Recording. At +3 the latter reached +60.00%. Live camera720 improved slightly at +3. Alternating +7/+10 or +10/+7 by paired anchor parity gave no consistent gain.
- **Three disposable B pictures.** With a limit of three and temporal AQ, adding four QP steps to the two outer positions at a base of +6 produced identical hashes at all eight Recording points. A limit alone does not guarantee a three-B group. With temporal AQ and its group planner disabled, all eight hashes changed. In this separate comparison, game720 SSIM improved from +69.00% to +61.55% and camera720 from +65.73% to +61.62%. Both trail the one-B baseline. These tests cover positional offsets only. A reference B hierarchy remains untested.
- **Shared reference identities.** The two-slot DPB supplies the same past anchor and scheduled P to the encoder and the optional B dependency analysis. At strength 32, camera720 Recording VMAF improved from +13.30% to +11.84% while SSIM moved from +35.62% to +35.75%. Game720 SSIM moved from +46.60% to +46.99%. Keep this extra analysis off by default. Longer-range propagation still uses adjacent display pictures.
- **Early exits.** With default motion prices, reducing the diamond cap from four to two moves raised Live game720 SSIM from +5.64% to +7.71%. Changing only the exit divisor from five to three raised Live camera720 SSIM from +36.76% to +51.58%. Raising the partition threshold alone from 180 to 300 raised it to +37.81%. Live timing feedback preserves both thresholds.
- **Soft timing budget.** With game weights and a 10 ms receive budget, the search cap fell from four to three on 21, 22, 30 and 62 of 120 pictures for game1080 at 2, 4, 8 and 16 Mbps. Camera1080 counts were 10, 11, 94 and 119. The resulting SSIM gaps were +17.15% and +33.84%. Counts describe the selected cap before each output. A picture may finish without reaching it. Load and timing affect the bitstream. This one run tests feedback and reconstruction only.

## Search depth on 1080p game footage

With the three-bit penalty, six moves per scale gave the smallest SSIM gap of the four tested depths on game1080. The same change raised the game720 SSIM gap from +5.10% to +5.50%. All four depths missed the game1080 quality target. Keep separate controls for the cost and the cap.

| Zero penalty | Moves | PSNR | SSIM | VMAF | fps | CPU s/video s |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 4 | +12.53% | +16.61% | +5.83% | 108.2 | 1.568 |
| 3 | 4 | +12.09% | +15.92% | +4.06% | 108.1 | 1.582 |
| 3 | 6 | +10.34% | +13.78% | +3.33% | 104.9 | 1.581 |
| 3 | 8 | +10.68% | +14.17% | +3.16% | 103.6 | 1.615 |
| 3 | 12 | +10.13% | +13.99% | +3.63% | 107.4 | 1.577 |

The [within-build timing screen](policy_search_screen.csv) used the same binary at 8 Mbps for all five settings, in table order, reverse order and table order again. Each timed stream matched its verified hash. Values are medians. This separate experiment has no paired x264 run and cannot establish a speed pass.

## Reproduction

The QP and motion sweeps started at `bef5b6d` and `d3c7299`. Search and dependency trials used development builds leading to `c955ca7`. The full game screen and default replay used the encoder in `3f0ba9a`. The timed diagnostic uses the driver in `2315e4f`. The default replay matched the archived hashes and packet accounting at all 48 reordered points, 48 temporal AQ IDR/P points and 24 ZeroLatency points. It did not repeat the ZeroLatency speed ladder.

Use the [protocol inputs and tools](tracks_protocol.md) with D set to the input directory. Start without benchmark overrides. Run in the repository root.

```sh
B=crates/wmedia_bench
cargo build --release --locked -p wmedia_bench --features rayon --bins --example track_bd
WMEDIA_BENCH_ZERO_PENALTY=3 python3 "$B/tools/tracks.py" live quality "$D"/{game,camera,screen}{720,1080}.yuv --tools aq-tree-b-rdo-angles --side candidate > candidate.csv
WMEDIA_BENCH_ZERO_PENALTY=3 python3 "$B/tools/tracks.py" live screen "$D"/{game,camera,screen}{720,1080}.yuv --tools aq-tree-b-rdo-angles > speed.csv
awk -F, 'NR==1 || ($1=="live" && $4=="reference")' "$B/results/dual_quality.csv" > quality.csv
awk 'FNR>1' candidate.csv >> quality.csv
python3 "$B/tools/report.py" quality.csv speed.csv
python3 "$B/tools/report.py" "$B/results/policy_game_quality.csv" "$B/results/policy_game_screen.csv" | cmp - "$B/results/policy_game_summary.csv"
```
