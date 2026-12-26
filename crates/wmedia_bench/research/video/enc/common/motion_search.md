# Motion search

How P and B pictures find their vectors, and how much time each block may spend. Unless stated otherwise, BD-rates compare with x264 veryfast (Live), x264 medium (Recording), x264 veryfast with the zerolatency tune (ZeroLatency High) or OpenH264 (ZeroLatency Baseline). Negative values save bits.

## Where the search starts

### Neighbours and the previous vector field

- **Problem:** The median predictor often points at the still background when only one neighbour belongs to a moving object.
- **Idea:** After a poor first match, also start from the left, top and top-right vectors, and from the right and lower blocks of the previous picture. Try the same vectors on 16×8, 8×16 and 8×8 partitions, because a vector that loses on the whole block can win on a part.
- **Result:** All 36 buffered BD-rates improved. The SSIM gap of a 1080p game fell from +65.6% to +45.7%.
- **Status:** Adopted.

### Vectors from the lookahead

- **Problem:** Long motion is out of reach of a local search.
- **Idea:** Reuse the vectors the lookahead already found on its reduced picture as extra starting points.
- **Result:** Recording SSIM improved by 0.7 to 4 points on three moving clips.
- **Status:** Adopted in Live and Recording (`TEMPORAL_SEED`).

### Fast horizontal motion without lookahead

- **Problem:** The 48-pixel horizontal limit in ZeroLatency High ruled out a match even when the entire background moved together.
- **Idea:** Reuse the horizontal part of Recording's translation search on quarter-size luma from the current and last successfully encoded inputs. Try one distinct nonzero vector after the strip hint. Let nominated horizontal vectors reach 512 pixels. Keep the vertical band, local refinement budget and immediate output unchanged.
- **Result:** On 10 regression and 38 development clips, 44 passed quality against x264 veryfast with the zerolatency tune in both runs. On the original four points, 46 clips had a shared SSIM interval across x264 and both builds. The median change in rate at equal SSIM was zero. Freedoom saved 5.02%, Zero AD saved 3.86% and Circus 720 cost 0.62%. In three alternating rounds on the six fixed clips at four points, throughput fell by 3.49% on AMD EPYC and 2.85% on Google Axion (eight vCPUs each).
- **Diagnostic:** Move a 720p crop back and forth across one 1080p frame of Freedoom or Motorcycle for 60 frames. At 128 pixels per frame and a 4 Mbps target, throughput rose from 175 to 412 fps and from 158 to 298 fps on EPYC. At 16 pixels per frame all eight streams were unchanged and throughput fell by 4% to 7% at the same target. These synthetic sequences are outside the 48-clip count.
- **Status:** Enabled for ZeroLatency High in the candidate. In nine alternating rounds on the five new speed misses, Glass Half, Shields and Circus 720 still fell below 0.90 times x264 on EPYC. Ananta and Not Broken cleared the limit. The speed cost on pictures with little horizontal motion led to the checks below.

### Cost of checking for a pan

ZeroLatency High pays for a preview on every input. Once the stillness check fails, a 720p picture can require 193 × 13 horizontal candidates, each visiting up to 32 scattered samples. The previous search stopped a candidate as soon as it could no longer enter the shortlist.

The new search accumulates all horizontal offsets for one sample and one vertical displacement at a time. This reads consecutive pixels and uses at most 386 bytes of row scores. Visit the completed scores in scan order, with the original strict cutoff for ties. Keep the early exit on the vertical search, which has just one candidate per row. The preview reuses its allocation without clearing it and loads each four-pixel cell as a unit before averaging the central pixels.

On Windows with a Core i5-13400F and Rust 1.100.1 (release, thin LTO), we compared the two wmedia implementations in the same process. We alternated their order over five rounds of 64 calls on eight synthetic 720p frames in memory. For a 16-pixel step the median horizontal search time fell from 304 to 9.3 µs and the complete preview and pan check from 389 to 39 µs. On still frames the complete check fell from 36 to 24 µs. These times exclude the rest of the encoder. We kept both changes. The two implementations returned identical displacements and savings on both axes for 1,200 additional pairs including narrow previews and repeating textures.

