# ZeroLatency buffer recovery

The [mac-refresh preset](../../presets/mac-refresh.json) adds only `VBV_SKIP=25,46,128,reserve` to the original ZeroLatency settings. It keeps the immediate four-slice CAVLC path, nominal GOP of 60 frames and one second of ABR credit. Both it and the baseline disable frame dropping. The [original scorecard](../freeze1/baseline/scorecard.csv) stays frozen. No validation, test or supplemental motion inputs were used.

## What changed

The [frozen failures](../freeze1/baseline/failures.csv) have two causes. Four targets on the wide platform input exceeded the old profile size check. The [level change](../../../wmedia_h264/src/lib.rs) at `61ac71d` preceded this experiment. The other five ran out of credit. Even with level 5 support alone, the lowest wide target exhausted credit.

The candidate reserves part of the preceding IDR cost for the next periodic refresh. Only the skip decision progressively discounts available credit. The encoder can still spend the entire balance. When the remaining credit could pay for two such reserves, motion jumps do not increase QP. Otherwise a surge in sampled luma difference can raise the initial QP. This estimates current complexity from the last accepted reconstruction, without retaining another source frame. Repeated all-skip pictures tighten the skip test. The final P trial at QP 51 can try one more relaxation. See the [encoder controls](../../../wmedia_h264_enc/README.md#optional-abr-protection-under-low-credit).

An earlier variant responded to motion jumps even with a full buffer. It worsened RWBY Ruby SSIM BD-rate from −32.43% to −7.29% and Ikiru from −19.03% to −4.92%. The credit check restored the original hashes on both. These choices use development evidence.

## Results

| Measure | Baseline | mac-refresh |
|---|---:|---:|
| Complete standard encodes | 115/124 | 124/124 |
| Original fixed clips passing all three quality limits | 6/6 | 6/6 |
| Platform regression clips passing quality | 2/4 | 2/4 |
| Development clips passing quality | 13/21 | 13/21 |
| Separate half-rate runs completed | 20/31 with level 5 enabled | 31/31 |

The [per-clip table](refresh.csv) covers 22,560 standard pictures and 5,640 stress pictures. The standard run needed two retries across all accepted pictures and retained 107 original stream hashes. Its minimum balance after a packet and before refill was 85,707 bits. The stress run used 14 retries and reached a minimum of 6,141 bits. Both runs had zero debt, no filler and a maximum queue depth of one.

The improvement is continuity. All original quality misses remain. At 4 Mbps on EXVS the encoder now finishes, but its four-point SSIM BD-rate remains +79.08%. Zero AD misses on PSNR at +10.33%. OpenH264 emits identical streams at the top two targets on Not Broken and Omuomu. Their non-strict curves count as failures. No extra point replaces any of the four. A successful stress run does not exclude visible detail loss or repeated output images. No speed result is inferred from these quality runs.

`same` counts byte-identical streams against the original frozen ladder. Rates in the metric columns are BD-rate percentages against the [same OpenH264 controls](../freeze1/baseline/quality.csv). Decisions use unrounded values. The last five columns show the lower diagnostic target, frames accepted by the level-corrected baseline and by mac-refresh, remaining credit and retries. A short baseline prefix ends at the first rejection.

## Reproduction

Use the [locked main corpus](../../datasets/README.md) and the build containing this report. Follow the [original build procedure](../freeze1/README.md) for the OpenH264 control and BD-rate helper. Run from the repository root. Keep the stress results in their own files.

```sh
B=crates/wmedia_bench
D=target/refresh
mkdir -p "$D"
cargo build --release --locked --features rayon -p wmedia_bench --bin wmedia_bench
for split in regression dev
do
  python3 "$B/tools/tracks.py" zero quality --preset mac-refresh --split "$split" \
    --side candidate > "$D/$split.csv"
  python3 "$B/tools/tracks.py" zero quality --preset mac-refresh --split "$split" \
    --side candidate --half-rate > "$D/$split-stress.csv"
done
```

The release runner checks the packet lengths and timing queue. For the study we compared every release hash with an instrumented replay and used independent FFmpeg decoding and comparison with the internal reconstruction. Previously verified quality was reused only for identical input, mode, target, side and stream SHA-256. The [trace procedure](protocol.md#trace-the-original-four-slice-tracks) gives per-picture credit and retries. Run `track_stats.py` with `--mode zero --preset mac-refresh` on the standard quality rows and add `--half-rate` for the separate stress rows. Compare the stress target with the same run under `mac-v1` after level support. The two schedules use identical frame counts and source rates.
