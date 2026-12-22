# Buffered H.264 mode decisions and prediction on Apple M1

The [P2.6 protocol](tracks_protocol.md) fixes four slice workers, a 60-frame GOP limit, six [hashed inputs](mac_protocol.md), four rate points and the x264 veryfast VBV and medium CRF controls. These 120-frame excerpts are resampled at 60 Hz. All comparisons below use the archived x264 quality rows from [P2.7](tree_quality.csv). The timing runs execute x264 again. Speed requires at least 60 fps and 95% of reference throughput at every point. Each of PSNR, SSIM and VMAF BD-rate must be at most +10% on every curve.

## Decisions

After SAD and SATD, compare up to two complete macroblocks. For inter costs above 160 times the SATD bit price, let intra challenge inter when its estimated cost lies strictly between 50% and 100% of the inter score. The original 80% threshold breaks ties. Recording also compares 4×4 and 8×8 transforms on whole-block predictions above 320 times the price. Intra trials use the maximum horizontal or vertical difference between adjacent input samples. At QP 12 or higher, constant input selects Intra16×16 directly and differences up to 12 compare Intra16×16 with Intra8×8. Otherwise compare Intra4×4 and Intra8×8.

The objective is pre-filter SSE across visible Y, U and V samples plus a QP-dependent bit price times CABAC bits. The price doubles every three QP steps. CABAC position counts emitted bits, outstanding carries, the suppressed initial bit and log₂(512/range) rounded to 1/256 bit. The difference includes skip, motion, mode, pattern, QP and residual signalling. It excludes NAL escaping, termination and subsequent context effects. The bounded writer rolls back speculative bits and the encoder restores the saved contexts. A trial can only overwrite the current macroblock. Each new candidate reconstructs it in decoding order from committed neighbours and fresh coefficients. The last trial can commit directly. If an earlier candidate wins it runs again.

Directional prediction adds diagonal down-left, diagonal down-right, vertical-right, horizontal-down, vertical-left and horizontal-up for 4×4 and 8×8 luma. The full-block alternative selects DC, vertical, horizontal or plane and separates the 4×4 grid of DC coefficients from AC. B pictures remain disposable. Their motion seeds use the relative display distances to the two anchors. Groups of two or three B pictures keep both anchors and a reusable intermediate display buffer. These changes leave the existing ZeroLatency and buffered defaults in place.

## 720p exploration

The [trial curves](rdo_trials.csv) report percentage BD-rate against x264. These runs informed the selection and are not a held-out test. All used temporal AQ. Quality runs can overlap and their timings are excluded. Numbers in the table identify experiments.

| Trial | Change |
|---|---|
| 1 | Full CABAC trials for close intra/inter, both intra transform sizes and all non-simple whole inter predictions in Recording |
| 2 | Limit extra inter transform trials to scores above 160 times the bit price. Use one-sixth rounding bias for P chroma and 8×8 inter luma |
| 3 | Return to original rounding, raise the inter threshold to 320 and relax early skip to min(λ²/3, 64) |
| 4 | Keep 320, restore the original skip limit and reduce only inter 8×8 rounding to one sixth |
| 5 | Trial 4 with early skip tested four QP steps finer |
| 6 | Trial 5 with one-sixth P chroma AC rounding |
| 7 | Trial 5 with original luma rounding and one-sixth P chroma DC and AC rounding |
| 8 | Trial 5 with one-quarter 8×8 rounding |
| 9 | Trial 8 with the additional 4×4 and 8×8 directions |
| 10 | Trial 9 with a third Intra16×16 trial on every primary intra decision |
| 11 | Trial 10 with at most one B picture |
| 12 | Trial 9 with edge-based Intra16×16 selection and at most two trials |
| 13, 14 | Trial 12 with up to three and two B pictures respectively |
| group | Trial 12 with at most one B picture |
| 15 | Lower the B pairing threshold from eight to one mean luma unit on both tracks for camera and game |

