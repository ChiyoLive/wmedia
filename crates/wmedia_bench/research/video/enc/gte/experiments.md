# GTE experiments

The Geometric Tensor Encoder line asks whether shared information between pictures can predict which decisions are worth their bits. The plan and the ideas behind it are in [RESEARCH.md](../../../../../wmedia_h264_enc/RESEARCH.md). This note records what each finished step showed.

**Outcome so far:** no geometric feature beat a simpler control, and no default changed. The replay tools live on the local branch `research/gte-h264`. Trial patches are not kept here.

All steps after the first use four development clips at 1080p (EXVS, Ananta, Ohka Art, Shaka Driving) with Live settings: 8 Mbps, one second of buffer, ten future pictures, four workers and four slices on an Apple M1. Validation and test clips stay sealed.

| Step | Question | Answer |
|---|---|---|
| GTE-0 | Does QP variation help beyond the best constant QP? | Slightly, in half of a small synthetic test |
| R1 | Does the convex hull of motion paths rank blocks better? | No, 0 of 4 clips |
| R2 | Does reconstruction error rank blocks better? | No, 1 of 4 clips |
| R3 | Does residual correlation find useful second references? | No, plain SAD was best on all 4 |
| R4 | Do low-rank motion fits give better search starts? | No, the temporal path was better |
| R5 | Do SAD lower bounds save time? | No, exact but not faster |
| R6 | Do finer B decisions help natural Live streams? | Too few B pictures to matter |
| R6.1 | Can a preview choose B pictures better? | No, but it led to buffer recovery |

## GTE-0: QP over a short window

- **Problem:** If a uniform QP is already optimal, smarter allocation has nothing to gain.
- **Idea:** Encode every combination of three QPs over four pictures of a small synthetic sequence, and compare with the best constant QP.
- **Result:** Three of six cases improved, by 0.06% to 1.2%. A cheaper beam search never beat the uniform QP.
- **Status:** Kept as a reason to always compare with a uniform control. Two synthetic textures prove nothing about real video.

## R1: ranking blocks by geometry

- **Problem:** The lookahead estimates which blocks later pictures depend on. The estimate is crude.
- **Idea:** Follow motion paths, take the convex hull of their end points and add its half-perimeter as a feature. Test 512 blocks by lowering the QP of each one alone and encoding the result.
- **Result:** The feature equalled the largest displacement in 464 of 512 cases. It beat all controls on no clip.
- **Status:** Rejected.

Of the 512 changes, 91 saved cost, 273 changed nothing and 148 lost. Improving a single block is a gamble even when the lookahead likes it.

## R2: ranking blocks by reconstruction error

- **Problem:** The lookahead compares source pictures, but the encoder predicts from damaged reconstructions.
- **Idea:** Predict each future block from both the original and the reconstructed reference. The difference estimates how much damage spreads.
- **Result:** Better than all four controls only on Ohka Art. It lost heavily on EXVS.
- **Status:** Rejected. The total error and the part that one QP step can repair are different quantities.

## R3: the value of a second reference

- **Problem:** Searching both references for each B block costs time. Can the useful blocks be found first?
- **Idea:** Encode each block with only the past, only the future, or both. Then try to predict the gain from residual correlation.
- **Result:** Both references helped on average on every clip. Against the better single direction, using both won 151 times and lost 132 times. The plain SAD improvement predicted the gain best.
- **Status:** Correlation rejected. The comparison showed that direction decisions are often wrong, which led to R6.

## R4: starting points for motion search

- **Problem:** The search finds the best integer vector in only 79.3% of the blocks.
- **Idea:** Compare extra starting points under a fixed budget of 24 evaluations: the temporal path from the lookahead, medians and a low-rank fit of the neighbourhood.
- **Result:** The temporal path raised the hit rate to 80.2% and ranked first on three clips. In full encodes only EXVS improved (+0.19 dB). The low-rank fit cleared the simpler starts on no clip.
- **Status:** Low-rank fit rejected. The later use of lookahead vectors is described in [motion search](../common/motion_search.md#vectors-from-the-lookahead).

## R5: pruning with SAD bounds

- **Problem:** Most integer candidates lose, yet all of their pixels are compared.
- **Idea:** Compute half of the rows first and stop when even that sum is too large.
- **Result:** 23.8% of the batches stopped early, and the stream stayed identical. Speed changed by −0.4%.
- **Status:** Rejected. The NEON kernel is so fast that the extra branch costs as much as it saves.

## R6: direction and QP of B pictures

- **Problem:** R3 showed wrong direction choices in B blocks.
- **Idea:** Reconstruct the forward, backward and averaged prediction and choose by real cost. Test it together with a smaller QP offset for B pictures and structural distortion.
- **Result:** In fixed windows, whole B pictures needed 5% to 20% fewer bits on all four clips. In natural Live streams nothing passed, because Ananta and Ohka Art never used a B picture and Shaka Driving used 29 in 600 at 8 Mbps.
- **Status:** Not adopted in this form. The same idea returned later in Recording and with more B pictures, see [comparing several complete candidates](../common/b_pictures.md#comparing-several-complete-candidates).

The replay also tested whether a P picture should be finer because a B picture depends on it. This changed 5 of 32 decisions, and almost all of the gain came from EXVS.

## R6.1: choosing B pictures and recovering the buffer

- **Problem:** R6 was limited by how rarely Live uses B pictures.
- **Idea:** Choose between two P pictures and a B-P pair by comparing three small source pictures.
- **Result:** It chose the pair for all eight Shaka Driving windows, and all eight were wrong. BD-rate rose by 0.5% to 1.6% there.
- **Status:** Rejected.

EXVS at 2 Mbps ran out of buffer credit in every version. Encoding one more attempt with a low-credit skip policy cut that packet from about 22 kB to 3 kB. This became the opt-in `VbvSkip::after_overflow`.

## Lessons

1. Always include a cheap control. The simplest feature won or tied in most steps.
2. Gains in fixed windows do not carry over to natural streams when the decision rarely occurs.
3. Judge a decision by the whole dependent window, not by the block alone. Entropy contexts and neighbouring blocks change too.
