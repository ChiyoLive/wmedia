# wmedia_h265

H.265 (HEVC) bitstream syntax without a decoder for the samples:

- NAL units in Annex B streams and in MP4 samples, and the HEVCDecoderConfigurationRecord
- Sequence and picture parameter sets, and the part of slice headers that names the reference pictures
- Picture order counts, reference picture sets, reference lists and the order of display
- `AccessUnits` splits a raw stream into packets with one picture each
- `Sps::read_with_timing` also returns the nominal interval from [VUI in H.265 Annex E](https://www.itu.int/rec/T-REC-H.265/en) for raw input. A container can provide more precise presentation timestamps
- `decode::Pipeline` turns packets into pictures. A backend decodes the single pictures. The one in [`wmedia_hw`](../wmedia_hw/README.md) uses the GPU

The supported video is progressive with 4:2:0 chroma and 8 or 10 bits per sample, as in the profiles Main and Main 10. Other streams are refused with an `Unsupported` error that names the feature. Units of other layers, as in scalable and multiview streams, are skipped, so only the base layer is decoded.

Video parameter sets are ignored, because they say nothing that decoding needs. The crate reads parameter sets but cannot write them, because there is no H.265 encoder yet.

The code follows Rec. ITU-T H.265. The bit reader and the search for start codes come from [`wmedia_h264`](../wmedia_h264/README.md), because both standards share them.
