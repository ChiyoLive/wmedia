# wmedia_vorbis

Vorbis I packet timing and optional mono/stereo synthesis in safe Rust, based on the [Xiph specification](https://www.xiph.org/vorbis/doc/Vorbis_I_spec.html). This crate takes an identification packet (30 bytes) followed by a setup packet as configuration. Ogg framing, comments and granule accounting stay in the [reader](../wmedia_format/README.md).

With default features disabled only the headers and block sizes are needed. The `decode` feature adds the DSP plan and packet decoder. Applications normally use [FileDecoder](../wmedia_audio_file/README.md) so that preroll, seek targets and stream bounds apply together. The first packet primes overlap and produces no sound. Each following pair of blocks of lengths A and B yields (A + B) / 4 frames before presentation trimming.

The decoder supports floor type 1, residue types 0, 1 and 2 and mapping type 0. Channel coupling and changes between short and long windows are handled per packet. Floor 0 and more than two channels return an unsupported feature error. Codebook dimensions, cumulative symbol counts and lookup storage are bounded before allocation. The library does no IO.
