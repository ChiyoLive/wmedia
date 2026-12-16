# G1.1b · Recovering two moving contributions

**Decision.** Retain multi-source tracks as a candidate for G1.2a alongside
simpler predictors. All nine primary cells passed on both panels. On natural
crops the selector beat copying the previous frame only twice. There is no
evidence here for a bitrate gain, unique physical layers or geometric cost.

The [protocol](../../../../../wmedia_h264_enc/RESEARCH.md#g11b-multi-source-separation-and-identifiability)
at `1d33fd3` preceded the first run. The [estimator](../../../../examples/g1/layers/fit.rs)
was frozen at `6fa0686` before the second panel and the eight dev crops.
The [driver](../../../../tools/g1_layers.py) and an exploratory three-sample
control followed at `2894542`. All previously reported fields were unchanged
by adding the control.

## What was recovered?

Each panel includes nine primary combinations of constant integer motion
and weights, two stress cases and three negative controls. Each group has
three seeds at lengths 8 and 16. The same texture seeds recur across
conditions. The [fixtures](../../../../examples/g1/layers/fixtures.rs)
use independent deterministic texture fields with equal nominal variance
for the primary groups. Pair 0 at weight 1/2 reproduces all six G1.1 Blend
inputs exactly. A single-site tracker scored 0.004 on this case in G1.1.
Here a correct pair of global velocities implies every visible site, a
strong assumption which makes the F1 task much easier.

| Metric across nine primary cells | [Seeds 1–3](mixtures_summary.csv) | [Seeds 4–6](replicate_summary.csv) |
|---|---:|---:|
| Selected two motions | 54/54 | 54/54 |
| Pooled visible site F1 in every cell | 1.000 | 1.000 |
| Lowest cell mean of weaker component correlation | 0.9829 | 0.9832 |
| Largest cell mean first-weight absolute error | 0.0116 | 0.0094 |
| Gain over single aligned mean, dB | 30.81–37.84 | 30.90–37.88 |
| Gain over three-sample cancellation, dB | 5.04–5.18 | 4.98–5.13 |
| False splits on single motion, co-motion and noise | 0/18 | 0/18 |

The second panel varies the random fields only. It tests repeatability
under the same generative assumptions. The measured gains compare prediction
SSE on a hidden luma plane. No codec, quantizer, motion signalling or
reference reconstruction is involved.

- A 1/8 first layer was selected in 2/6 and 4/6 windows. Weak contributions
  can disappear from the covariance ranking or fail the split test.
- Halving first-layer contrast at fixed 1/2 opacity produced weight errors
  averaging 0.1723 and 0.1702 despite weaker-component correlations above
  0.98. The estimator recovers relative contrast under an equal-variance
  assumption. Absolute opacity is ambiguous. For any integer a,b in
  [−20,20], the same luma arises from averaging (128+3a, 128+3b) or using
  weights (1/4,3/4) on (128+6a, 128+2b). The test checks all 1,681 pairs.
  DC can also move between the two fields without changing their sum.

## Method and raw columns

[Original](mixtures.csv) and [repeat](replicate.csv) rows each describe
one 96×96 window. The query t=N/2 is removed before estimation, including
motion search. Estimate two distinct displacements in [−2,2]² by ranking
summed spatial covariance over visible adjacent frame pairs. Break ties by
shorter Manhattan distance and then descending displacement tuple. Only
the oracle gets the true velocities. Weight and layer values are hidden.

- Register observations in two padded canvases at the query time. Subtract
  the training mean. Single averages along the strongest motion. Direct
  sums the two independent centered averages and restores the mean once.
  Joint alternates fitting each field to residuals after subtracting the
  other for 32 sweeps, with the second field initially zero. Oracle uses
  the same solver in generator order. Finite sweeps and component ambiguity
  make this a diagnostic rather than a lower bound.
- Withhold t−1 again for inner selection. Re-estimate motion on that smaller
  input. Select joint only if inner SSE falls at least 10% and the single
  SSE exceeds machine epsilon. Refit on all frames except t. Previous copies
  t−1. Measure SSE of clipped floating predictions on the same 88×88
  interior, with no wrap. All SSE columns use smaller-is-better units.
  Gains are 10 log10(reference SSE / selected SSE) after pooling. Two zeros
  give a blank, a perfect reference against a positive error gives −inf.
- The [scorer](../../../../examples/g1/layers.rs) projects selected motion
  from every G1.1 anchor to all later frames, counting each visible match
  once. Match the two velocities to labels by one permutation across the
  window. Report the smaller of two Pearson correlations with weighted
  contributions on t and infer the first weight from the ratio of its
  standard deviation to their sum. A missing or mismatched layer receives
  zero correlation, a blank estimate and a unit error penalty. Weight MAE
  on the weak cases therefore includes misses. Negative controls test
  splitting only. Blank gates on stress rows exclude them from acceptance.

**Implementation audit.** The [superseded first run](superseded.csv) had
inconsistent starting states. The direct control populated the second
field before refitting, while the inner solve started it at zero. Three
primary cells missed the correlation gate. Roundoff near zero caused four
false splits. Clearing the field and treating SSE at machine epsilon or
below as zero fixed both issues. Regression tests cover isolation,
hidden-frame replacement, motion ordering, cropping and exact translations.
The corrected initial panel consequently counts as development data.

## A cheaper functional control

For additive layers moving at constant velocities a,b, evaluate

```text
X[t−1](x−a) + X[t−1](x−b) − X[t−2](x−a−b).
```

The subtracted sample cancels the two unwanted terms in the sum, exactly
before rounding. A regression test checks one-unit accuracy on the primary
construction with known displacements. The exploratory `cancel` column uses
the two blind displacements even when the selector rejects a split. The
three samples come from the past, but motion estimation still uses the
whole visible window. No claim about end-to-end speed or H.264 syntax follows.

[Development rows](development.csv) reuse all eight G1.1 crop hashes, one
16-frame window per locked work. Only shaka-apex and mini-metro selected
two sources. Relative to the aligned single fit these gained 1.61 and
0.69 dB, respectively. Against the previous picture the same two gained
0.99 and lost 5.16 dB. Overall only shaka-apex and shaka-driving beat
copying. Cancellation beat the selector in seven crops but beat copying
only in ikiru and shaka-apex. On EXVS the previous interior already
matched the target exactly. Future tests need local motion, a copy option
and controls for duplicates. Validation and test remain sealed.

## Reproduce

From the repository root, omit `--dev` to skip media access. The driver
checks full pixel hashes through the existing lock and never downloads.

```sh
cargo test --release --locked -p wmedia_bench --example g1
cargo build --release --locked -p wmedia_bench --example g1
uv run --no-sync python crates/wmedia_bench/tools/g1_layers.py --dev
diff -u crates/wmedia_bench/results/gte/g1/layers/mixtures_summary.csv target/g11b/report/mixtures_summary.csv
target/release/examples/g1 mixture-sources | shasum -a 256
target/release/examples/g1 replicate-sources | shasum -a 256
/usr/bin/time -l target/release/examples/g1 mixtures >target/g11b/measure.csv
```

Input SHA-256 in panel order, concatenating luma in CSV row order:

- 1–3 `fa34a7f47b2905417ea1c09cdccecefa393c8fa81782c26b17abd77f5f0b5979`
- 4–6 `57d5da66cc7a8f58694e1c4104445211c5915aba0839c4250858e4f9d5d809a3`

Two complete local runs produced identical CSVs. Apple M1, macOS arm64,
rustc 1.98.1, release defaults, one thread. At `6fa0686`, including generation,
fitting and scoring, the two panels respectively took 1.31/0.96 s wall,
1.01/0.94 s user, 0.01/0.00 s system, 4,358,144/4,341,760 bytes peak RSS.
The eight dev processes including cancellation took 0.133 and 0.139 s total
across two runs, including startup and pipes but excluding crop preparation
and hash checks. No performance acceptance was attempted.
