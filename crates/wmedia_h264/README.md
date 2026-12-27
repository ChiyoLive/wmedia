# wmedia_h264

H.264 bitstream tools shared by codecs and container adapters. This crate has no platform or IO dependencies.

Choosing an encoder? See the [software encoder comparison](#software-encoder-comparison) below and the [encoder APIs and controls](../wmedia_h264_enc/README.md#integration-and-controls).

- MSB-first fixed fields, signed and unsigned Exp-Golomb, and RBSP trailing bits.
- Annex B splitting, NAL escaping and unescaping. Callers supply complete byte sequences. `start_code_units` and `units_behind_lengths` also serve H.265.
- `Sps`, `Pps` and `SliceHeader`, each with `read` and `write`. Encoders, decoders and containers share these structures, so a field has one name and one meaning everywhere. They cover the syntax of all profiles except slice groups, SP and SI slices and data partitions, which return `Error::Unsupported`.
- `ParameterSets` joins one `Sps` and one `Pps` as the description of a stream.
- `AccessUnits` splits a raw Annex B stream into packets, `ParameterStore` keeps the parameter sets that a stream sends, and `recovery_point` reads that SEI message.
- `Pictures` manages the decoded pictures of progressive streams: display order, reference lists, marking, gaps in `frame_num` and output. The handle of a picture is up to the decoder.
- `decode::Pipeline` is a decoder without the part that decodes pictures: parameter sets, slices, references, losses, output order and limits. `wmedia_h264_dec` and the GPU decoders in `wmedia_hw` implement its `Backend`, so they accept the same streams in the same way. The part that does not depend on the format, such as waiting and passing on damage, is `wmedia_core::decode::Queue`.
- Intra4×4 and inter coded block patterns and CAVLC residuals for 8-bit 4:2:0, both reading and writing. Coefficients are in scan order. The caller supplies the neighbouring-block context.
- The initial CABAC states, ranges and transitions, and the scaling matrices with all fallback rules.

```rust
use wmedia_h264::{ParameterSets, Pps, Sps, Timing, Vui, nal};

let mut sps = Sps {
    width_mbs: 80,
    height_units: 45,
    vui: Some(Vui {
        timing: Some(Timing { units: 1, scale: 120, fixed: false }),
        ..Vui::default()
    }),
    ..Sps::default()
};
sps.select_level(None)?;
assert_eq!(sps.level, 32);

let mut stream = Vec::new();
sps.write(&mut stream)?;
let units = nal::split_annex_b(&stream)?;
assert_eq!(Sps::read(units[0])?, sps);

let sets = ParameterSets::new(sps, Pps::default())?;
assert_eq!(sets.sps().size().unwrap().width.get(), 1280);
# Ok::<(), wmedia_h264::Error>(())
```

`Sps::select_level` picks the lowest level from 1 through 5.0 for the padded picture size, frame interval and reference frames. Pass `Some(Vbv { bitrate, buffer_bits })` to include the VCL bitrate and buffer bounds from [ITU-T H.264](https://www.itu.int/rec/T-REC-H.264/en), Annex A, Tables A-1 and A-2. This is a configuration check. It does not inspect coded pictures or signal HRD parameters. For Level 1b, Baseline and Main use `level_idc = 11` with `constraint_set3_flag` set, while High uses `level_idc = 9`.

For the original Baseline syntax and numeric code assignments see [ITU-T H.264 (05/2003)](https://www.itu.int/rec/T-REC-H.264-200305-S/en), sections 7–9, especially Tables 9-4, 9-5 and 9-7 through 9-10. Tests use external decoders only as black boxes. The `avc` module reads and builds configuration records, and builds four-byte length-prefixed samples from the supported Annex B subset. The arithmetic coders and the syntax of macroblocks live in the encoder and the decoder.

The CABAC tables are adapted from OpenH264 and libavc. Distribute [LICENSE-OpenH264](LICENSE-OpenH264) and [LICENSE-libavc](LICENSE-libavc) with the crate and its binaries.

## Software encoder comparison

We measured [wmedia](../wmedia_h264_enc/README.md) at `766ce6b1`, x264 r3222, OpenH264 2.7.0 and rusty_h264 1.0.0 on the same 28 public 720p and 1080p clips. Each session had eight virtual CPUs available. The encoders used their own parallelism. For example, rusty_h264 used one worker for streaming. In the separate [one-worker High QP 34 comparison](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#one-worker), wmedia ran at 0.98× the speed of rusty_h264 Fast on EPYC and 2.19× on Axion.

![Paired speed and bitrate at equal VMAF on AMD EPYC and Google Axion for two call profiles, live streaming and file export](../wmedia_bench/research/video/enc/protocols/encoder_tradeoffs.svg)

The bars show speed at a fixed request, 4 or 8 Mbit/s for streaming and CRF or base QP 27 for export. **Actual rates differ.** In ZeroLatency High the median output was 41% of the request for wmedia, 99% for x264, 75% for OpenH264 and 100% for rusty_h264 on both hosts. See the [eight clips where all four came within 10%](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#rate-control) for a closer bitrate comparison.

The signed percentages use separate four-point curves. A negative BD-rate means fewer bits at equal VMAF over the shared range. The count shows how often that comparison was possible. The [full study](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#bitrate-at-equal-quality) also reports PSNR and SSIM, which can give a different ranking.

- **Calls.** On EPYC, x264, OpenH264, wmedia and rusty_h264 met the High-profile [packet deadlines](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#one-session) on 28, 27, 25 and 7 of 28 clips respectively. On Axion the counts were 28, 28, 28 and 6.
- **Broadcast.** On EPYC, wmedia Live ran at 0.99× x264 veryfast with median P99 packet delay of 410.1 versus 903.5 ms. On Axion it ran at 1.56× with 406.3 versus 902.5 ms. Check [actual rates](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#rate-control) before sizing a stream.
- **Export.** At [VMAF 90 ±1](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#exports-near-vmaf-90) on 25 common clips, OpenH264 had the highest throughput on both hosts and used 1.66× the bitrate of x264 medium. wmedia used 0.95× and ran at 1.17× on EPYC and 1.83× on Axion. Both rusty_h264 batch paths held the whole input in memory. Disabling B pictures for parallel GOPs improved throughput on both hosts.

[Measurements by clip](../wmedia_bench/research/video/enc/protocols/encoder_comparison.csv) · [Apple M1 supplement](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md#apple-m1-supplement) · [Settings, exceptions and reproduction](../wmedia_bench/research/video/enc/protocols/encoder_comparison.md) · [Integration and licenses](../wmedia_h264_enc/README.md#integration-and-controls)
