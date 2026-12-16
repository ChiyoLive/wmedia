# GTE-6 matched directions and the value of a dependent picture

The [Live screen](README.md) lets rate control choose when to use a B.
To separate availability from the cost of a choice, reuse the 32
[paired R3 windows](../sharing/README.md) and all 512 locations. After
the byte-verified prefix through anchor t, encode a new reference P at
t+2 and a disposable B at t+1. Both inputs were already available.
The comparison uses the actual size of each packet in bits and visible
YUV SSE after filtering, with a common bit price from the anchor QP.
The offline CQP branches do not claim VBV feasibility.

## Does direction RDO fix the R3 losses?

D takes the past and future vectors already found by motion search.
It tries both single directions and their rounded mean from the same
CABAC checkpoint. Charge fractional interval length, reconstructed YUV
distortion and the actual skip syntax when applicable. The macroblock
price uses its AQ target. The original direction wins a tie. Rejected
trials restore the bit writer and entropy state. Only the committed
choice supplies neighbour information.

First change one location per replay. The local decision sees neither
the R3 labels nor the subsequent blocks. The [raw measurements](directions.csv)
contain local costs in Q16 and eventual full B packet bits and SSE.
Every unchanged local winner must preserve both outcomes. Compare the
[512 matched probes](probes.csv) to the original unrestricted B picture
and the better of the two restricted R3 encodes chosen in hindsight.

| Work | Local changes | Full B wins | Full B losses | Mean full B savings |
|---|---:|---:|---:|---:|
| EXVS | 15 | 9 | 6 | 5434.33 |
| Ananta | 27 | 12 | 15 | −94.26 |
| Ohka Art | 8 | 8 | 0 | 157.21 |
| Shaka Driving | 18 | 15 | 3 | 292.08 |

Each row averages all 128 locations including ties, in squared-error
units. A change can affect later predictor choices, entropy contexts and
filtering. The local and final measurements also use different bit
prices when AQ changes QP. [Across all probes](direction_scores.csv),
the number of losses against the better single direction fell from 132
to 111. Of the original 132 losses, 42 improved, one worsened and 93
still lost. At anchor QP ≥48, 8 of 48 probes improved and 3 worsened.

* At EXVS t=37, block 5064, D recovered all 223770 units of loss.
* At EXVS t=51, block 986, the original choice still won locally. The
  693379-unit loss against the future-only encode remained.
* At EXVS t=97, block 2693, a local improvement of 13491.75 accompanied
  a full B loss of 94170. At Ohka Art t=188, block 2770 the original
  684-unit advantage over the better single direction was preserved.

## What happens when every block participates?

With original P and B slice QPs and the default distortion, enable D
across the B picture. Every one of the 32 complete B packets costs fewer
bits and wins on the fixed rate-distortion objective. The table compares
sums of bits and SSE over eight B pictures per work. The P reconstructions
are held fixed across D. These percentages apply only to these B packets.

| Work | B bits change | B SSE change | Mean B cost saving |
|---|---:|---:|---:|
| EXVS | −20.01% | +3.55% | 28401600 |
| Ananta | −10.35% | −0.20% | 1526222 |
| Ohka Art | −9.65% | −0.29% | 46506 |
| Shaka Driving | −4.90% | −0.88% | 1444832 |

The full-picture intervention lets earlier blocks influence later ones.
Summing the 16 isolated probes would miss those interactions. A lower
cost can include a higher SSE, especially at EXVS's high bit prices.

## Can the dependent B reverse a P decision?

For each admitted window and each setting of S and D, replay two P
pictures from identical committed state. One uses the anchor QP, the
other is one step finer. Encode the dependent B at the same anchor QP
under each P. Freeze the bit price across both candidates. Let ΔP and
ΔB denote the fine branch cost minus the original. Choose the finer P
only for a strict negative cost difference. The local choice uses ΔP.
The hindsight choice uses ΔP + ΔB, counting each picture once. A
sensitivity check uses ΔP + 0.5 ΔB for selection and the full objective
for scoring. All choices and prices can be audited in [raw group
outcomes](groups.csv), [window deltas](windows.csv) and [scores](group_scores.csv).

| Setting | P-only finer | Joint finer | Mean gain over P-only | Half-weight mean gain |
|---|---:|---:|---:|---:|
| C | 0 | 5 | 2431561 | 2417739 |
| D | 0 | 6 | 2178463 | 2153094 |
| S | 0 | 6 | 2389976 | 2376117 |
| SD | 0 | 5 | 2116069 | 2093411 |

At C, EXVS supplies 99.43% of the total available gain. At t=22 the
finer P costs 16253536 extra units but saves 47143809 on the B for a
net 30890273. Ananta t=51 is the fifth reversal. No reversal occurred
on Ohka Art or Shaka Driving. The bound applies only to these two P
choices with a fixed B QP. A rate controller can change both the picture
schedule and the bit price.

## Exploratory prediction before encoding B

This extension was specified after seeing the first two works. Recompute
both P candidates in a separate pass and check their sizes and errors.
The estimator reads only the admitted B source and past and future
reconstructions. Sample a 4×4 luma tile in the upper-left corner of
every 8×8 cell. Compare the two colocated predictions and their rounded
mean. Z takes the minimum prediction SSE. T takes the minimum reconstructed
SSE plus priced residual bits using the R2 transform, anchor QP and
CAVLC proxy at nC=0. Scale the sum by four. Neither estimator needs a
coded B. The other simple control credits half the measured P distortion
reduction as the predicted B benefit. This differs from the preceding
half-weight sensitivity check, which has hindsight.

At C the half-SSE rule found EXVS t=8 and 68. Z and T also found t=82,
recovering 59.73% of the total two-choice bound. Neither found the large
win at EXVS t=22 or the Ananta reversal. Each beat the two controls on
one of four works, below the required three. Z and T made identical
choices across all settings. Keep Z as a cheap comparison for a future
motion-aligned estimate on fresh windows. See [predictors](estimate.csv),
[choices](choices.csv) and [scores](estimate_scores.csv).

For a separate sensitivity check, recompute Z with two spatial weights.
Form the gradient structure tensor from the nine forward differences
in each sampled tile. For nonflat tiles let c be the eigenvalue gap
divided by the trace, truncated to Q8. The edge weight is 1+c and the
texture weight is 2−c. Flat tiles use one for both. Normalize each map
to a mean weight of one. Both variants chose the same three C windows
as unweighted Z. Repeating the 128 candidate measurements reproduced
the P bits, P SSE and both original prediction costs exactly.

The [replay receipts](runs.csv) cover 896 diagnostic streams and 28868
decoded pictures including repeated prefixes. Replaying the original B
after trials reproduced its packet and SSE. All diagnostic decodes
matched the encoder pixels with FFmpeg. Both collection stages separately
checked all 1440 Live pictures against [frozen controls](../live/runs.csv).
The replay harness took 328.235 s wall and 533.058 s CPU. The separate
[estimate harness](estimate_runs.csv) took 78.204 s wall and 160.855 s CPU.
The median extra fine P encode cost 12.29 ms. Median Z and T times across
all 128 P candidates were 0.85 and 5.83 ms per candidate.
Computing both weighted Z estimates together took 1.20 ms. These timings
overlap ongoing quality jobs and include no guarantee of Live throughput.
The separate process timings in the Live screen exclude this analysis.
