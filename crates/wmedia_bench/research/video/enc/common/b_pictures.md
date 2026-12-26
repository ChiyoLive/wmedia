# B pictures and references

Where B pictures go, how they predict, and which pictures they refer to. Unless stated otherwise, BD-rates compare with x264 veryfast (Live) or medium (Recording). Negative values save bits. ZeroLatency has no B pictures.

## Current design

Live and Recording use up to three B pictures between anchors, with a reference B in the middle. Groups become shorter when motion estimates are unreliable.

## Placing the pictures

### Selecting a policy at an IDR

One group length rule gave up too much detail on uneven motion and spent too much on nearly identical pictures. The buffered presets can use completed prediction errors, their variation and motion across the whole group. The decision stops at an input control or cut. It commits with the IDR and needs no extra pictures.

- Live ABR with at least a second of buffer, no extra peak limit and no time budget checks eight transitions. Steady motion can use a full group, unless the projected change reaches the large-step limit. Searching all B pictures more thoroughly was too slow. Restricting that search to nominal QP 24 through 36 kept the quality gain on the camera clips.
- Recording CRF checks up to 24 transitions. For variable motion, compare the feasible distances on a common horizon. Defer the longer-distance costs until that comparison actually runs. Applying it to every picture hurt both games and one camera clip.
- In a sequence of holds and small updates, spend less on intervening P pictures. When earlier poses recur, automatic references can retain four P anchors and use disposable repeats. A long hold refreshes the reference before picture order count can become ambiguous. Explicit dual references keep their limit and can still use the other decisions.

### Combining skipped B slices

Independent slice headers are costly on almost unchanged desktop pictures. In a fully skipped spatial direct B slice, the first block infers the first reference and zero motion in both lists. The same predictor follows inductively for the remaining blocks. Neighbouring slices with this property can share one header and a newly coded run of skip flags. Keep the boundary whenever temporal direct prediction is available. The encoder still reconstructs each band independently.

In the 16-slice Recording test this reduced the 720p screen SSIM BD-rate from +18.49% to +10.45%. Preserving local contrast in qualifying quiet scenes brought it to +8.94%. Decoding cropped 8- and 16-slice streams in FFmpeg confirmed the reconstruction.

### One disposable B picture

- **Problem:** The IDR/P encoder missed SSIM by 45% to 120% on games.
- **Idea:** Insert one B picture between two anchors when both sides move. Charge for motion vectors and for the prediction direction, and code it at a coarser QP.
- **Result:** Game SSIM improved by about 5 to 22 points. Camera clips barely changed. Even free B packets could not have closed the remaining gap, which pointed to the anchors instead.
- **Status:** Replaced by the adaptive pyramid below.

### Choosing group lengths by cost

- **Problem:** Picking groups greedily, with more B pictures allowed, hurt camera clips.
- **Idea:** Estimate the motion cost for each distance on a sparse grid, then choose the groups across the lookahead with dynamic programming.
- **Result:** With up to three B pictures the 720p camera SSIM gap fell from +59% to +36%. One B picture still won on both 720p motion clips at that stage.
- **Status:** Optional (`B_ANCHORS`). The preset takes the longest eligible group instead (`B_FULL_SPAN`).

### An adaptive pyramid

- **Problem:** Fixed three-B groups fail when motion breaks down. Fixed one-B groups waste bits on calm scenes.
- **Idea:** Allow three B pictures with a reference in the middle. Shorten to two, one or none when the lookahead loses track of the motion, checking each step and the whole path.
- **Result:** Together with frame scheduling, search and allocation changes, median Recording BD-rates improved by 12% to 19% over mac-dev3 and Live by 7% to 10%.
- **Status:** Adopted (`B_PYRAMID=2,adaptive`, `B_PAN=6,24,12,48`, `B_SPARSE_GROUPS`).

### Recording falls back to the midpoint

