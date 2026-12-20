# Directional Intra4×4 on ZeroLatency

The [mac-angles preset](../../presets/mac-angles.json) changes the prediction search on top of [mac-spatial](spatial.md). At each eligible 4×4 block it considers six additional directions using available reconstructed edges. The encoder keeps the same slice structure, prediction delay and rate controller.

## Quality

The [clip table](angles.csv) uses the four original rates and [OpenH264 controls](../freeze1/baseline/quality.csv). The candidate passes all three +10% BD-rate checks on 29/31 clips, up from 27/31. The groups are 6/6 fixed, 4/4 platform and 19/21 development. Both new passes keep all four measured points. All prior passes remain.

| Clip | Previous SSIM | PSNR | SSIM | VMAF |
|---|---:|---:|---:|---:|
| EXVS | +11.65% | +8.30% | +5.94% | +9.15% |
| Dream 590 | +10.21% | −9.21% | +1.89% | −11.31% |
| Camera 1080 | −6.60% | −8.94% | −6.39% | −8.72% |
| Zero AD | −11.20% | −7.23% | −15.79% | −16.61% |

On the 29 comparable clips the median paired changes were −2.59, −2.36 and −3.03 percentage points in PSNR, SSIM dB and VMAF order. Respectively 28, 27 and 28 clips improved. Camera 1080 regressed slightly on each metric. Groups include related resolutions of the same work. Supplemental, validation and final test inputs are outside this table.

Not Broken and Omuomu remain failures because the two highest OpenH264 streams for each clip are identical. In a separate diagnostic using half the targets on both sides, Not Broken gave −42.32%, −43.67% and −41.98%. The lower Omuomu controls still had non-monotone bitrate. These observations do not replace points in the original score.

## Verification

All 124 standard encodes changed relative to mac-spatial (`same_prior`). Independent decoding matched the encoder reconstruction on 22,560 pictures. One picture required a retry. EXVS at 2 Mbps had the smallest remaining credit before refill, 264,749 bits. An additional 31 half-rate runs covered 5,640 pictures with three retries. Pac-Man 256 at 1 Mbps retained only 4,920 bits. Neither run incurred debt. The half-rate check measures continuity only.

The alternative `ABR=43,60,6,60,qstep` on mac-spatial raised the standard quality count to 28/31 but exhausted the buffer on the 61st picture of Pac-Man 256 at 1 Mbps. The directional candidate keeps the original feedback rule. No per-input override is used.

The release at `1b9c3af`, NEON version at `7f90ba0`, instrumented build at `7890c31` and optimized release at `289180f` matched all 155 stream hashes. The retry counts come from the instrumented run. For reproduction follow the [refresh procedure](refresh.md#reproduction) with `--preset mac-angles` and a fresh output directory. The [lower control procedure](spatial.md#verification) is optional. Timing requires an independent run.