The relaxed skip rule in trial 3 raised Recording camera720 SSIM BD-rate to +114.71%. Separating luma and chroma bias showed large metric trade-offs. Trial 8 retained the original chroma quantizer. Adding the angular predictors improved all nine Recording metrics at 720p. With three B pictures, game720 Recording cost +77.08% PSNR BD-rate, versus +57.05% with one. The extra groups are opt-in. Lowering the pairing threshold improved all six Recording camera and game measurements at 720p, but Live camera PSNR worsened from +18.48% to +23.24%. The lower threshold therefore requires Recording, CRF, RDO and B pictures.

## Results

The measured build at `49c44b5` uses `aq-tree-b-rdo-angles` throughout, with at most one disposable B picture. The [quality sweep](rdo_quality.csv) uses independent FFmpeg decoding with strict error handling and byte-for-byte comparison to the candidate's internal reconstruction in display order. All 48 candidate points matched. The driver checks access flags, decode and presentation times, lengths, queue depth and drain. The [paired speed screen](rdo_screen.csv) omits reconstruction output. The [summary](rdo_summary.csv) verifies the hashes of every timed wmedia encode and reports process medians, CPU seconds per second of video, RSS, and p95 and p99 unpaced residence. Peak input counts were 11 for Live and 41 for Recording. Rate differences below are percentages relative to the original x264 controls. Lower is better.

The candidate improved 36 of 36 BD-rate comparisons against the temporal AQ baseline. 7 of 12 speed midpoints passed both tests. Only the two Live screen curves met all three quality limits. No track passes acceptance.

| Mode | Clip | PSNR | SSIM | VMAF | fps | x264 fps | Ratio |
|---|---|---:|---:|---:|---:|---:|---:|
| Live | camera1080 | +13.43 | +37.78 | -1.75 | 85.9 | 85.9 | 100.0% |
| Live | camera720 | +18.48 | +40.41 | +7.77 | 145.4 | 218.2 | 66.6% |
| Live | game1080 | +16.01 | +26.22 | +5.54 | 96.2 | 113.0 | 85.1% |
| Live | game720 | +14.27 | +17.25 | +15.93 | 223.6 | 269.8 | 82.9% |
| Live | screen1080 | -49.03 | -40.94 | -45.27 | 275.5 | 304.1 | 90.6% |
| Live | screen720 | -49.60 | -42.59 | -45.76 | 558.9 | 678.8 | 82.3% |
| Recording | camera1080 | +31.24 | +45.25 | +7.14 | 72.3 | 49.4 | 146.5% |
| Recording | camera720 | +33.01 | +38.72 | +16.64 | 148.2 | 113.1 | 131.0% |
| Recording | game1080 | +54.41 | +71.18 | +41.70 | 90.9 | 73.1 | 124.3% |
| Recording | game720 | +52.45 | +64.41 | +51.34 | 193.0 | 166.0 | 116.3% |
| Recording | screen1080 | +4.07 | +15.30 | +14.59 | 287.6 | 179.5 | 160.2% |
| Recording | screen720 | +6.51 | +16.45 | +20.96 | 636.2 | 405.3 | 157.0% |

The source excerpts, repeated sweeps and candidate selection are from one machine. Do not infer native 60 Hz capture quality, power draw, sustained thermal performance or Windows throughput. Rate points use actual Annex B sizes. ABR can undershoot on stationary material. The speed screen measures only the third bitrate or CRF 27. A full paired ladder remains necessary even when an individual midpoint passed.

## Attribution

Reducing the motion threshold in Recording CRF trades metrics at 1080p on camera footage. Before the Direct change, PSNR went from +28.89% to +31.44%, SSIM from +47.98% to +45.50%, and VMAF from +4.85% to +7.22%. Spatial Direct then replaced explicit motion differences when the inferred prediction matched, including blocks with residuals. Relative to the same settings without coded Direct, 15 points used fewer bits and 9 used more. The other 24 did not change size. Differences ranged from −141.512 to +0.516 kbit/s. All three measured quality scores were unchanged at every point.

The [packet counts](rdo_cost.csv) come from a second encode that verifies each candidate stream SHA-256. Inter bytes include B pictures. The [diagnostic curves](rdo_budget.csv) hold decoded quality and the x264 control fixed. Subtract B bytes, IDR bytes or both from each point, multiply remaining bytes by 0.004 for kbit/s over two seconds and run the same BD-rate integration. These are hypothetical byte budgets. They cannot predict results when the reference structure or quality changes.

