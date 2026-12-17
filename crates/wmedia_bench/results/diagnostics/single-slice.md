# Single-slice mode decision

An encoder with one Baseline or Main slice and mode decision enabled previously applied partition decisions to a different search. It omitted rate-weighted vector search, several seeds, the early skip test and some intra and chroma options. Changing only the number of slices changed this policy. It also changed which partition threshold was used.

The new path uses the same price policy as the multi-slice search. It preserves the simple single-slice path when mode decision is off. Slice boundaries, interpolation limits, quiet-band detection and CAVLC Intra16 eligibility remain separate. This experiment changes a group of decisions behind one switch and cannot attribute the gain to one of them.

## Direct comparisons

Follow the [I/P protocol](protocol.md) on camera720, game1080 and screen720. Compare Baseline at this change with the corresponding `30edb48` curve, matching the engine, control mode and point. Use each pair's own overlapping metric interval. The table shows BD-rate changes in percent, with lower values better. These three regression clips are a diagnostic screen.

| Tools | Control | Clip | PSNR | SSIM dB | VMAF |
|---|---|---|---:|---:|---:|
| modes | QP | camera720 | −4.28 | −2.37 | −5.43 |
| modes | QP | game1080 | −66.76 | −66.52 | −69.42 |
| modes | QP | screen720 | −7.15 | −8.10 | −7.20 |
| modes | ABR | camera720 | −10.11 | −6.71 | −10.69 |
| modes | ABR | screen720 | −8.39 | −11.00 | −7.89 |
| v1 | QP | camera720 | −10.98 | −10.71 | −13.15 |
| v1 | QP | game1080 | −68.81 | −68.70 | −70.47 |
| v1 | QP | screen720 | −6.43 | −6.65 | −4.90 |
| v1 | ABR | camera720 | −14.82 | −14.02 | −16.28 |
| v1 | ABR | screen720 | −8.39 | −10.51 | −8.74 |

On game1080, both old ABR curves failed at 2 and 4 Mbps. Both new curves completed all four points within packet credit. At nominal 8 Mbps the v1 path went from 9.600 to 8.453 Mbps and from 0.90507 to 0.97994 SSIM. A short clip can spend part of its initial one-second credit. No four-point relative ABR figure is available against those incomplete curves.

All 48 changed-path encodes were decoded and compared with the internal reconstruction. The production implementation reproduced their exact stream hashes. Neither the High I/P control nor the original four-slice acceptance tracks exercise the affected path. Main has independent decode coverage only.
