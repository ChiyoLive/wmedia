# wmedia_h264

H.264 bitstream tools shared by codecs and container adapters. This crate has no platform or IO dependencies.

- MSB-first fixed fields, signed and unsigned Exp-Golomb, and RBSP trailing bits.
- Annex B splitting, NAL escaping and unescaping. Callers supply complete byte sequences.
- Constrained Baseline, Main and 8-bit 4:2:0 High SPS, PPS and IDR/P slice header writing. High also supports two short-term anchors, explicit POC and non-reference B headers through `ParameterSets::high_reordered` and `reordered_header`. `ParameterSets::tagged` adds colour tags. `BaselineInfo::read` probes visible dimensions, level, colour tags and nominal frame interval from a progressive Baseline, Main or supported High SPS. It does not validate a whole stream.
- Intra4×4 and inter coded block patterns and CAVLC residual writing for 8-bit 4:2:0. Coefficients must already be in scan order. The caller supplies the neighbouring-block context.

The parameter set constructors select a level from 1 through 5.0 using the padded picture size, nominal frame interval and decoded picture buffer. Use `ParameterSets::progressive` with a `Layout` and `Some(Vbv { bitrate, buffer_bits })` to include the VCL bitrate and buffer bounds from [ITU-T H.264](https://www.itu.int/rec/T-REC-H.264/en), Annex A, Tables A-1 and A-2. This is a configuration check. It does not inspect coded pictures or signal HRD parameters. For Level 1b, Baseline and Main use `level_idc = 11` with `constraint_set3_flag` set, while High uses `level_idc = 9`. The metadata probe reports the raw field.

For the original Baseline syntax and numeric code assignments see [ITU-T H.264 (05/2003)](https://www.itu.int/rec/T-REC-H.264-200305-S/en), sections 7–9, especially Tables 9-4, 9-5 and 9-7 through 9-10. Tests use external decoders only as black boxes. The `avc` module builds configuration records and four-byte length-prefixed samples from the supported Annex B subset. CABAC and full decoding are outside this initial subset.
