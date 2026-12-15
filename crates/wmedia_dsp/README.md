# wmedia_dsp

Scalar reference kernels for media processing. The H.264 module implements a separable 4×4 integer transform, the decoder's inverse transform and a 2×2 Hadamard for 4:2:0 chroma DC. All take row-major arrays. Quantization policy belongs to the encoder.

SIMD implementations and CPU feature dispatch are planned for P2.
