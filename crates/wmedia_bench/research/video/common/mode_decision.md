# Mode decision and quantization

How the encoder chooses between skip, inter and intra, and how it rounds coefficients. BD-rates compare with x264 (Live veryfast, Recording medium) or OpenH264 (ZeroLatency). Negative values save bits.

## Real cost instead of estimates

### Reconstruct the best candidates

- **Problem:** SATD estimates pick the wrong mode when two candidates are close.
- **Idea:** Reconstruct up to two complete macroblocks. Compare the squared error of all three planes plus the CABAC bits read from the arithmetic coder, then restore the coder state.
- **Result:** All 36 BD-rates improved, together with directional intra prediction and spatial direct.
- **Status:** Adopted in Live and Recording (`rdo`).

### Skip against coded

- **Problem:** The early skip test cannot tell whether a coded block would be worth its bits.
- **Idea:** After the motion search, compare P_Skip with the chosen block using reconstructed samples and real bits. A limit on the error of each plane protects chroma.
- **Status:** Adopted (`SKIP_RDO`), from QP 36 in Live and QP 20 in Recording. Loosening the early skip test instead raised one Recording clip to +115% and was rejected.

### More candidates where they win

Extra trials cost time and rarely win. Live runs them only next to blocks that are already intra (`INTRA_CLUSTERS`). SATD estimates discard trials that almost never win. Adopted in `mac-dev4`.

## Intra prediction

### Notice newly exposed areas

- **Problem:** ZeroLatency almost never tried intra in moving clips. OpenH264 coded 20% of the blocks of one camera clip as intra, wmedia 0.3%.
- **Idea:** Before the full search, compare the inter cost with a cheap estimate: the SATD of each 8×8 region around its own mean, plus 12 bits.
- **Result:** ZeroLatency passed 27 instead of 21 of 31 clips. Dream 1080 went from +62% to +2% SSIM. A fast Live game went from +113% to +22%.
- **Status:** Adopted in all modes (`INTRA_PROBE`). At first it hurt one regular game in Live, so it ran only on strong changes. Comparing actual CABAC bits (`rdo`) allowed it everywhere.

### Six more directions

- **Problem:** Baseline used only DC, vertical and horizontal Intra4×4.
- **Idea:** Try the six diagonal directions on reconstructed edges.
- **Result:** Median BD-rates improved by 2.4 to 3.0 points. 29 of 31 clips passed.
- **Status:** Adopted (`angles`).

### Rank directions by Hadamard cost

- **Idea:** Order intra directions by SATD instead of SAD and charge three units for a mode that differs from the predicted one.
- **Result:** Live improved PSNR and SSIM on all ten clips, SSIM by up to 1.7 points on cameras, for 1% to 3% more CPU. Two screen clips lost up to 1 point in Recording at first.
- **Status:** Adopted in Live and Recording (`INTRA_SATD`).

### Intra16×16 for CAVLC

Smooth blocks in ZeroLatency now use Intra16×16, which avoids sixteen separate modes. Adopted (`CAVLC_I16`).

## Coefficient rounding

### Trellis on P pictures

- **Problem:** Rounding each coefficient alone ignores what it costs in CABAC.
- **Idea:** For each block compare zero, the nearest level and the next smaller one, and choose where the last coefficient ends. Keep the CABAC probabilities fixed inside the block.
- **Result:** Recording medians improved by 1.1 to 2.4 points. In Live SSIM changed little, one clip lost 6.5 points and CPU rose by up to 9%.
- **Status:** Adopted in Recording for 8×8 and 4×4 (`INTER8_RATE`, `INTER4_TRELLIS`), with a lower weight in flat regions.

### Trellis on intra and B blocks

Adding intra luma and B blocks to the first version gave only 0.1 points of VMAF and hurt some clips. With the later allocation and pyramid it was adopted: intra in both modes (`INTRA_TRELLIS`), B pictures in Recording (`B_TRELLIS`).

### Lowering the last 4×4 coefficients

- **Idea:** Try reducing each of the last four levels by one. Because the inverse transform is linear, the new reconstruction is the old one plus a table entry.
- **Result:** The table made the search 1.6 times faster than a full reconstruction, but the metrics disagreed on four of six clips and the whole encoder did not change measurably.
- **Status:** Rejected. The full trellis covers it.

### Other rounding rules

| Idea | Outcome |
|---|---|
| Larger rounding offset for 8×8 AC | Camera SSIM worse, up to +49% |
| Scaling matrices, deblocking offsets | Worse, or a gain below 0.02 points |
| Stronger spatial AQ on slices with sustained contrast | Adopted in Live (`CONTRAST_AQ`) |
| Stronger spatial AQ everywhere | One screen clip passed SSIM but lost VMAF. Rejected |

## Price of motion vectors

Halving the vector price helped 720p and hurt 1080p. Doubling it broke the buffer limit at low rates. The full price stays in Live and Recording. ZeroLatency uses a lower one (`P_VECTOR_RATE=10`).

## Fast paths

- ZeroLatency checks the quantized residual of a block in a stationary run before searching. Nothing is searched if it is empty (`RESIDUAL_SKIP`). Adopted.
- A single-slice encoder used to take a different, much weaker search. It now shares the policy of the multi-slice path, which saved 2% to 69% on the three clips checked.

## Which tools matter in x264

Black-box runs with one x264 medium option disabled, median over ten clips:

| Disabled | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| Macroblock tree | +12.9% | +12.8% | +10.6% |
| Deblocking | +5.8% | +11.8% | +0.1% |
| Fine motion search | +4.6% | +6.7% | +7.2% |

Weighted prediction had a small effect. This ranking put temporal allocation and motion search first. The numbers do not predict the gain in another encoder.
