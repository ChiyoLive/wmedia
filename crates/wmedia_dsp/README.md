# wmedia_dsp

Portable reference kernels for media processing. The H.264 module provides 4×4 forward and inverse integer transforms, SATD, a 2×2 Hadamard transform for 4:2:0 chroma DC and strong and weak deblocking for a single edge line. Quantization policy belongs to the encoder.

## Motion prediction and search

Choose a table once per session with `DspFns::detect()`. It currently returns the portable `DspFns::scalar()` table. Fractional prediction dispatches once per 4×4 block, and fractional SAD once per candidate. Integer copies and full-sampling integer SAD can be inlined.

`Plane8` borrows an 8-bit plane with a byte stride. Supply the coded extent of the reference and the visible extent of the source block. The integer footprint must fit. Interpolation replicates edge samples when filter taps extend outside this footprint's plane. Positions are absolute, in quarter samples for luma and eighth samples for chroma.

```rust
use wmedia_core::Plane;
use wmedia_dsp::h264::{DspFns, Plane8, Sampling};

let dsp = DspFns::detect();
let pixels = [64; 16];
let block = Plane8::new(Plane { data: &pixels, stride: 4 }, 4, 4).unwrap();
assert_eq!(dsp.luma_4x4(block, [1, 2]), Some([64; 16]));
assert_eq!(dsp.luma_sad(block, block, [1, 2], Sampling::Full, 500), Some(0));
```

For native differential tests and per-kernel benchmarks, run these commands from the workspace.

```sh
cargo test --locked -p wmedia_dsp
cargo bench --locked -p wmedia_dsp --bench h264
```
