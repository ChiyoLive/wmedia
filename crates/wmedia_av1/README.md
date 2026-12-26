# wmedia_av1

AV1 bitstream syntax without a decoder for the samples:

- The units (OBUs) of a packet, and the configuration record of MP4, Matroska and WebM
- Sequence headers and picture headers, with everything that a picture inherits from its references
- The eight reference pictures and the tiles of each picture
- `decode::Pipeline` turns packets into pictures. A backend decodes the single pictures. The one in [`wmedia_hw`](../wmedia_hw/README.md) uses the GPU

The supported video is that of the Main profile, with 4:2:0 chroma or without chroma, and 8 or 10 bits per sample. Other streams are refused with an `Unsupported` error that names the feature.

Things to know:

- **Of a stream with spatial layers only the largest picture is returned.** Without them each picture that is meant to be shown is returned, also if one packet has several.
- **The first operating point is decoded**, which has the best quality.
- **The size can change with any picture**, also without a keyframe. The render size of the header is only a hint for the display and is not applied.
- **Film grain is part of the output**, as the specification says. References have none.
- **A lost packet is usually not noticed.** Most AV1 pictures do not tell which references the encoder had. If the application knows of a loss, it should call `reset` and continue at a keyframe. Broken packets are noticed. Damage then follows the references.
- Large scale tile decoding, which is for light fields, is not implemented.

The code follows the AV1 bitstream specification. The bit reader comes from [`wmedia_h264`](../wmedia_h264/README.md).
