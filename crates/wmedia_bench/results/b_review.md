# Adaptive B pictures on Apple M1

The [default IDR/P review](tracks_review.md) remains the baseline for all three modes. These experiments use only High Live and Recording with `set_b_frames(true)`. ZeroLatency still uses OpenH264 as its reference. See the [protocol](tracks_protocol.md) for input hashes, versions, reference commands and the strict per-clip criteria. All inputs here are two-second resampled sequences. Native 60 Hz and Windows measurements remain open.

## Pricing prediction directions

The second run at `886c632` charges for non-direct motion and for signalling both lists. It keeps a near-tied direct vector during candidate selection. Actual skip still requires a matching predictor and zero residual. The initial B offset is +9 outside CQP. The first B trial allocates the extra reference storage. Desktop inputs without a B trial avoid that allocation.

We varied the direction cost and quantization offset on Recording games. The following exploratory values use independently decoded four-point curves. Use the final six-input runs below for assessment. All deltas are relative to the unchanged x264 medium reference. A larger B offset can reduce bitrate while losing detail. At +12 the PSNR and VMAF results worsened at both resolutions versus +9.

| Selection | B QP offset | 720p PSNR | 720p SSIM | 720p VMAF | 1080p PSNR | 1080p SSIM | 1080p VMAF |
|---|---:|---:|---:|---:|---:|---:|---:|
| Default IP | n/a | +89.4% | +118.3% | +78.1% | +85.8% | +123.0% | +59.9% |
| Vector differences only | +6 | +86.2% | +105.6% | +81.9% | +85.4% | +112.0% | +67.2% |
| Direction cost, lighter weighting | +3 | +90.5% | +112.7% | +83.1% | +89.9% | +120.3% | +67.1% |
| Direction cost, lighter weighting | +6 | +83.5% | +102.4% | +77.8% | +82.4% | +108.2% | +62.9% |
| Direction cost with direct shortlist | +6 | +83.3% | +102.2% | +77.3% | +82.1% | +107.8% | +62.3% |
| Direction cost with direct shortlist | +9 | +81.9% | +98.1% | +76.5% | +81.4% | +103.7% | +62.9% |
| Direction cost with direct shortlist | +12 | +83.2% | +96.5% | +77.4% | +83.7% | +102.6% | +65.4% |

The [updated curves](b_priced_quality.csv) reuse all 48 x264 rows and 16 unchanged desktop candidate rows. All other candidate points were independently decoded and compared to the encoder reconstruction. Re-encoding with the final binary reproduced all 48 verified candidate hashes, including the desktop inputs, and all 72 default hashes. The [packet split](b_priced_cost.csv) counts 596 B pictures. Recording game1080 at CRF 27 selected 51 B pictures in both experiments. Their combined size fell from 361,683 to 214,647 bytes. Total rate dropped from 11.67 to 11.08 Mbps and PSNR from 42.36 to 42.12 dB. Use BD-rate for the equal-quality comparison.

[Midpoint timing pairs](b_priced_screen.csv) and [summary](b_priced_summary.csv) for the second run follow. Only the two Live desktop inputs met the curve criterion. The [four-point timing ladder](b_priced_confirm.csv) passed on screen1080 with a minimum ratio of 121.9%. Screen720 at 8 Mbps reached 573.9 versus 646.9 fps (88.7%). Peak RSS for Live desktop at the midpoint dropped from 50.9 to 46.0 MiB at 1080p and from 25.4 to 22.9 MiB at 720p. Compare timings within pairs because both programs varied across runs.

