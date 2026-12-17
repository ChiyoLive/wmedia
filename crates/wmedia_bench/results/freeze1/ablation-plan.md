# C. Option removals

The primary configuration remains [mac-v1](../../presets/mac-v1.json). Hold the encoder executable, external comparator rows, coding tools, frame limits, inputs, references and worker count fixed. Remove overrides to expose the original encoder defaults. Some overrides contain several correlated fields. Each such override is one experimental unit. A removal can change both the mode and the QP path depending on the current picture. For instance, the extra low-QP midpoint discount requires both LIVE_MIDPOINT and PAIRED_RMS.

## Coverage and measurement

- On every regression and development clip, remove each of the 12 ZeroLatency and 24 Live overrides separately. Test five groups in ZeroLatency and eleven in Live, and the complete removal of overrides for each mode. See [the group definitions](../../tools/ablate.py). Include all original ladder points and the [Mini Metro extension](baseline/extension.csv). This gives 18 × 124 + 36 × 125 = 6,732 attempts. Compare against the same control rows as the frozen study. Keep failed points in coverage totals.
- Decode new bitstreams with FFmpeg and measure PSNR, SSIM and VMAF against the original input. An identical stream on the same clip may reuse its decoded scores. Measure actual Annex B length and verify the packet budget. These screens omit the raw reconstruction comparison. They supply no speed evidence. Require full independent checks before advancing a simplified version.
- Before the sweep, seven fresh mac-v1 encodes reproduced their stream hash, actual bitrate and all three scores from the independent checks. These covered camera720, both Dream sizes, Ikiru, Omuomu, Shaka Apex and Ohka Art, including two long runs and a fractional frame rate.
- Compare individual removals with paired removals on the same inputs. At a common nominal operating point compare the effect of removing A alone with the effect of removing A when B is already disabled. For quality Q, the [interaction](../../tools/ablation_effects.py) is `(Q_AB − Q_B) − (Q_A − Q_0)`. For actual bitrate R report `100 × (R_AB × R_0 / (R_A × R_B) − 1)`. Q covers PSNR, SSIM in dB and VMAF. These changes can include a shift in rate allocation. Use the [full curves](../../tools/ablation_report.py) to judge coding efficiency.
- Use [load-guarded AB, BA, AB groups](../../tools/ablation_timing.py) for every removal at the third and highest rate on the original six and CDEF Dance, plus the third rate on Circus 720p, Shaka Apex and Zero AD. Skip only pairs missing a verified stream. Match both sides to the hashes above. The frozen control is labelled `reference` and the removal `wmedia`. These comparisons estimate relative cost, including changes in the coding path. Only an external comparison can determine a throughput pass.

## Selection

1. Keep mac-v1 as the reference candidate for each product. Choose no more than one additional, simpler candidate per mode. Do not change coding decisions based on name, resolution, frame rate, category or split. Use no validation scores to choose removals.
2. Prefer removing options that never change a stream, subject to measuring their speed effect. For removals that change streams, require all six original quality passes, no lost three-metric passes in development or supplemental regressions, no new missing encodes and no loss of previously measurable curves. Compare quality gains and regressions per source, the largest individual regression, speed and the number of overrides saved. Do not promote large losses hidden by a mean. A proposed combination must be measured as a new configuration.
3. Recheck a proposed second candidate on the complete development and regression ladders, including guarded timing and repeats. Require the six original fixed passes and preserve complete development passes. If no simplification qualifies, validate only the frozen reference for that mode. Archive rejected experiments.
4. Before opening validation, publish the exact candidate list, commands and throughput repeat criteria. Keep all test media sealed. Limit validation to that comparison, with no content-specific fixes after seeing outcomes.

## Reproduction

Run these stages serially. Use the same frozen release as [mac-v1](README.md). Set Q to the verified baseline folder. The screen driver can resume in the same S directory. With archived measurements, skip the screen and concatenation, set A to the ablation archive and add `--audit` to the timing command. Write regenerated reports to scratch space when comparing with the archive.

```sh
T=crates/wmedia_bench/tools
S=$(mktemp -d)
A=$(mktemp -d)
python3 "$T/ablate.py" "$Q/quality.csv" "$S"
awk 'FNR > 1 || NR == 1' "$S"/*.csv > "$A/screens.csv"
python3 "$T/ablation_report.py" "$Q/quality.csv" "$A/screens.csv" > "$A/curves.csv"
python3 "$T/ablation_effects.py" "$Q" "$A"
python3 "$T/ablation_timing.py" "$Q/quality.csv" "$A/screens.csv" "$A" --busy-retries 35 > "$A/pairs-summary.csv"
```