ZeroLatency High can also omit preview cells outside the reach of all 128 samples. Cache one span per row, rounded out to whole macroblocks. This covers 91.8% of the cells at 720p, 79.0% at 1080p and 55.7% at 2160p. The 2160p measurements exercise the preview alone, beyond the encoder's current picture size limit. The extra table takes 4,352 bytes at 1080p on a 64-bit target. The two preview allocations keep their original size. Buffered modes still need complete images for block matching.

We kept the spans. Against the row search with complete previews on the same i5, two runs pinned to different cores reduced the complete still-frame check by 21–24% at 1080p and 19–35% at 2160p (median paired times, seven alternating rounds of 128 calls). At 720p the effect on preview time was small compared with timing variation. We also tried checking all 49 nearby offsets before the coarse search. That shortened an exact four-pixel step but added work on scene changes and longer moves, so we kept the original check after the shortlist.

The narrower early check tests only the six horizontal steps of ±4, ±8 and ±12 pixels. The final nearby-match threshold is at least 256, even when the distant match has zero error. If one of these steps costs strictly less than 256 over all 128 samples, the final test would reject every distant match. At equality the full search still runs. Each probe stops as soon as the sum reaches 256. The 49-offset check remains in place after the shortlist.

ZeroLatency High reuses a 128-entry grid of positions and sample values, costing 2,048 bytes on a 64-bit target plus the vector header. Each P picture refreshes the values at those positions. In the coarse horizontal search each pair of errors sums to at most 128 after clipping, so two samples can share a widening addition without changing any score.

With several slices and workers the search reads the current 128 centre averages directly from luma. The previous preview already contains all the cells the search can reach. Each slice builds its rows of the next preview before coding, using the boundaries chosen for this picture. The first attempt owns these writes. An encoder retry reuses the estimate, and only acceptance advances history. This keeps the single-input-slot contract and does not add a task, lock or frame. A single worker or slice uses the serial preview.

On Windows with a Ryzen 7 6800H and eight workers, moving the next preview to a separate concurrent task slowed ZeroLatency High by 4.96% relative to the serial row-span implementation over the six fixed inputs. We discarded it. Splitting the work among the existing slices gained 1.25% over the cached serial search in eight alternating rounds. A second comparison with the same sparse strip change on both sides gained 1.69%. At four workers the two estimates were 0.35% and 0.90%, with more variation between clips. We kept the slice implementation. Batching sparse strip scores separately gained 0.37% in one comparison and lost 0.08% once the grid cache was present. We left the strip code alone.

### Game camera motion

