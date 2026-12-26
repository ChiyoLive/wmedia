# Rate allocation

Which pictures and blocks get more bits, and how the encoder stays inside its buffer. BD-rates compare with x264 veryfast (Live) or medium (Recording) unless a line says "against itself". Negative values save bits.

## Current design

Live and Recording trace how much each block is reused by later pictures and lower its QP accordingly. The benefit is weighted by local contrast and turned into QP on a logarithmic scale (`TREE_ALLOCATION=visibility`). ZeroLatency has no lookahead and uses rate feedback only.

## Bits follow future use

### Three thresholds

- **Problem:** Spatial AQ alone does not know which blocks are copied into many later pictures.
- **Idea:** Follow motion links backwards through the lookahead on a reduced picture. Lower the QP by one to three steps when the inherited credit passes fixed thresholds.
- **Result:** 30 of 36 BD-rates improved, games by about 4 points.
- **Status:** Replaced by the logarithmic scale. It is still the library default.

### A logarithmic scale

- **Problem:** The thresholds protected only 2.5% of the P blocks. A block that copies its predecessor perfectly lost almost all of its credit, although improving it would still help later pictures. In x264, switching the same kind of tool off costs 13% SSIM.
- **Idea:** Keep at least half of the inherited benefit and lower the QP by two steps per doubling. Raise the picture QP by two so the file size stays comparable.
- **Result:** Against itself, Recording saved 3.3% PSNR, 1.9% SSIM and 4.5% VMAF. Live saved 2.4%, 1.9% and 2.7%. Without the picture offset the same CRF produced 31% more bits.
- **Status:** Adopted, then refined below.

### Flat areas and smoothing

- **Problem:** Flat blocks give no motion evidence, so chains of reuse broke there.
- **Idea:** If a flat block barely changed at the same position, link it to the previous picture. Average each offset with its four neighbours.
- **Result:** Against the first logarithmic version, Recording saved another 1.7% SSIM on 28 of 31 clips. It cost some SSIM on moving clips.
- **Status:** Adopted in Recording.

### Weighting by contrast

- **Problem:** Equal squared error is not equally visible in flat and in detailed areas.
- **Idea:** Weight local and inherited demand by 8×8 contrast and use 2.5 steps per doubling. Live counts 87% of the demand.
- **Status:** Adopted in both modes. Live falls back to the plain logarithmic scale while the lookahead window hardly changes (mean compensated error below 0.3). Without that exception, near-static clips such as RWBY and the screen captures lost 2% to 4%.

### Smooth the Live anchor map on active material

The short visibility window can give adjacent 16×16 blocks sharply different offsets. Average the raw map once using half the centre and one eighth from each direct neighbour. Round both signs symmetrically and replicate edges. The pass stores one row and uses the existing motion error. Skip it below a mean error of 0.5 per reduced luma sample to keep a small update from affecting static neighbours. Giving flat blocks extra colocated credit as well raised the screen VMAF BD-rate by 2% to 3% in the initial subsampled check.

On Windows against `94e1b70`, four-point Live ABR tests used eight workers, eight slices and a one-second buffer. Each locked 120-frame input ran at 60 fps. Targets were 1, 2, 4 and 8 Mbps at 720p and twice those rates at 1080p. The curves use measured Annex B bytes and every reconstructed frame.

| Input | VMAF BD-rate | SSIM dB BD-rate | PSNR BD-rate |
|---|---:|---:|---:|
| camera720 | −0.84% | −0.64% | −0.70% |
| camera1080 | −1.37% | −1.01% | −1.04% |
| game720 | −0.38% | −0.29% | −0.51% |
| game1080 | −1.37% | −0.36% | −0.94% |
| screen720 and screen1080 | 0% | 0% | 0% |

Both screen streams stayed byte-identical at all four rates. The lowest game720 point lost 0.50 VMAF while spending 0.69% fewer bits. The FFmpeg decode of camera720 at 2 Mbps matched the encoder reconstruction on every plane.

With a 375 ms buffer at 180 kbps, smoothing increased retries from 5 to 16 on 42 frames of 640×360 `testsrc2` at 30000/1001 fps. Limit the pass to Live ABR with RDO, at least one second of VBV capacity, no separate peak limit and no search deadline. All 18 short-buffer and peak-limited controls then matched the original bytes and retry counts.

### Defer local contrast on quiet Live pictures

A quiet window uses the logarithmic model, so calculating four contrast measurements per block at admission often produced a map that nobody read. Delay the map when the reduced prediction error is below 0.3 luma levels in short windows. If a moving successor changes the choice of model, build all missing maps from the queued sources before propagation. A lone picture still gets its local offsets. This preserves the earlier streams, including at a change from quiet to active input. On the two fixed screen captures the Windows comparison measured about 23% higher throughput.

### Contrast and anchor credit in Recording

Long windows still measure contrast on admission. In steady directional motion, protect the IDR by two QP steps and the next P anchor by one. If the projected change over the group is large, keep the motion path checks. In quiet scenes with a small nonzero residual, preserve the full local spatial offset when the residual is stable or at least half the transitions are holds.

### What the lookahead contributes

Removing one part at a time from Recording showed that the motion hints matter as much as the QP map. Without the QP map SSIM got 5.3% worse, without the whole path 7.6%. The gain varies widely: CDEF Dance lost 18%, while Camera 1080 gained 0.7% without the map.

A finer B offset only paid off together with the logarithmic scale. With the old thresholds it made most clips worse. **Test such pairs together.**

## Live rate control

### Short buffers and frame reordering

