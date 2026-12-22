# C. Additional checks on infrequent changes

These diagnostics were specified after reviewing interim [removal screens](ablation-plan.md), before collecting any of their timings or evaluating validation. Both use only regression and development media. The original 17-point timing sample per removal, the acceptance ladders and the limit of one additional preset per mode stay unchanged. Report these results separately.

1. Removing LIVE_STILL_MISSES changed only two Zero AD points at 2 and 4 Mbps. The primary sample takes Zero AD at 8 Mbps. Removing REPEAT_FEEDBACK changed only EXVS and Pac-Man 256. For every single or grouped removal changing 1–12 comparable streams (up to three four-rate ladders), [time each changed point outside the original sample](../../tools/ablation_timing.py). Require two available streams, both hashes and the same CPU limits. This gives evidence about relative cost specifically where these settings alter decisions.
2. Disabling Live VBV_SKIP left all 125 hashes unchanged. The [low-credit skip heuristic](../../../wmedia_h264_enc/src/rate.rs) can still matter in difficult operating conditions. Run [one fixed diagnostic](../../tools/ablation_stress.py) per source at half the first nominal rate, 0.5 or 1 Mbps. Compare mac-v1 with just this option omitted, including FFmpeg, reconstruction and one-second ABR credit checks for successful encodes. Keep any credit failures. No threshold sweep, extra sources, external speed gates or BD-rate acceptance for this diagnostic. A loss of robustness is evidence against removing this option.

Run in series after the main quality screen. Use a separate empty S folder under A, the screen archive. Q is the verified baseline folder. Use the same frozen binaries.

```sh
T=crates/wmedia_bench/tools
S="$A/supplement"
mkdir -p "$S"
python3 "$T/ablation_stress.py" > "$S/credit.csv"
python3 "$T/ablation_timing.py" "$Q/quality.csv" "$A/screens.csv" "$S" --supplement --busy-retries 35 > "$S/pairs-summary.csv"
```

Add `--audit` to the timing command to check an existing archive without reading media or running a benchmark.
