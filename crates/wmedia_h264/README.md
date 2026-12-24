# wmedia_h264

H.264 bitstream tools shared by codecs and container adapters. This crate has no platform or IO dependencies.

- MSB-first fixed fields, signed and unsigned Exp-Golomb, and RBSP trailing bits.
- Annex B splitting, NAL escaping and unescaping. Callers supply complete byte sequences.
- `Sps`, `Pps` and `SliceHeader`, each with `read` and `write`. Encoders, decoders and containers share these structures, so a field has one name and one meaning everywhere. They cover the syntax of all profiles except slice groups, SP and SI slices and data partitions, which return `Error::Unsupported`.
- `ParameterSets` joins one `Sps` and one `Pps` as the description of a stream.
- Intra4×4 and inter coded block patterns and CAVLC residual writing for 8-bit 4:2:0. Coefficients must already be in scan order. The caller supplies the neighbouring-block context.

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

For the original Baseline syntax and numeric code assignments see [ITU-T H.264 (05/2003)](https://www.itu.int/rec/T-REC-H.264-200305-S/en), sections 7–9, especially Tables 9-4, 9-5 and 9-7 through 9-10. Tests use external decoders only as black boxes. The `avc` module builds configuration records and four-byte length-prefixed samples from the supported Annex B subset. CABAC coding of slice data lives in the encoder.