- **Problem:** The longest groups still failed on fast tracks.
- **Idea:** When support for the motion is lost, move the P picture from step four to step two.
- **Result:** Both Shaka windows and Dream 590 improved on all metrics, SSIM by 1.3 to 4.1 points. The median cost was 1.7% of speed.
- **Status:** Adopted in Recording. Live falls back to two B pictures.

### Seven B pictures

Median VMAF improved from +13.2% to +10.9%, but PSNR and SSIM got worse. Rejected.

## Sharing bits between anchors and B pictures

| Idea | Outcome | Status |
|---|---|---|
| Finer QP for the first IDR of a moving GOP | Recording game SSIM gap from +65% to +52% | Replaced by temporal allocation |
| Alternate finer and coarser paired P pictures | Another 4 points on games, 7 points worse on camera | Limited to moving GOPs without the pyramid |
| Smaller B offset at fine nominal QP in Live | Camera SSIM better by 1.1 and 3.1 points | Adopted (`LIVE_MIDPOINT`) |
| Spend more on every B picture | Camera SSIM worse by 4 to 7 points | Rejected |
| Large B offset of +12 | Lost PSNR and VMAF against +9 | Rejected |

The preset now uses small offsets: 4 in Live and 5 in Recording.

## Predicting a B block

### Temporal and spatial direct

- **Problem:** Direct blocks can infer motion from their neighbours or from the future anchor. The slice header fixes one rule for the whole slice. Cameras prefer the temporal rule at coarse QP, games the spatial one.
- **Idea:** Use temporal direct only from QP 36, and only if at least 35% of the future band has short, uniform motion. Always test the full spatial prediction even if other searches preferred different vectors.
- **Result:** Recording improved on all camera and game clips by up to 2.7 points of SSIM. In Live it helped cameras by 6 to 9 points when it was the only B tool.
- **Status:** The spatial probe is adopted (`B_SPATIAL_PROBE`). Temporal direct stays optional (`B_TEMPORAL`), since the pyramid took its place.

### Partitions

- **Problem:** One vector per B block misses object edges.
- **Idea:** Split a costly block into 16×8, 8×16 or 8×8 and pick the past, the future or their average for each part.
- **Result:** Choosing by motion cost alone made SSIM worse. Choosing by reconstruction and CABAC cost improved it. The gain is small, about 0.1 points on the 720p game.
- **Status:** Adopted with the reconstructed comparison (`B_PARTITION`).

### Coupled search on pans

- **Problem:** Independent searches in the two directions cost time and can disagree on a steady pan.
- **Idea:** When the spatial and temporal predictions agree with a coherent pan, reuse one motion estimate scaled by time for both directions.
- **Result:** Shields ran 21% faster at 8 Mbps. The four windows checked kept passing quality. Other clips gained less.
- **Status:** Adopted in Live (`INTER_SEARCH=coupled`).

### Comparing several complete candidates

- **Problem:** Only one alternative was reconstructed for each expensive B block, so a split could prevent a better intra prediction from being tried.
- **Idea:** Reconstruct several candidates, including Intra8×8 and Intra16×16, and choose by real cost. Drop a kind of trial for a while when it rarely wins.
- **Result:** Part of the step from 8 to 9 passing Recording clips and from 8 to 11 in Live. See [mac-dev4](../mac/acceptance.md).
- **Status:** Adopted (`B_CHALLENGERS`, `all` in Recording and `intra` in Live).

### Trying all pairs of vectors

Testing every combination of the vectors visited in both directions gave 0.2 points on one camera and lost 0.5 on a game. Rejected.

## References

- **Second P reference.** It pays off once the older picture has its own search threshold. See [motion search](motion_search.md#a-second-older-reference). Raising x264 from one to three references closed about 6 points of SSIM, so references alone cannot explain a large gap.
- **Dependency weights along the coded order.** Passing importance through the scheduled group instead of the display order improved VMAF on one camera and worsened SSIM on others. Optional and off.
- **Lookahead with skipped pictures.** Projecting the cost of a B picture between two anchors in the lookahead gave mixed results for extra searches. Rejected.
- **Soft time limits.** Lowering the search cap from measured time changes the bitstream from run to run. Not used in presets.
