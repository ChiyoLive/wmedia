# P2.5 Mac review after macroblock batching

**The zero-frame-delay target remains open.** Only screen1080 meets the speed screen on both clocks. Only game720 is within +10% on all three diagnostic quality metrics. No input passes both checks.

Apple M1, arm64 release, rustc 1.98.1. The [protocol](mac_protocol.md) and the six input hashes match the [earlier review](mac_review.md). These are scaled 120-frame clips replayed at 60 Hz. The camera input is enlarged from CIF. Use the [same reproduction commands](mac_review.md#reproduction) with encoder `b8b010b` and fresh paths. Both encoders use four workers, High, GOP 60, no frame queue. wmedia uses `--high 4 --tools aq` in inter mode and x264 uses veryfast with zerolatency. Slice-local variance AQ may adjust wmedia QP by up to three. These tests do not measure energy or CPU time per frame.

## QP 30 speed

[Three AB, BA, AB pairs](batch_screen.csv), column medians, ratios of medians. Previous fps comes from the [previous screen](mac_times.csv) in a different run. Encode fps measures send through receive and the x264 CLI summary respectively. Wall ratio uses launch to exit with the same I420 file and Annex B output. Late counts refer to 16.67 ms deadlines.

| Clip | Previous fps | Current fps | x264 fps | Ratio | Wall ratio | p95 ms | p99 ms | Late |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| game1080 | 80.9 | 111.6 | 229.2 | 48.7% | 45.9% | 15.66 | 23.52 | 4/120 |
| camera1080 | 94.6 | 129.2 | 189.8 | 68.1% | 63.0% | 9.67 | 10.40 | 0/120 |
| screen1080 | 401.1 | 622.0 | 327.5 | 189.9% | 140.3% | 2.65 | 8.80 | 0/120 |
| game720 | 146.9 | 193.3 | 513.2 | 37.7% | 36.5% | 7.49 | 11.18 | 0/120 |
| camera720 | 171.3 | 222.5 | 473.8 | 47.0% | 45.2% | 5.40 | 5.97 | 0/120 |
| screen720 | 721.8 | 1103.2 | 1000.1 | 110.3% | 88.8% | 1.52 | 4.49 | 0/120 |

At QP 22 camera1080 still misses 60 fps (57.5). Game1080 achieved 66.1 but missed 21 of 120 deadlines. See [separate single runs](batch_timed.csv). The speed screen failed, so there was no repeated matched-speed confirmation at every QP.

## Diagnostic quality

[Four-point curves](batch_curves.csv) at QP 22, 27, 32 and 37, one sweep per configuration without VBV. Positive values are excess bitrate at equal quality, integrated over the common interval. [Stage comparisons](batch_bd.csv) include the inter-only 8×8 experiment and the final decisions. These are unmatched curves. Timing from those sweeps was excluded because other work overlapped. All 24 final points reproduced the externally verified streams, packet boundaries, PTS/DTS and IDR flags. The QP 30 screen streams also matched the verified probes.

| Clip | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| game1080 | +9.950% | +13.975% | +4.920% |
| camera1080 | +14.443% | +20.457% | +0.136% |
| screen1080 | +10.012% | +4.925% | +10.877% |
| game720 | +7.108% | +3.497% | +7.087% |
| camera720 | +20.331% | +21.732% | +10.490% |
| screen720 | +7.088% | +2.987% | +10.681% |

## Changes and controls

- [Byte-equivalent steps](batch_exact.csv) compare base `67d544c`, tile `737e5aa` and fused `6688631`. Macroblock prediction shares diagonal filter rows. NEON scores paired 4×4 blocks, then transforms and quantizes inter residuals. Only nonzero blocks need reconstruction work beyond copying the predictor. All 30 streams and packet timing fields matched. Three QP 30 reconstructions also matched byte for byte (game720, camera1080, screen720).
- [QP 30 probes](batch_probes.csv) report total bytes for the two IDRs separately. The big trial used 8×8 on whole inter partitions, adapt (`3117e8b`) used residual correlation. Fast and close tried looser motion search cutoffs. Dead also widened the quantizer dead zone. They sacrificed quality or cost more bits on some inputs. The i8 trial forced Intra8×8. Mix (`22d9821`) retains Intra4×4 on sharp edges. On screen720, this brought IDR bytes down from 87,225 to 70,602. On camera1080, the mixed path used 86,415 against 111,390 with Intra4×4 only.
- [Paired kernel comparisons](batch_paired.csv) cover hot (`4093490`, integer SAD, skip and filtering), v8 (`90efa3e`, axial SAD, quantization layout and CABAC), and weak (`b8b010b`, four-line weak luma filter). Each pair produced identical bytes. The scalar path remains available. The CABAC initialization data and its BSD attribution are documented in the [encoder guide](../../wmedia_h264_enc/README.md#optional-coding-tools).
- [Five-minute CIF CBR](batch_cbr.csv) stayed inside the VBV budget. **263 of 264** ten-second windows inside the four constant-rate stages met ±5%. Seconds 0–9 averaged 1,576,589.6 bit/s against 1,500,000 (+5.11%). The [earlier run](mac_cbr.csv) met all windows. In the [640×360 live controls](batch_live.csv) the scene cut landed at QP 43 and Y-PSNR 20.19 dB, down from [QP 39 and 23.84 dB](mac_controls.csv). FFmpeg reproduced the visible planes for all 9,000 CBR frames and all four live controls. The control runs overlapped other checks, so their timings are unsuitable for speed conclusions.

## Question for the next experiment

Zero-delay throughput is one operating point. For quality-oriented streaming, measure the additional quality available with a bounded input queue at fixed bitrate, CPU budget and sustainable output rate. Start with a short low-resolution lookahead, scene cuts and reference-aware bit allocation while keeping I/P order. Measure reordering and B pictures separately. Compare both encoders with the same delay budget and count queued frames, actual output delay, peak memory, CPU time, missed deadlines, VBV and transient quality. Keep the zero-delay result separate. This is an experiment proposal. No buffered mode or revised gate has been adopted.
