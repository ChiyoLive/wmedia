# Scene changes, still pictures and GOP length

BD-rates compare with x264 veryfast (Live) or medium (Recording). Negative values save bits.

## Finding a cut

### Histograms are not enough

- **Problem:** The detector needed both a different brightness histogram and a large pixel difference. Two scenes with similar brightness slipped through. The first picture of the new scene was then coded as a B picture with a coarse QP and looked bad for one frame, while the average hid it.
- **Idea:** Also accept a sudden layout change, when the step is large, at least twice the step before and three times the step after. Reject brightness shifts, short translations and single-frame flashes.
- **Result:** On a film excerpt all five missed cuts were found. The worst frame rose from VMAF 71.6 to 84.9 at CRF 27 and from 54.9 to 73.6 at CRF 32, for under 1% more bits.
- **Status:** Adopted in Recording. Fast edits, dissolves and large pans still need separate tests.

### Cuts in Live

- **Problem:** On Zero AD two IDRs took almost 60% of the stream, and P pictures were predicted across abrupt changes.
- **Idea:** Start an IDR when a large change is followed by a stable picture. Never let a B group cross a large step. Raise the QP of a P picture between two large changes.
- **Result:** Zero AD SSIM fell from +52% to +28%, Ananta from +62% to +37%. Other clips moved by less than 1 point.
- **Status:** Adopted (`LIVE_TRANSITIONS`). The later `credit` form skips the QP increase when enough buffer remains.

## Still pictures

- **Problem:** At coarse QP, reconstruction error made still areas look as if they had changed. Zero AD spent its near-static opening on full searches.
- **Idea:** After several near-identical source pictures and with low buffer credit, allow 40 instead of 5 differing samples per 256 in a band. Every skip still checks all three planes.
- **Result:** 32% faster at 2 Mbps with slightly better quality.
- **Status:** Adopted (`LIVE_STILL_MISSES`). Without the credit condition it changed half of all streams and lost up to 1.2 points of SSIM.

## GOP length

- **Problem:** A limit of 60 frames means one second at 60 fps and two seconds at 30 fps.
- **Idea:** Set the limit by time: two seconds for ZeroLatency and Live, four seconds for Recording.
- **Result:** Recording files shrank by about 9.5% at the same CRF, since IDRs fell from 26% to 11% of the bytes. The other pictures grew by 3%. x264 gained more from the change, so the gap to it widened on six of seven long clips. That result showed how much weaker the long-range prediction was at the time.
- **Status:** Adopted in the test protocol and the CLI.

A scene change does not always need an IDR. On Dream 590 it was better to end the B group and continue with a P picture. This was checked at a single operating point only.
