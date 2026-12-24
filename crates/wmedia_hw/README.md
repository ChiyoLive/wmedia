# wmedia_hw

Opt-in platform codec adapters. No global backend selection policy.

Available now: H.264 encoding with NVENC on 64-bit Windows. On other targets the crate is empty. D3D11 decoding, VideoToolbox and WebCodecs are planned.

## Direct3D

`d3d` holds what all codecs on Windows share: the list of adapters, devices of both Direct3D versions and textures with their fence. The application opens a codec with its own device or with a new one from `Device::on_adapter`.

## NVENC

`nvenc` calls the interface of the NVIDIA driver directly. It needs no SDK at build time and no extra DLL.

```rust,no_run
# #[cfg(all(windows, target_pointer_width = "64"))]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use wmedia_core::{Encoder, FramePool, Nv12, Output, PixelFormat, Session, TimeBase, Timestamp, Video};
use wmedia_hw::d3d::{Device, Interface};
use wmedia_hw::nvenc::{Nvenc, Preset, RateMode, Tuning, probe};

let gpus = probe()?;
let nvenc = Nvenc::open(Device::on_adapter(gpus[0].adapter.luid, Interface::D3d11)?)?;
let mut config = nvenc.preset(Preset::P4, Tuning::LowLatency, PixelFormat::Nv12)?;
config.rate.mode = RateMode::Constant;
config.rate.bitrate = 6_000_000;
let size = Video { width: 1920.try_into()?, height: 1080.try_into()? };
let time_base = TimeBase::new(1, 60).unwrap();
let mut encoder = nvenc.encoder(config, size, time_base, time_base)?;
let mut pool = FramePool::<Nv12>::new(size, 1).unwrap();
for n in 0..60 {
    let mut frame = pool.try_acquire().unwrap().freeze();
    frame.pts = Some(Timestamp { ticks: n, time_base });
    encoder.send(frame.into()).map_err(|e| format!("{e:?}"))?;
    // Pending means that the GPU is busy. A waker can replace the wait.
    loop {
        match encoder.receive()? {
            Output::Ready(packet) => println!("{} bytes", packet.data.len()),
            Output::Pending => _ = encoder.wait(std::time::Duration::from_secs(1)),
            Output::NeedInput | Output::End => break,
        }
    }
}
encoder.finish()?;
# Ok(())
# }
# #[cfg(not(all(windows, target_pointer_width = "64")))]
# fn main() {}
```

### Control while encoding

`request_idr` and `set_bitrate` mean the same as in the software encoder: they take effect at the next accepted picture, and a bitrate above the configured maximum is an error. `reconfigure` changes several settings, the picture size or the frame rate at once. `PictureOptions` holds everything that applies to a single picture.

### No fallback

Nothing here switches to another encoder or changes a setting. These are separate values of `Error`: no driver, driver too old, no encoder on the GPU, a setting that needs a newer interface version, a setting the GPU lacks, a contradiction between settings, no free session, and a failure while encoding. The application decides what to do.

The driver has the last word. Some limits have no capability to ask for, and the driver then refuses the encoder with its own message. An RTX 3060 refuses slices limited by bytes in this way, and accepts P pictures that are not references without producing any.

### Interface versions

One build supports three versions. `Nvenc::open` takes the newest one the driver has, and `Nvenc::open_with` a chosen one.

| Version | First Windows driver | Adds for H.264 |
|---|---|---|
| 12.2 | 551.76 | |
| 13.0 | 570.0 | Temporal filter, 10-bit and 4:2:2 coding on GPUs that have them |
| 13.1 | 610.0 | Hierarchical B references, QP limits before the QP map, reference distance |

A setting that is newer than the open version returns `Error::NeedsNewerApi` with the driver it needs. Whether the GPU has a feature is a separate check.

### Input

- Host memory in all formats the GPU lists, as `wmedia_core` frames. `AnyFrame::from_planes` wraps existing memory.
- Direct3D 11 textures without a copy.
- Direct3D 12 textures without a copy. The caller passes the fence and the value that signal the end of its drawing.

The encoder reads a texture in place. `Encoder::uses` tells when it can be written again.

For RGB input the GPU converts to YUV as `config.vui.color` says, in matrix and range. Without color tags it uses BT.601 with limited range, also for HD. Set the tags for RGB input. 10-bit RGB cannot be coded as 4:4:4 on an RTX 3060.

### Settings outside the safe interface

`H264Config` and `PictureOptions` cover the H.264 settings of the interface except for these. The declarations in `nvenc::sys` are complete, and `nvenc::functions` returns the driver's function table, so an application can still use them with its own `unsafe` code.

| Not covered | Reason |
|---|---|
| HEVC, AV1, alpha layers, split encoding | The first version codes H.264 only, and split encoding does not exist for it |
| Field and MBAFF coding | wmedia is progressive only |
| Stereo MVC | The muxers and decoders here do not handle it |
| Separate color planes | Hardly any decoder supports it |
| Output by slice, slice offsets | A packet is a whole access unit. `wmedia_h264::nal::split_annex_b` finds the slices |
| Output in video memory, reconstructed pictures | Packets are host memory |
| Motion estimation without encoding | Not an encoder |
| Saved encoder states, repeated encoding of a picture, external lookahead | They need another call sequence than one picture in, one packet out |
| YV12 input | The same as yuv420p with two planes exchanged |
| Deprecated and reserved fields | They have no effect |

### Tests

The structure layouts are compared with those that MSVC computes from NVIDIA's header. The tests on the GPU need an NVIDIA GPU and FFmpeg:

```sh
cargo test -p wmedia_hw --release --lib -- --ignored --test-threads 2
```

They have run on an RTX 3060 with driver 610.88, forcing each of the three interface versions. No older driver and no other GPU has been tried. That GPU has no 10-bit or 4:2:2 H.264, no monochrome coding, no hierarchical B references and no block statistics, so these settings are only checked for a correct refusal, or not at all.

## Notices

`nvenc::sys` is generated from `nvEncodeAPI.h` in [nv-codec-headers](https://github.com/FFmpeg/nv-codec-headers) under the MIT license by [nvenc_bindings.py](tools/nvenc_bindings.py). Keep [LICENSE-nv-codec-headers](LICENSE-nv-codec-headers) with source and binary distributions.
