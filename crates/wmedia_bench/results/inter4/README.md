# Recording 4×4 coefficient search on Windows

Keep this experiment **off by default**. Reusing the inverse makes the local search 1.54–1.63× faster than reconstructing every candidate. On these short clips the process results vary in both directions. Adding the search changes compression by small amounts and the metrics disagree on four of six curves.

## What the experiment isolates

The [arithmetic tensor geometry preprint](https://github.com/openai/math/blob/main/preprints/Arithmetic-tensor-geometry-December-11-2026/README.md) considers both Euclidean error and divisibility in an asymptotic bound on shared indices. Its cost has no direct conversion to CABAC bits or CPU cycles. The finite-block identity here follows independently from the [integer inverse](../../../wmedia_dsp/src/h264.rs).

* **Off** uses the original decisions from `4ad685c`.
* **Full** adds a search after whole-block discard, restricted to Recording with RDO, P-picture inter luma, 4×4, QP ≥ 12. Starting from the same scalar block, try lowering each of the last four nonzero magnitudes by one in reverse scan order. Keep at least one nonzero so the coded block flag and pattern stay constant. Break ties in favor of the original, then the first improvement. Score clipped pixel SSE before filtering plus the macroblock RDO bit price times a frozen CABAC estimate. Account for sign, initial magnitude contexts, significance and any movement of the last flag. Context adaptation within the block is omitted. The actual writer is unchanged.
* **Incremental** changes only candidate reconstruction. The [dequantizer](../../../wmedia_h264_enc/src/quant.rs) scales by a multiple of four at these QPs. Both half-shifts are exact. A level change of ±1 at (u,v) contributes ±scale/4 times the outer product of columns u and v of twice the 1D inverse basis. Add this to the unrounded inverse already computed for discard, then round once. The 1 KiB table is shared across QPs. No DC override or 8×8 inverse uses this rule.

## Quality and identity

[Six fixed inputs](../mac_protocol.md), 120 frames at 60 Hz, four slices and four Rayon workers, High profile, `aq-tree-b-rdo-angles`, CRF 22, 27, 32, 37. These are two scales of three short sources. No independent native capture was tested. [Quality rows](quality.csv) label the original Windows executable as `reference` and incremental as `wmedia`. FFmpeg N-121656-g222127418b decoded the original, full and incremental streams and matched each encoder reconstruction byte for byte. [SHA-256 checks](identity.csv) matched off to original and incremental to full at all 24 points. Additional 720p checks of the default build matched original on Live at 4 Mbps, ZeroLatency at 4 Mbps and Recording without RDO at CRF 27.

BD-rate percentages use actual Annex B rates and PCHIP over the shared quality interval. SSIM is in dB. Negative saves bits. Near-saturated VMAF on game makes small score differences worth inspecting in the raw rows.

| Clip | PSNR % | SSIM % | VMAF % | Off inter4 share at CRF 27 |
|---|---:|---:|---:|---:|
| camera720 | −0.048 | −0.098 | −0.091 | 0.33% |
| game720 | −0.676 | −1.325 | +0.199 | 18.67% |
| screen720 | +0.144 | −0.145 | −0.025 | 7.43% |
| camera1080 | +0.084 | +0.073 | −0.137 | 0.08% |
| game1080 | +0.182 | +0.009 | −0.513 | 10.45% |
| screen1080 | −0.076 | −0.276 | −0.246 | 6.41% |

The last column divides [committed inter 4×4 luma cost](residual.csv) in Q8 bits by 2048 and by total stream bytes. This includes B pictures, counts only committed syntax, and measures neither eligible block count nor CPU share. Statistics builds matched stream hashes and were excluded from timing. Camera1080 uses far more 8×8 luma bits. Extending the same formula there would require accounting for additional intermediate rounding.

## Timing

i5-13400F, Windows x86-64, rustc 1.95.0, portable release. [Local search](micro.csv) includes proposal selection, inverse updates, clipping and CABAC estimates on 512 synthetic random blocks per QP. Both paths start after the initial reconstruction. Alternate order, discard one warmup pair, then report the median of ten paired time ratios. These blocks typically have more nonzeros than real predictions.

| QP | Full median ns/block | Incremental median ns/block | Paired speedup |
|---|---:|---:|---:|
| 22 | 97.94 | 61.07 | 1.60× |
| 27 | 87.16 | 53.88 | 1.63× |
| 32 | 88.44 | 55.35 | 1.60× |
| 37 | 91.17 | 58.57 | 1.54× |

[Process screen](speed.csv) at CRF 27 with affinity 0xfff, off/full/incremental, reverse, then forward. Medians of three runs include startup, input, drain and output. The CSV includes CPU seconds per second of video, peak working set and buffered latency. No reconstruction writes or decoding during timing. Every timed hash matched the quality run.

| Clip | Off fps | Full fps | Incremental fps | Incremental vs full | Incremental vs off |
|---|---:|---:|---:|---:|---:|
| camera720 | 153.66 | 154.40 | 154.38 | −0.02% | +0.46% |
| game720 | 199.24 | 197.33 | 199.71 | +1.21% | +0.24% |
| screen720 | 569.64 | 564.42 | 561.67 | −0.49% | −1.40% |
| camera1080 | 81.52 | 80.70 | 81.52 | +1.02% | 0.00% |
| game1080 | 99.09 | 98.90 | 99.34 | +0.45% | +0.25% |
| screen1080 | 267.10 | 258.10 | 263.32 | +2.02% | −1.42% |

A [separate default-path screen](default_speed.csv) paired the original executable with the new build set to off in AB, BA, AB order. Changes ranged from −2.93% to +8.49% despite identical streams. These short timings cannot establish small throughput gains or rule out small regressions.

## Reproduction

From the workspace root, build the encoder and recompute the archived curves.

```powershell
cargo build --release --locked -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
target/release/examples/track_bd.exe crates/wmedia_bench/results/inter4/quality.csv
cargo test --release --locked -p wmedia_h264_enc --features rayon --lib time_inter4_search -- --ignored --nocapture
```

Run each point from a separate empty directory. Set `$encoder` and `$clip` to absolute paths to the built executable and the I420 file. Leave the variable unset for off or use `full` for the reference search. For the speed screen omit `--verify`. To collect residual costs separately, rebuild with `--features rayon,residual-stats` and sum the four `residual_q8` columns after the picture indices.

```powershell
$env:WMEDIA_BENCH_INTER4_RDO = 'incremental'
& $encoder --track recording aq-tree-b-rdo-angles 27 720 120 $clip --verify
Get-FileHash -Algorithm SHA256 stream.264
Remove-Item Env:WMEDIA_BENCH_INTER4_RDO
```

Use the [track protocol](../tracks_protocol.md) for the full ladder. On Windows the POSIX driver's wait4 and cmp steps were replaced by elapsed process timing, GetProcessTimes, GetProcessMemoryInfo and binary file comparison. On POSIX use `tracks.py recording quality` with the six paths, `--tools aq-tree-b-rdo-angles --side candidate` and the same environment variable. Relabel the off rows as `reference` for comparison with `track_bd`.
