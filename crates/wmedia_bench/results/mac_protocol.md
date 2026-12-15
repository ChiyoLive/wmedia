# Apple Silicon live encoder protocol

Historical P2.5 experiment. Use [P2.6](tracks_protocol.md) for current acceptance. A speed miss is a failure even if rate and quality look good. Windows and native 60 Hz capture validation remain separate.

## Fixed inputs and controls

Use the first 120 consecutive frames of each [P2.1 I420 input](p21_review.md#reproduction). Replay at 60 Hz without frame repetition or motion interpolation. Scale to each size with FFmpeg 7.1.1 `-vf scale=W:H:flags=lanczos`. These are short, resampled diagnostic clips, including an enlarged CIF camera. They do not measure the detail or motion of native 1080p60 captures.

| Input | SHA-256 I420, 720p | SHA-256 I420, 1080p |
|---|---|---|
| Camera | 8ac9d4199e86fa1d46bb3c76c102ce2f3acb1e6060555ea80445fd5f4f1127ea | 9546194c9599736eb1880f6e0e6ed1ad0d00157e5bb2d9ae34aa34d7bd70ec39 |
| Game | 5ddfcf11a374e4d301679c398c63af03fed20e5914498543bec31be81022dab8 | 1eae065cea9060a85e23e35aa2590a8cf6913ff5094fe06db7d3e1978cb1f081 |
| Screen | bd6086afa0977222110138197dd3c69e0cb217e57331b433d25b6f992596ca78 | 16f04f801f874b1869e9e8ddfa2e6b1c89b1a1cbc59a22cba33f0d71f25ff059 |

Use x264 0.164.3108 31e19f9, `--preset veryfast --tune zerolatency --profile high --threads 4 --keyint 60 --no-scenecut --qp Q --ipratio 1 --input-csp i420 --fps 60 --input-res WxH --no-progress -o stream.264 source.yuv`. High profile constrains allowed tools. Record actual SPS. wmedia uses High 8-bit 4:2:0 with four slice workers including the caller, zero frame delay and one short-term reference. Use QP 22, 27, 32, 37 without VBV for both. Record any local QP adjustments. Use the separate [CBR control](p21_review.md#continuous-cbr) for VBV, rate steps and forced IDR. Superfast and faster are supplementary controls.

## Decision rule

1. First screen at QP 30. Use one fixed configuration across the corpus. Rank eligible configurations by worst throughput ratio over the six inputs. Break ties by lower p99. Do not tune settings per input or slow down the reference. A screen miss warrants more work before running the full repeated protocol. Exploratory sweeps may still report unmatched curves.
2. A confirmation run uses three pairs per point in AB, BA, AB order, release builds on the same machine without concurrent jobs. Count complete Annex B bytes. One frame is in flight per session. Report wmedia send-through-receive time, nearest-rank p95 and p99 and fraction above 1/60 s. x264 CLI throughput and wmedia encode time differ in I/O scope. For close results also compare process times of equivalent encode-only drivers with identical raw input and output handling. No pass on CLI summary alone.
3. At each point require a median of at least 60 fps and at least 95% of x264 throughput at equal CPU budget. A faster candidate needs no artificial delay. Require independently verified reconstructions, packet timing and access flags. Report forced IDR latency and shared-pool load separately.
4. For each clip and resolution use the [PCHIP procedure](../README.md#default-intra-only-measurement-protocol) over the common quality interval. Require **each** of PSNR, SSIM and VMAF BD-rate to be at most +10% in every case. The worst cell governs. For missing overlap extend the QP range by five on either side. Retain the original points. Missing metrics, non-monotone or otherwise incomparable curves cannot pass. Report diagnostic results even if the speed gate fails.
