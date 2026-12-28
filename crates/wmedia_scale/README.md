# wmedia_scale

Synchronous CPU pixel conversion and resizing. Enable `wmedia/scale` for the facade. No codecs, graphics API, window system or external tools are required.

## Analyze a decoded frame

The [complete example](../wmedia/examples/scale.rs) converts 1920×1080 NV12 with two 2048-byte strides to a tightly packed 640×360 RGBA buffer. A small version follows.

```rust
use wmedia_core::{ColorTags, PixelFormat, Plane, PlaneMut, Video};
use wmedia_scale::{Image, Plan};

let src = Image::new(Video::new(2, 2).unwrap(), PixelFormat::Nv12)
    .with_color(ColorTags::BT709);
let dst = Image::new(Video::new(1, 1).unwrap(), PixelFormat::Rgba);
let plan = Plan::new(src, dst, Default::default()).unwrap();
let mut rgba = [0; 4];
plan.convert(
    &[Plane { data: &[235, 235, 0, 235, 235], stride: 3 },
      Plane { data: &[128, 128], stride: 2 }],
    &mut [PlaneMut { data: &mut rgba, stride: 4 }],
).unwrap();
assert_eq!(rgba, [255; 4]);
assert_eq!(plan.output().color.unwrap().matrix, 0);
```

## Prepare encoder input

The [second example](../wmedia/examples/scale_encode.rs) supplies an explicit alpha policy, freezes an RGBA input, converts straight into a YUV420P pool slot and sends the resulting frame to the H.264 software encoder. Set the encoder's stream color to `plan.output().color`. The encoder also needs even dimensions.

```sh
cargo run --locked --release -p wmedia --features scale --example scale
cargo run --locked --release -p wmedia --features scale,h264_enc --example scale_encode
cargo test --locked --release -p wmedia_scale -- --nocapture
cargo test --locked --release -p wmedia_dsp --features pixel --lib --test pixel
```

## Vector execution

