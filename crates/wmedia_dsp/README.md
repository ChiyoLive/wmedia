# wmedia_dsp

Scalar reference kernels for media processing. The H.264 module implements a separable 4×4 integer transform, the decoder's inverse transform and a 2×2 Hadamard for 4:2:0 chroma DC. The scalar deblocking kernel processes one luma or chroma edge line at a time, including strong and weak filtering. Quantization policy belongs to the encoder.

SIMD implementations and CPU feature dispatch are planned for P2.
