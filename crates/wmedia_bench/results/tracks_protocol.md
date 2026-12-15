# P2.6 software encoder comparisons

Use the [six hashed inputs](mac_protocol.md) at 60 Hz for the Mac leg. Test native captures and Windows separately. Preserve P2.5 as historical regression data. One configuration per mode across the whole corpus. Four workers, progressive I420, GOP limit 60. Never permit drops. Reference engines run as external programs only.

| Mode | Fixed reference | Operating points |
|---|---|---|
| ZeroLatency | [Cisco OpenH264 v2.7.0](https://github.com/cisco/openh264/releases/tag/v2.7.0), CAMERA_VIDEO_REAL_TIME, MEDIUM_COMPLEXITY, RC_BITRATE_MODE, Constrained Baseline, CAVLC, one short reference and one spatial and temporal layer, four fixed slices, AQ on, no load balancing, no scene detection, no frame skip | 1, 2, 4, 8 Mbps at 720p and twice those at 1080p. wmedia uses one second of buffer credit. Verify immediate output and IDR every 60 frames. |
| Live | x264 0.164.3108 31e19f9 veryfast, High, bitrate = VBV maxrate, one second VBV, default tune | Same ladder. Keep scene detection, B-frames, rate lookahead and frame threading. |
| Recording | Same x264 binary, medium, High, default tune | CRF 22, 27, 32, 37. No VBV. |

Screen at the third bitrate or CRF 27. Rank by worst throughput ratio then tail latency. Run exploratory curves even on a miss to diagnose quality. A confirmation requires AB, BA, AB pairs per point on an idle machine with matched input and output handling. Require median throughput ≥60 fps and ≥95% of reference at every point. Include startup and drain in process time. Report encode-only timing separately, CPU seconds per second of video, peak RSS, energy when available, p95/p99 latency, fraction above a frame period, maximum queue depth, forced IDR and rate-step response. Validate packet timing, random access, full drain and reconstruction against independent decoding outside speed trials.

Count every Annex B byte, including filler. Report target deviations separately. Use actual bitrate and [PCHIP integration](../README.md) over the common quality range with PSNR, SSIM in dB and VMAF. Each metric must be ≤+10% **for every input and resolution**. Retain all original points. Extend disjoint ranges by halving or doubling bitrate or moving CRF by five. Missing results, decode errors and non-monotone or disjoint curves cannot pass. No averaging across clips or modes.