| Mode | Clip | fps | Ref fps | Ratio | PSNR | SSIM | VMAF |
|---|---|---:|---:|---:|---:|---:|---:|
| Live | camera1080 | 87.8 | 70.9 | 123.8% | +24.0% | +51.8% | +4.8% |
| Live | camera720 | 240.2 | 206.9 | 116.1% | +29.8% | +56.4% | +15.7% |
| Live | game1080 | 125.6 | 99.5 | 126.3% | +47.3% | +59.4% | +36.2% |
| Live | game720 | 277.5 | 270.3 | 102.6% | +33.8% | +40.0% | +31.1% |
| Live | screen1080 | 432.0 | 232.5 | 185.8% | -39.9% | -31.9% | -34.9% |
| Live | screen720 | 619.5 | 599.2 | 103.4% | -42.0% | -34.5% | -38.5% |
| Recording | camera1080 | 75.3 | 50.1 | 150.1% | +44.4% | +66.9% | +12.4% |
| Recording | camera720 | 133.2 | 105.7 | 126.1% | +51.8% | +69.2% | +25.8% |
| Recording | game1080 | 108.4 | 74.5 | 145.6% | +81.4% | +103.7% | +62.9% |
| Recording | game720 | 232.4 | 155.9 | 149.1% | +81.9% | +98.1% | +76.5% |
| Recording | screen1080 | 443.4 | 184.1 | 240.9% | +24.1% | +32.9% | +37.0% |
| Recording | screen720 | 872.6 | 415.0 | 210.3% | +21.3% | +34.0% | +37.2% |

Keep this path opt-in. Live game720 improved on all three metrics, but Recording game1080 VMAF BD-rate stayed above the IP result. On camera1080 only one B picture appeared at CRF 27. More work on anchor prediction and bit allocation is needed even if every B picture were free.

### Can savings on B packets alone reach the target?

Keep every decoded quality point, the selected pictures and the reference curves fixed. In a temporary copy of the quality CSV replace wmedia kbps by `0.004 × (idr_bytes + inter_bytes − b_bytes)` from the corresponding cost row. Run `track_bd` on that copy. For a second comparison use `0.004 × (inter_bytes − b_bytes)`. The factor converts bytes to kbps for exactly two seconds. The table gives SSIM BD-rate. Both hypothetical columns exclude bytes required for decoding and are ineligible for acceptance.

| Mode | Clip | Actual | Free B packets | Free B and IDR packets |
|---|---|---:|---:|---:|
| Live | game1080 | +59.4% | +53.3% | +27.1% |
| Live | camera1080 | +51.8% | +51.5% | +42.1% |
| Recording | game1080 | +103.7% | +85.5% | +57.2% |
| Recording | camera1080 | +66.9% | +66.0% | +56.2% |

At fixed reconstruction, even eliminating both packet classes leaves these inputs above +10%. This calculation bounds direct byte savings only. Changing anchor quality, motion compensation or placement could change later residuals. Prioritize reference P pictures and the cost of coding their residuals. Separately, two bit-exact AQ speed probes used fixed-width column sums or detected flat blocks before computing variance. Neither produced a repeatable speedup on the 720p desktop input. Both were discarded.

## Initial adaptive placement

At `50145ef` only **Live screen1080** cleared the four-point check with this option enabled. No B picture was selected on either desktop clip. The [picture counts](b_cost.csv) include 595 B pictures across 48 encodes. The 48 candidate streams matched independent FFmpeg decoding in display order for all 5,760 frames. A final re-encode reproduced their SHA-256 hashes and all 72 [default hashes](tracks_quality.csv). The x264 quality rows are the original 48 buffered reference runs. Multithreaded ABR can vary, so each timing trial launches x264 again.

The [midpoint measurements](b_screen.csv) and [quality curves](b_quality.csv) yield this [summary](b_summary.csv). IP SSIM is the earlier IDR/P result. All other candidate columns use the opt-in configuration. Each quality column reports BD-rate relative to the fixed x264 reference. Lower is better. The speed ratio uses median whole-process fps from three pairs including startup and drain.