Even removing both costs leaves +17.57% and +27.76% SSIM BD-rate for Recording game at 720p and 1080p, and +30.25% and +30.28% for Live camera. Removing only B bytes leaves Recording game1080 at +53.87%. Optimizing disposable picture syntax alone cannot close those gaps with the present anchors. The next experiments should target P residuals and how reference quality affects dependent pictures.

## Restricting the reference encoder

The [x264 diagnostic](rdo_flat.csv) runs the same four-point controls again with `--ref 1 --bframes 1 --b-pyramid none`. The benchmark labels these rows `x264-flat` and rejects mixing them with wmedia candidates. The table compares restricted x264 to the original x264 controls. It isolates the combined effect of these settings, including changes in rate control and mode choice. It does not force identical picture placement, slice boundaries, search effort or weighting. The original acceptance targets remain unchanged.

| Mode | Clip | PSNR | SSIM | VMAF |
|---|---|---:|---:|---:|
| Live | camera1080 | +4.89% | +6.40% | +2.83% |
| Live | camera720 | +4.98% | +7.00% | +3.73% |
| Live | game1080 | +1.90% | +2.78% | -0.67% |
| Live | game720 | +2.69% | +3.45% | +1.56% |
| Live | screen1080 | +8.65% | +9.95% | +3.59% |
| Live | screen720 | +8.20% | +9.11% | +4.13% |
| Recording | camera1080 | +6.95% | +8.02% | +2.84% |
| Recording | camera720 | +8.02% | +8.73% | +4.67% |
| Recording | game1080 | +10.35% | +11.24% | +8.25% |
| Recording | game720 | +11.86% | +13.43% | +7.01% |
| Recording | screen1080 | -0.12% | +1.62% | -0.39% |
| Recording | screen720 | +1.04% | +2.44% | +2.41% |

Both Recording game curves fail the PSNR and SSIM limits even for x264 with those restrictions. All Live curves pass the three quality limits under the same restrictions. This motivates testing hierarchical references for Recording while continuing to improve P-picture coding on both tracks. The x264 differences cannot be subtracted from wmedia's BD-rates to predict that improvement.

To reproduce, add `--flat-b --side reference` to each quality command in place of `--side candidate`. Combine the resulting rows with the original reference rows and use `target/release/examples/track_bd` on the combined CSV. Threaded ABR may vary between runs.

## Reproduction

Set D to the directory with the six [pinned inputs](mac_protocol.md) and use the tools from the [tracks protocol](tracks_protocol.md). Run at the repository root with fresh output filenames. Preserve the original reference rows so threaded reference rate-control variation does not change the comparison.

```sh
B=crates/wmedia_bench
cargo build --release --locked -p wmedia_bench --features rayon --bins --example track_bd
for mode in live recording; do
  python3 "$B/tools/tracks.py" "$mode" quality "$D"/{game,camera,screen}{720,1080}.yuv --tools aq-tree-b-rdo-angles --side candidate > "$mode-quality.csv"
  python3 "$B/tools/tracks.py" "$mode" screen "$D"/{game,camera,screen}{720,1080}.yuv --tools aq-tree-b-rdo-angles > "$mode-speed.csv"
done
awk -F, 'NR==1 || $4=="reference"' "$B/results/tree_quality.csv" > quality.csv
awk 'FNR>1' live-quality.csv recording-quality.csv >> quality.csv
awk 'NR==1 || FNR>1' live-speed.csv recording-speed.csv > speed.csv
python3 "$B/tools/report.py" quality.csv speed.csv
python3 "$B/tools/picture_cost.py" quality.csv "$D" --mb-tree --b-frames --rdo --angles
```

For a fixed implementation, omit `-b` to measure IDR/P, or substitute `-b2` and `-b3` to test longer groups. Remove `-angles` or `-rdo` independently for ablations. Earlier threshold probes were temporary local builds. The trial table records their selection criteria and results.