- **Problem:** Game footage covers very different camera paths. A vehicle can move quickly while the player and most of the background move little from side to side. The original 16 game and composite clips also include several windows and resolutions of the same work.
- **Idea:** Freeze [12 additional development windows from eight games](../../../../datasets/README.md#game-camera-motion) before encoding. Inspect previews and sample adjacent frame pairs every 12 frames to find camera turns, scrolling, combat and calmer comparisons. Use all 599 adjacent pairs in each locked window for the measurements below. The selection deliberately favours motion, so it cannot estimate how often users encounter it.
- **Motion check:** On source luma reduced fourfold by area averaging, sample a 6×4 grid at interior sevenths and fifths. Match each 12×12 patch by zero-mean normalized correlation within ±112 columns and ±48 rows of the reduced image. Discard patches with standard deviation below 5, correlation below 0.70 or a margin below 0.04 over the best match outside a 5×5 neighbourhood of the peak. Convert shifts to original pixels. For each shift (x, y) group matches within max(8, 0.20 × |x|) horizontally and max(8, 0.12 × |x|) vertically. Use the median horizontal component of the largest group with at least four matches spanning at least two rows and two columns. Keep unsupported pairs in the denominator and report coverage separately.
- **Coverage:** The grid supported 4,856 of 5,864 original pairs and 6,655 of 7,188 new ones. Respectively 12 and 226 exceeded 48 horizontal pixels, 5 and 89 exceeded 96, and 4 and 38 exceeded 128. Independently replaying the encoder's horizontal estimator on the source pairs gave 37 and 186 proposals beyond 48 pixels before IDR suppression. Neither measure counts how many blocks finally chose that vector.
- **Result:** We compared ZeroLatency High before and after the horizontal search change at 2, 4, 8 and 16 Mbps. Across the quality interval shared by both builds and x264 veryfast with the zerolatency tune, median BD-rate changes were −1.69% for PSNR, −2.00% for SSIM and −2.08% for VMAF. All eight windows with a measured shift above 48 pixels improved on all three metrics. Median SSIM savings were 3.24% on those eight and 0.09% on the other four. CS:GO turns saved 5.14% and CarX drifting saved 0.25%. Both builds passed quality on 10 of 12 windows. Against x264, the SSIM BD-rate gap narrowed from +24.10% to +14.93% on GTA V turns and from +13.08% to +12.13% on EXVS.
- **Speed:** Three alternating rounds per point on GCP AMD EPYC 7B13 (8 vCPUs, 8 workers and 8 slices, x264 automatic threads). The geometric mean throughput ratio to x264 fell from 0.9323 to 0.9193 (−1.40% relative). Both builds cleared 0.90× at 32 of 48 points and passed quality and all four speed points on 4 of 12 windows. CS:GO turns gained a passing point at 4 Mbps and the steadier CS:GO window lost one at the same rate.
- **Status:** Keep these windows in development. The comparison covers both the extra seed and the wider horizontal search range. On the four windows without measured shifts above 48 pixels, throughput fell by 2.13%. Reducing that cost remains open.

### Long vertical scrolls

- **Problem:** A desktop capture scrolled by 57 to 228 pixels per picture. The strip search covered 48, so the encoder spent most bits on intra blocks.
- **Idea:** Let the strip search reach 256 pixels, and do less work on bands that are still or move as one.
- **Result:** On that capture SSIM BD-rate went from +118% to −22%. All four speed points passed.
- **Status:** Adopted in Live (`SCROLL`).

### Long vertical scrolls with immediate output

A horizontal search can find a plausible patch of texture during a fast vertical scroll. Restricting the scroll search to pictures without a pan left four of nine synthetic scrolls above the 10% BD-rate limit in at least one metric. Testing only the vertical edge of the pan search still missed many displacements.

ZeroLatency High now keeps a pan that halves the sampled error. For weaker evidence it searches the current luma plane in reverse from 128 samples of the last filtered centre slice. It tries both signs, from 25 rows up to the smaller of 256 rows and one third of the height. The winner must cost less than 40% of the unshifted error. Before replacing a nonzero pan, the same comparison must succeed on 128 samples over the full overlap. A diagonal motion test exposed the need for that second check. Tightening the centre threshold alone lost real scrolls on a low-rate screen capture.

Only a confirmed scroll extends the filtered reference margins across slices. A retry starts from committed rows. The normal block search still prices the vector. This uses the existing picture slots and keeps immediate output. It applies to the preset motion policy with one active reference, RDO and no time budget.

For the diagnostic, move a 1280×720 crop back and forth vertically over frame 59 (zero based) of each fixed 1080p input for 120 frames at 60 Hz. Use steps of 64, 128 and 192 rows and targets of 1, 2, 4 and 8 Mbps. With eight workers and eight slices, all nine curves passed against x264 veryfast with the zerolatency tune. The least favourable result across the three metrics was −37.69% for SSIM. These repeated crops favour a single exact translation. They are separate from the regression inputs.

### Unrounded predictors at coarse QP

- **Problem:** At low rates coefficients take only about 10% of the bytes. The rest is motion, flags and headers. A zero neighbour can also force P_Skip to zero when the real motion is fractional.
- **Idea:** From QP 36, keep the unrounded predictor as a candidate since it costs almost nothing to signal. Compare P_Skip with the coded block using reconstructed samples and the real CABAC state.
- **Result:** SSIM improved by 0.2 to 1.7 points on camera and game clips. One game gained 1.6 dB at 1 Mbps.
- **Status:** Adopted (`ZERO_MVD_QP`, `SKIP_RDO`).

### A second, older reference

- **Problem:** A good match in the latest picture stopped the search before it tried the older one. Uncovered backgrounds and repeating textures often match the older picture better.
- **Idea:** Give the older reference its own, lower threshold. Start from its predictor, zero, the continued motion and the current vector. Let reconstruction and CABAC cost decide.
- **Result:** Recording improved on all six clips and all three metrics, by up to 3.3 points of SSIM, for up to 6% of speed. Demanding a predicted saving of 10% first removed the gain.
- **Status:** Adopted in Recording (`OLDER_SEARCH`). Not in Live, where CDEF Dance lost its speed margin.

## How candidates are compared

### RMS error on pictures that others depend on

- **Problem:** At low rates about two thirds of the excess SSIM loss was in nearly flat areas. A small constant error looks cheap to a Hadamard cost, no coefficient corrects it, and the next B picture inherits it.
- **Idea:** Compare candidates by the root mean square error of each 8×8 quadrant on P pictures that serve as future anchors, and on B pictures.
- **Result:** The two camera clips went from about +15% and +20% to +9.8% on SSIM. This took fixed Live quality from four to six clips out of six. It cost 14% to 18% of speed on those cameras.
- **Status:** Adopted (`PAIRED_RMS`), together with the next item.

### Cheaper costs at fine QP

- **Problem:** The RMS cost made the highest rates too slow.
- **Idea:** Below QP 26 the residual can correct a prediction error, so return to SATD on P and SAD on B, and give the B picture a finer QP instead.
- **Result:** Recovered 17% to 23% of speed at the highest camera rates, with slightly better SSIM.
- **Status:** Adopted in Live (`LIVE_MIDPOINT`).

### Costs that did not help

| Idea | Outcome |
|---|---|
| 8×8 Hadamard in the P search | SSIM worse by about 1 point |
| SAD instead of SATD from QP 32 | Camera SSIM about 15% to 17% instead of about 10% |
| Drop weak 8×8 residuals by an estimated bit price | Smaller SSIM gaps, but worse VMAF on all four clips |
| Weight AC error by local contrast | 1.8 points on one Live clip, nothing in Recording |

## How long the search runs

### Search longer in Live and Recording

- **Problem:** One threshold stopped the full-pixel search, the fractional refinement and the later contest between predictions.
- **Idea:** Tighten that exit threshold to about a third.
- **Result:** Recording improved on every clip, median SSIM by 3.4 points. Live improved on 30 of 31 clips by about 2 points.
- **Status:** Adopted (`SEARCH=4,16,180`).

### Search longer only on future anchors

- **Problem:** Searching longer on every P picture from QP 34 cost 22% of speed on Zero AD.
- **Idea:** Do so only when the P picture will also predict earlier B pictures.
- **Result:** Kept the 2-point SSIM gain on camera clips. All 44 speed points passed.
- **Status:** Adopted (`PAIRED_SEARCH_QP`, now from QP 32).

### Search less in ZeroLatency

Real-time encoding needed roughly twice the speed. These steps closed the gap while all six quality curves kept passing.

| Idea | Effect | Status |
|---|---|---|
| Accept a larger skip error for moving blocks when the 4×4 error sums stay small | Camera 1080 SSIM from +9.2% to +7.9%, with about 7% fewer instructions | Adopted (`MOVING_SKIP`) |
| Detect quiet bands from exact matches, then lower the search budget | Screen clips from 0.61 to over 1.1 of OpenH264 | Adopted (`QUIET=64`) |
| Combine the best horizontal and vertical offsets of a staggered SAD grid, then verify in full | 3% less CPU on camera | Adopted (`PROJECTED`) |
| Search a quadrant only if its cost stands out from the others | Same quality with fewer trials | Adopted (`PARTITION_PROBE`) |
| Reject partitions by a lower bound on their cost | About 4% fewer instructions, same bitstream | Adopted |
| Shorten the search by slice QP | 15% to 38% faster at high camera rates. Camera 1080 came within 0.2 points of the SSIM limit | Optional (`FAST_SEARCH_QP`) |
| Skip the large diamond steps when the first match is good | Under 2% fewer instructions | Rejected |
| Skip the search if the predicted vector leaves no residual | Lost up to 1.4 dB. An empty residual does not rule out a better match | Rejected |

## When motion should end a B group

A step in which more than 6% of the blocks move over eight pixels can shorten the B group. This cut Recording SSIM on Freedoom from +104% to +62%, but hurt the scrolling maze of Pac-Man 256. A plain cutoff is therefore not enough. The later version adds limits on the whole path (`B_PAN`). See [B pictures](b_pictures.md).