| Mode | Clip | fps | Ref fps | Ratio | IP SSIM | SSIM | PSNR | VMAF |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Live | camera1080 | 123.6 | 88.9 | 138.9% | +50.9% | +51.6% | +23.9% | +4.8% |
| Live | camera720 | 255.5 | 227.8 | 112.2% | +55.9% | +56.3% | +29.7% | +15.7% |
| Live | game1080 | 130.2 | 115.1 | 113.0% | +65.6% | +60.2% | +46.6% | +37.0% |
| Live | game720 | 280.4 | 269.7 | 104.0% | +47.1% | +41.7% | +34.1% | +31.9% |
| Live | screen1080 | 440.1 | 324.0 | 135.8% | -32.0% | -31.9% | -39.9% | -34.9% |
| Live | screen720 | 813.1 | 692.7 | 117.4% | -34.7% | -34.5% | -42.0% | -38.5% |
| Recording | camera1080 | 79.3 | 52.5 | 151.1% | +66.5% | +67.0% | +44.3% | +12.4% |
| Recording | camera720 | 148.5 | 117.3 | 126.6% | +68.8% | +69.3% | +51.8% | +25.8% |
| Recording | game1080 | 112.6 | 80.1 | 140.5% | +123.0% | +112.0% | +85.4% | +67.2% |
| Recording | game720 | 243.0 | 174.2 | 139.5% | +118.3% | +105.6% | +86.2% | +81.9% |
| Recording | screen1080 | 454.5 | 195.5 | 232.5% | +32.6% | +32.9% | +24.1% | +37.0% |
| Recording | screen720 | 896.9 | 413.3 | 217.0% | +33.4% | +34.0% | +21.3% | +37.2% |

All twelve midpoints cleared 60 fps and 95% of the reference. Only the two Live desktop curves passed +10% for every metric. On the [full ladder](b_confirm.csv) the slowest ratio at 1080p was 111.2%. At 720p the 8 Mbps point missed with 635.4 versus 679.4 fps (93.5%). Both measurements include the two-reference configuration even though these clips selected no B pictures.

Live game1080 at 8 Mbps selected 47 B pictures. Actual rates were 7.79 and 8.12 Mbps, PSNR 39.95 and 42.02 dB, CPU seconds per second 1.26 and 1.44, and peak RSS 51 and 223 MiB for wmedia and x264. Recording game1080 at CRF 27 selected 51 B pictures and used 11.67 versus 3.27 Mbps. CRF numbers across encoders do not represent matched quality. The curves integrate over each metric's common range using measured rates.

The initial implementation prices motion vector differences. It picks a forward, backward or averaged prediction by comparing luma errors plus those prices. The disposable picture starts six QP steps above nominal outside CQP. A more permissive placement trial increased Live camera1080 SSIM BD-rate to +60.9%. Requiring motion above eight mean luma levels on both sides limited that clip to at most one B picture per run. Recording game1080 still regressed from +59.9% to +67.2% VMAF BD-rate despite its SSIM improvement.

## Reproduction

Use the [protocol build](tracks_protocol.md#reproduction-on-apple-silicon) at the tested revision. Set D to the input directory. Run one measurement at a time. Keep timing runs separate from quality analysis. The following commands use the same reference quality rows and collect a fresh set of timings.

```sh
B=crates/wmedia_bench
for mode in live recording; do
  python3 "$B/tools/tracks.py" "$mode" quality "$D"/{game,camera,screen}{720,1080}.yuv --tools aq-b --side candidate > "$mode-quality.csv"
  python3 "$B/tools/tracks.py" "$mode" screen "$D"/{game,camera,screen}{720,1080}.yuv --tools aq-b > "$mode-screen.csv"
done
awk -F, 'NR==1 || ($1!="zero" && $4=="reference")' "$B/results/tracks_quality.csv" > quality.csv
awk 'FNR>1' live-quality.csv recording-quality.csv >> quality.csv
awk 'NR==1 || FNR>1' live-screen.csv recording-screen.csv > screen.csv
python3 "$B/tools/tracks.py" live confirm "$D"/screen{720,1080}.yuv --tools aq-b > confirm.csv
python3 "$B/tools/picture_cost.py" quality.csv "$D" --b-frames > costs.csv
python3 "$B/tools/report.py" quality.csv screen.csv
python3 "$B/tools/report.py" quality.csv confirm.csv
```

The cost script counts a B packet when its display index precedes its decode index in this one-picture reorder schedule. B bytes are a subset of inter bytes. The report checks timed wmedia hashes against the decoded sweep. Exclude verification I/O from timing. The raw timing files include encode fps, queue residence and late counts. Peak queue depth was 11 in Live and 41 in Recording. Energy was unavailable.