An ABR packet must fit the average budget and any independent peak budget. Previously the skip allowance only saw the average. At low credit either limit can now increase the P skip tolerance under the configured QP and error bounds. When committed credit permits more skips than a speculative picture used at QP 51, the pipeline retries it once. A relaxed P packet can badly underestimate the cost of a later ordinary P. With a peak limit the pipeline discards that sample for projection.

The adaptive extension to the B grouping QP range also checks peak credit once the controller reaches the skip QP floor. It asks for the smaller of half the peak capacity and one full group's nominal peak bits. Below the floor, B pictures can still be cheaper than a sequence of P pictures. On Windows with a Core i5-13400F, applying a half-buffer rule at every QP cost 8.23 VMAF on a synthetic fade compared with the earlier Live policy. Starting the check above the ordinary pairing ceiling still cost 11.94 VMAF on a tight 320×180 case. We dropped both rules.

At QP 51, even the largest possible remaining refills may fall short of the previous IDR size. With a peak limit we then raise an active average-buffer allowance to its configured maximum. The estimate caps the expected IDR at half the average capacity. The hard packet limits stay in place. Extending a credit gate to single-buffer grouping recovered one of 64 cases but cost 3.54 VMAF in another on the same Core i5 against the prior single-buffer policy. We kept that grouping policy unchanged.

### A disposable B picture at the packet limit

In a four-slice 640×360 Live run at 180 kbps and 30000/1001 fps, the fourth packet had just 821 whole bytes left in the 67,500-bit buffer. With the preset coupled search, raising QP to 51 still left too much chroma residual. We tried the existing Thorough search once on both lists, keeping the references and QP unchanged. On a Ryzen 7 6800H running Windows this reduced the packet to 641 bytes. All 42 pictures passed the budget and decode checks. The first three packets were unchanged.

We kept the retry for disposable B pictures with the Live ABR preset's motion and B prediction settings, RDO and no time budget. It costs one extra search only after a picture would otherwise fail at QP 51. A failed retry leaves the picture at the head of the queue until reset. A reference B picture cannot use this shortcut because other pictures may already depend on it.

### Filler at fractional frame budgets

The existing CBR path adds one type 12 NAL when a refill would overflow the bucket. At 4 Mbps and 60000/1001 fps a 66,734-bit buffer can be a few bits short of the rounded-up byte count. The encoder used to omit the entire NAL. We now spend up to the whole bytes available before the refill, including at least six bytes for the complete NAL. On Windows with a Ryzen 7 6800H, a 60-frame static 320×180 run with the basic configuration went from 1,322 bytes to 500,460 against a target of 500,500. The shortfall is 0.008%. A packet with fewer than 48 spare bits still cannot carry filler.

Filler consumes unused credit. The current encoder has no HRD parameters or transmission clock. Use a separate send queue to spread packets over time. A receiver that requires HRD signalling would also need a conformant buffer model and timing metadata. The existing Live preset and frame pipeline keep their CBR restrictions.

### Bits for the IDR

- **Problem:** A Live IDR is coded before the encoder knows how much of the buffer the following pictures need.
- **Idea:** Estimate the cost of the IDR from its gradients, then set its QP from detail, expected reuse and current credit. The estimate follows published work on gradient-based intra rate models.
- **Result:** Median SSIM rose by 0.19 dB, with 21 of 31 clips improving.
- **Status:** Adopted (`LIVE_IDR_BUDGET`). Simply lowering every IDR by three QP steps was rejected because motion clips got worse.

### Starting QP on fast content

- **Problem:** With changes in every picture, the first IDR and P pictures spend the whole buffer.
- **Idea:** Count large changes in the lookahead and raise the first QP by up to 16. Require evidence that the change exceeds local detail or is followed by a repeat.
- **Result:** Fast game footage went from +22% to +16% SSIM. Counting changes without that evidence made a regular game 20 points worse.
- **Status:** Adopted (`LIVE_STARTUP`, `LIVE_RESIDUAL`).

### Repeated pictures

- **Problem:** Video at 30 fps inside a 60 fps stream alternates large changes and near-copies. Feedback reacted to each picture and swung back and forth.
- **Idea:** Treat the pair as one step and code the near-copy at a coarser QP, outside the reference chain.
- **Result:** A fast stream improved from +45% to +16% SSIM together with the startup rule. Pooling alone was not enough.
- **Status:** Adopted (`REPEAT_FEEDBACK`). Recording uses non-reference P pictures for the same case (`DISPOSABLE_REPEAT`).

### Pooling feedback over a whole group

Charging a P picture and its B pictures together rescued Pac-Man 256 (+18% to +7% SSIM) but made Shields and Crowd Run about 4 points worse. The median over 14 clips got 0.7 points worse. Rejected.

## ZeroLatency buffer recovery

- **Problem:** Nine of 124 encodes stopped because the packet no longer fit the one-second buffer.
- **Idea:** Reserve part of the cost of the next periodic IDR. When credit runs low, relax the skip test before the picture fails. React to motion only if the buffer is short.
- **Result:** All 124 encodes completed. Reacting to motion with a full buffer cost 14 to 25 points and was dropped.
- **Status:** Adopted (`VBV_SKIP=…,reserve`). Live uses the simpler form.

## Measuring this correctly

- The same CRF can mean a very different file size after a change. Compare at measured rates, never at equal settings.
- BD-rate only covers the quality range both curves share. Extending the curves to CRF 47 confirmed the gains above, but turned a 6% VMAF saving on one screen clip into a 2% loss.
- wmedia spent about 67% of its bytes on reference P pictures against 48% in x264, whose reference B pictures take over part of that role. This finding led to the [B pyramid](b_pictures.md#an-adaptive-pyramid).
