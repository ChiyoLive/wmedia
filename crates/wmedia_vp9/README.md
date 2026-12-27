# wmedia_vp9

VP9 bitstream syntax and the decoding process around the part that decodes the samples:

- Superframes, which pack several pictures into one packet
- The uncompressed header of each picture, with everything that it inherits from earlier ones
- The eight reference pictures, and which state of the decoder a picture continues
- `decode::Pipeline` turns packets into pictures. A backend decodes the single pictures. The one in [`wmedia_hw`](../wmedia_hw/README.md) uses the GPU, the one in [`wmedia_vpx_dec`](../wmedia_vpx_dec/README.md) is software

The supported video has 4:2:0 chroma and 8 or 10 bits per sample, as in the profiles 0 and 2. Other streams are refused with an `Unsupported` error that names the feature.

Things to know:

- **A packet gives at most one frame.** It is the last picture of the packet that is meant to be shown. In a stream with spatial layers this is the largest one, as in libvpx.
- **The size can change with any picture**, also without a keyframe. The render size of the header is only a hint for the display and is not applied.
- **The stream tells the color matrix and range**, but not the primaries and the transfer function. These are left unspecified, because the container has them, for example for HDR.
- **Damage lasts longer than in H.264.** The probabilities pass from picture to picture. After a damaged picture, all later ones are marked as damaged until the stream resets them.
- **A lost packet cannot be noticed.** VP9 does not number its pictures. If the application knows of a loss, it should call `reset` and continue at a keyframe. Broken packets are noticed.

The code follows the VP9 bitstream specification and libvpx. The bit reader comes from [`wmedia_h264`](../wmedia_h264/README.md).