`wmedia_scale` enables the [pixel kernels](../wmedia_dsp/README.md#backend-boundaries) of `wmedia_dsp`. The converter owns format checks, color and alpha policy, sampling coordinates and plane validation. `Plan` and `Yuy2Plan` lend their sampling tables to DSP for each conversion. DSP selects the backend and runs the pixel loops. Only tests in this crate need direct access to `fearless_simd` to force library fallback.

The common `fearless_simd` implementation handles color matrices, sampling and UV layout, including targets without SIMD. The converter groups four adjacent output pixels, repeats the final valid column when necessary and stores only visible bytes. Short UV rows and leftover pairs use direct byte operations. For bilinear I420 reduction by exactly two with even output dimensions, all four samples have equal weight. Compute their sum with one final rounding step.

Set `Options::portable` to bypass native specializations for comparison. This still permits library SIMD. Tests also force the library fallback and check independent color patches, chroma positions, filter weights, alpha and buffer limits. WebAssembly uses simd128 when enabled at build time.

## Layout and ownership

All sixteen conversions between 8-bit YUV420P (Y, Cb, Cr), NV12 (Y, interleaved CbCr), RGBA and BGRA work both at original size and with resizing. Packed format names give byte order. For a matching layout, size and interpretation, `passthrough()` permits forwarding the original frame. Calling the converter still writes the visible bytes of an independent output.

- Prepare once for fixed sizes, formats, color tags and options. Rebuild for changes. An immutable plan is Send + Sync, uses no threads and borrows pixels only for the call. It retains only the axis tables reported by `workspace_bytes()`. No operation needs a temporary image, extra full-frame copy or allocation during conversion.
- Pass external planes to `convert` and manage metadata yourself. Pass a borrowed `Frame<P>`, `FrameRef<P>`, `AnyFrame` or `Source` to `write` for external output or `frame` for pooled output. `Source::new` accepts metadata on external input. `frame` freezes the slot, then assigns the original timestamp and damage flag and the resolved output color. Holding a frame keeps its pool slot occupied.
- Width and height are each 1–65,535, subject to addressable byte lengths. `Video::new` rejects zero. Supply independent non-overlapping planes beginning at the top left with positive byte strides. For each `PixelFormat::shape`, provide at least `(rows - 1) * stride + row_bytes` bytes and `stride >= row_bytes`. A 5×3 NV12 image has two 6-byte chroma rows. All planes are checked before writing. Padding is ignored and untouched. A failed call leaves the plan reusable.

## Camera and transparent sources

- Pass `Image::new(size, PixelFormat::Yuva420p)` with explicit YUV interpretation to `Plan::new` for RGBA or BGRA output. Plane four carries full-resolution straight alpha. At original size only color changes. On resize, reconstruct straight RGB at the needed source positions, clamp to the byte range, premultiply, filter, then return straight RGBA. The extra chroma tables cover the input axes. There is no intermediate RGB frame.
- For packed YUY2 use a separate CPU-only `Yuy2Plan`. Give one plane of Y0 Cb Y1 Cr pairs. Width must be even, stride at least twice the width. Chroma is centered horizontally without vertical subsampling. Use RGBA or BGRA output. As with other raw planes, the caller assigns timing and damage.

```rust
use wmedia_core::{ColorTags, PixelFormat, Plane, PlaneMut, Video};
use wmedia_scale::{Image, Yuy2Plan};
let size = Video::new(2, 1).unwrap();
let dst = Image::new(size, PixelFormat::Rgba);
let plan = Yuy2Plan::new(size, ColorTags::BT709, dst, Default::default()).unwrap();
let mut rgba = [0; 8];
plan.convert(Plane { data: &[16, 128, 235, 128], stride: 4 },
             PlaneMut { data: &mut rgba, stride: 8 }).unwrap();
assert_eq!(rgba, [0, 0, 0, 255, 255, 255, 255, 255]);
```

RGB24, BGR24, ARGB, GBRP and GBRPA need external conversion. The core can carry P010 and some other ten-bit frames unchanged between compatible producers and consumers. This converter rejects those layouts. HDR metadata passthrough, tone mapping, GPU surfaces, cropping, rotation and compositing are outside this API.

## Color and sampling

Select `Filter::Bicubic` for the four-tap Catmull-Rom kernel (a = −0.5) on each axis. It uses the same centers and edge extension as bilinear and can overshoot before final clipping. For BT.2020 non-constant luminance use matrix 9 with the appropriate primaries and transfer tags. The matrix uses Kr = 0.2627 and Kb = 0.0593 per [H.273 table 4](https://www.itu.int/rec/T-REC-H.273-202407-I/en).

- RGB is nonlinear full range, matrix 0. RGB to YUV needs explicit output tags. YUV to RGB needs explicit input tags. Use H.273 matrix 1 for BT.709 or 5/6 for BT.601. Assign missing information when preparing the plan. Conflicting known frame tags return `Changed`. Layout changes and YUV resizing preserve input tags, even when absent. Changing the YUV matrix or range, known primaries or transfer is unsupported. No gamut, transfer or HDR tone mapping takes place.
- Bilinear interpolation maps output center `d` to `(d + 0.5) * source / destination - 0.5`. Repeat the nearest sample at borders. Chroma centers sit halfway between each pair of luma samples on both axes. Map in luma units, then divide the distance from the origin edge by two for a subsampled axis. Round 4:2:0 plane dimensions up. RGB to YUV first samples RGB at the output resolution, then averages continuous chroma over each 2×2 cell, repeating odd edges. YUV to RGB samples each source plane directly at the target centers. Filtering uses f32 without intermediate quantization. Round final codes to nearest, ties up, and saturate to the byte range.
- Input and output alpha are straight. Sources without alpha produce 255. A same-size RGB copy or swap preserves all bytes, including hidden colors. RGB resizing filters premultiplied colors and alpha together and divides by alpha, returning transparent black when rounded alpha is zero. Converting to YUV requires `Alpha::Discard`, which ignores alpha and does no compositing. Supplying premultiplied input is unsupported.
- See [the scale benchmark](../wmedia_bench/README.md#cpu-pixel-conversion) for resource checks, portable comparisons and the generated patterns. Retain the DSP crate's [libvpx notice](../wmedia_dsp/LICENSE-libvpx) when redistributing it.
