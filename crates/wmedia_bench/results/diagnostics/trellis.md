# Inter luma quantization on P pictures

[Recording controls and baseline](dev2.md) · [Motion search](search.md) · [Tool sensitivity](tool-sensitivity.md) · [Measurement protocol](../tracks_protocol.md)

At CRF 22, 27, 32 and 37, the candidate starts from [mac-dev2](../../presets/mac-dev2.json), sets `INTER8_RATE=16` and enables `INTER4_TRELLIS=1`. The two transform sizes share the macroblock RDO price. The search compares coefficient levels and the last nonzero position with CABAC probabilities held fixed. The mode decision uses the resulting reconstruction and arithmetic coding interval. Intra, B and chroma blocks keep their existing quantization.

## Quality

BD-rate uses actual bitrates against the same x264 medium observations. A negative change saves bits. Each row shows the two medians, the median of paired changes in percentage points and the count that improved. The paired change can differ from the difference of medians.

| Inputs | Metric | mac-dev2 | P inter trellis | Paired change | Improved |
|---|---|---:|---:|---:|---:|
| 31 regression and development | PSNR | +12.12% | +11.84% | −1.13 | 28/31 |
| | SSIM dB | +26.80% | +23.67% | −1.77 | 26/31 |
| | VMAF | +15.06% | +13.94% | −2.44 | 27/31 |
| [4 motion clips from 3 works](../../datasets/motion-dev.csv) | PSNR | +25.34% | +22.73% | −1.66 | 4/4 |
| | SSIM dB | +21.10% | +14.60% | −3.83 | 4/4 |
| | VMAF | +34.12% | +26.60% | −5.61 | 4/4 |

The quality gate still passes 2/31 and 0/4. SSIM remains above +10% on all 29 main misses. Ananta improved by 7.66 points on SSIM. Dream 1080 regressed by 0.52. All 140 candidate streams passed independent reconstruction checks. The release binary reproduced their hashes across 24,480 pictures. Validation and final test inputs were excluded.

Extending the trial to intra luma and B inter blocks improved median VMAF BD-rate slightly further, to +13.86%. Only 20/31 clips improved on SSIM and Omuomu lost 4.99 points on PSNR. A separate ten-clip Live screen with P inter trellis improved SSIM by 0.18 points at the median but cost 6.48 points on Manifold Garden. Keep the feature opt-in. These quality measurements establish no speed pass.

## Reproduction

Use the [locked inputs](../../datasets/README.md) and the release benchmark with Rayon. From the workspace root, the following writes one candidate CSV per split under `target/`. Run the same command with the two extra options omitted for the baseline. For the motion supplement use only `dev` and pass `--manifest crates/wmedia_bench/datasets/motion-dev.csv` with its prepared `--root`.

```python
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, "crates/wmedia_bench/tools")
import tracks

tools, env = tracks.preset("mac-dev2", "recording")
env.update(WMEDIA_BENCH_INTER8_RATE="16", WMEDIA_BENCH_INTER4_TRELLIS="1")
for split in ("regression", "dev"):
    with Path(f"target/trellis-{split}.csv").open("w") as output:
        subprocess.run(
            [sys.executable, "crates/wmedia_bench/tools/tracks.py",
             "recording", "quality", "--side", "candidate", "--tools", tools,
             "--split", split],
            env=env, stdout=output, check=True,
        )
```
