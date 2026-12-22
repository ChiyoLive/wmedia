# P-picture spatial activity on ZeroLatency

The [mode comparison](modes.md) showed that the Baseline path rarely tested intra prediction in newly exposed areas. The [mac-spatial preset](../../presets/mac-spatial.json) adds one setting, `INTRA_PROBE=12,0`, to [mac-refresh](refresh.md). Before the existing directional search threshold, it compares the best inter cost with the sum of the SATDs around four local 8×8 means plus the estimated cost of 12 bits. The means only estimate activity. Intra coding still uses reconstructed neighbours and the same choice of 4×4 and 16×16 predictions. The probe starts at macroblock QP 12. No future frames, new picture buffers or content labels are needed.

## Quality

The [per-clip table](spatial.csv) compares all four measured rates with the [original OpenH264 controls](../freeze1/baseline/quality.csv). The three BD-rate limits are +10% each, evaluated before rounding. Six clips newly pass. All 21 prior passes remain. The result is 6/6 fixed, 3/4 platform and 18/21 development. These groups include multiple sizes of some works. No validation, test or supplemental footage entered this comparison.

| Clip | Previous SSIM BD-rate | New PSNR | New SSIM | New VMAF |
|---|---:|---:|---:|---:|
| Dream 1080 | +61.63% | −5.30% | +1.69% | −6.30% |
| Dream 590 | +59.65% | −1.17% | +10.21% | −3.67% |
| EXVS | +79.08% | +15.14% | +11.65% | +14.55% |
| Freedoom | +19.70% | −10.87% | −5.70% | −12.50% |
| Manifold Garden | +13.56% | +9.42% | +7.28% | +4.85% |
| Shaka Apex | +39.19% | +3.24% | +2.13% | +0.91% |
| Shaka Driving | +35.98% | +4.20% | +4.85% | +5.25% |
| Zero AD | −0.87% | +1.03% | −11.20% | −11.81% |

Zero AD previously missed on PSNR at +10.33%. Not Broken and Omuomu still count as misses because their two highest OpenH264 streams are identical. For diagnosis only, shifting the entire ladder down by a factor of two yielded −39.21%, −40.92% and −38.38% on Not Broken. Omuomu still lacked a monotone reference curve. Its 500 kbps and 1 Mbps controls emitted 311.74 and 296.78 kbps respectively. No point in the original ladder was replaced.

## Verification

At `0d0e119`, the release executable matched all 155 stream hashes before the NEON change and in the instrumented replay. Independent FFmpeg decoding matched the internal reconstruction. The 124 standard encodes covered 22,560 pictures, with one retry and a minimum of 244,376 bits left before refill. A separate half-rate run covered 5,640 pictures, with three retries and a minimum of 3,720 bits. Neither run incurred debt. The stress run checks continuity only. The `same_prior` column counts unchanged streams against mac-refresh. All 124 standard streams changed.

Follow the [refresh procedure](refresh.md#reproduction) with `--preset mac-spatial` and a fresh output directory. For the lower control diagnosis run the reference with `--half-rate` and combine this extra point with the lowest three standard points on both sides in a separate table. Keep timing separate from these quality runs.
