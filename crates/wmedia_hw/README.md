# wmedia_hw

Opt-in platform codec adapters. No global backend selection policy.

Available now, on 64-bit Windows: H.264 encoding with NVENC, decoding of H.264, H.265 (HEVC), VP9 and AV1 through Direct3D 12 and Direct3D 11, and the H.264 and AAC codecs that come with Windows through Media Foundation. On other targets the crate is empty. VideoToolbox and WebCodecs are planned.

Each codec has a feature and none is on by default: `h264_nvenc`, `h264_dxva`, `h265_dxva`, `vp9_dxva`, `av1_dxva`, `h264_mf_enc`, `h264_mf_dec`, `aac_mf_enc` and `aac_mf_dec`. Without any of them the crate has only the devices and textures of Direct3D. `dxva::Gpu`, `dxva::Format` and `mf::CodecKind` list only the enabled codecs.

## Direct3D

`d3d` holds what all codecs on Windows share: the list of adapters, devices of both Direct3D versions and textures with their fence. The application opens a codec with its own device or with a new one from `Device::on_adapter`.

## Decoding

`dxva` decodes on the GPU of any vendor through the video interfaces of Windows. `H264Decoder` takes the same packets as the [software decoder](../wmedia_h264_dec/README.md) and follows the same rules for starting, losses, output order and waiting, because both share [their code](../wmedia_h264/README.md) for all of it. `H265Decoder`, `Vp9Decoder` and `Av1Decoder` are used in the same way with the same settings. Their syntax is in [`wmedia_h265`](../wmedia_h265/README.md), [`wmedia_vp9`](../wmedia_vp9/README.md) and [`wmedia_av1`](../wmedia_av1/README.md).

```rust,no_run
# #[cfg(all(windows, target_pointer_width = "64"))]
# mod example {
use std::time::Duration;
use wmedia_core::{Decoder, Output, Packet, Session, Video};
use wmedia_hw::d3d::Device;
use wmedia_hw::dxva::{DecoderConfig, Error, H264Decoder};

/// The device is the one that draws the frames.
fn open(device: Device) -> Result<H264Decoder, Error> {
    let mut config = DecoderConfig::default();
    config.frames = 3; // On screen, next, and one to spare.
    H264Decoder::new(device, config)
}

fn show(decoder: &mut H264Decoder, packet: Packet<Video>) -> Result<(), Error> {
    decoder.send(packet).expect("all earlier frames were received");
    loop {
        match decoder.receive()? {
            Output::Ready(frame) => println!("{:?} {:?}", frame.pts, frame.texture()),
            Output::Pending => _ = decoder.wait(Duration::from_secs(1)),
            Output::NeedInput | Output::End => return Ok(()),
        }
    }
}
# }
# fn main() {}
```

- **Choice.** `probe` lists what each adapter decodes through each interface, with separate entries for each format and for 8 and 10 bits. `check` tells whether a device decodes a stream whose parameter sets are known. For VP9 it always returns `Error::MissingParameterSet`, because only the pictures tell their format. The application picks the device. An unsupported stream is an error, and nothing switches to another interface or to software. Use Direct3D 12 if the application draws with it, because frames cannot move between the interfaces without a copy.
- **Frames** are textures in GPU memory, NV12 with 8 bits and P010 with 10. The texture can be larger than the picture, so draw only `size` from `crop` on. With Direct3D 11 those of H.264 and H.265 are elements of an array.
- **Holding frames.** The texture is used again once the last clone of a frame is dropped. Keep one until the GPU has finished drawing it. `DecoderConfig::frames` says how many the application can hold, up to 64. Beyond that `send` returns `Full`. Textures are allocated when they are needed, except for H.264 and H.265 with Direct3D 11, where all are allocated at the start.
- **Errors.** `Frame::damaged` is set when slices or pictures are lost, and on what is predicted from them. Wrong data inside of a slice is found only with `DecoderConfig::detect_errors`, for example to hide broken frames or to ask the sender for a new IDR picture. It is off by default, because the question to the GPU takes about 7% of the speed. Only Direct3D 12 answers it. With Direct3D 11 the decoder then does not open. `Capabilities::error_reports` tells in advance.
- **HDR.** Nothing is converted. `Frame::color` has the color tags of the stream, and the application or a later step maps HDR to the screen.
- **Encoding.** NVENC takes a frame as it is, without a copy, and keeps it as long as necessary.
- **Host memory.** `d3d::Download` copies a frame and blocks until the GPU is done. Nothing else copies.

### H.264

It decodes progressive H.264 with 8 bits and 4:2:0 chroma, like the software decoder, with these differences:

| | |
|---|---|
| Size | 48 to 4096 pixels wide and at most 4096 high |
| Redundant pictures | Refused. The software decoder skips them |
| Wrong data inside a slice | The software decoder always finds it. Direct3D 12 does on request and Direct3D 11 never. NVIDIA's driver answers the status query of DXVA there, but calls every picture intact |
| Direct3D 12 decoders that need separate textures for references | Refused with `Error::NeedsCopy` |
| Direct3D 11 pictures with more data than the driver has room for | `Error::PictureTooLarge`. For 1920×1080 the room is 3.1 MB |

The first two rows protect the application. NVIDIA's driver accepts such streams and then loses the whole Direct3D 12 device, together with everything that the application has on it.

All 101 supported ITU-T streams match in every sample through both interfaces, and the other 103 are refused. Damaged copies of all streams leave the device alive. The [notes](../wmedia_bench/research/video/dec/h264.md#on-a-gpu) compare the speed with FFmpeg.

### H.265

It decodes the profiles Main and Main 10: progressive, 4:2:0 chroma, 8 or 10 bits. There is no decoder in software.

| | |
|---|---|
| Size | 144 to 8192 pixels in both directions. Like H.264, NVIDIA's driver claims more for Direct3D 12 and then loses the device |
| 4:2:2, 4:4:4, more than 10 bits, different bit depths for luma and chroma | Refused with `Error::Unsupported` |
| Field-coded video | Refused with `Error::Unsupported` |
| Scalable and multiview streams | Only the base layer is decoded |
| Wrong data inside a slice | As for H.264 found on request with Direct3D 12 and never with Direct3D 11 |

NVIDIA's driver keeps the status of a damaged H.265 picture in memory that later pictures use again, and would then report these too. The decoder replaces that memory after each damaged picture. It cannot clear what the driver itself hands out again. In our tests every wrong picture was marked, and in a few cases one to three right ones as well.

Of the 147 official streams 140 match in every sample through both interfaces. Six have a size outside of the limits, and one has luma with 10 and chroma with 9 bits. These are refused. Damaged copies of all streams leave the device alive. The [notes](../wmedia_bench/research/video/dec/h265.md) compare the speed with FFmpeg.

### VP9

It decodes the profiles 0 and 2 with 4:2:0 chroma and 8 or 10 bits. The [software decoder](../wmedia_vpx_dec/README.md) also takes smaller pictures.

| | |
|---|---|
| Size | 128 to 8192 pixels in both directions. A stream that leaves this range in the middle fails there |
| Other chroma formats, 12 bits | Refused with `Error::Unsupported` |
| Change of the size | With any picture. Nothing has to be opened again |
| Wrong data inside a picture | VP9 has no invalid codes, so mostly nobody can find it. Direct3D 12 passes on what the driver reports |

NVIDIA's driver keeps the probabilities that pictures pass on in the decoder. So the decoder is made for 4096×4096 pixels at once and is only replaced by one for 8192×8192 if a side is longer. If that happens in the middle and the picture continues the old probabilities, it is marked as damaged. The larger decoder needs about 10 MiB more GPU memory than one that fits 1080p, and that for 8192×8192 about 42 MiB more.

Of the 314 test streams of libvpx 233 match in every sample through both interfaces. The other 81 are refused: 71 for their size, nine for their chroma format and one for 12 bits. Two streams with 10 bits, which we encoded with libvpx, match as well.

### AV1

It decodes the profile Main: 4:2:0 chroma or none, 8 or 10 bits. There is no decoder in software.

| | |
|---|---|
| Size | 128 to 8192 pixels in both directions, for the pictures and for the largest size that the stream announces |
| Other profiles | Refused with `Error::Unsupported` |
| Film grain | Always added by the GPU, as the specification says. Direct3D 12 then needs a second texture for each frame |
| Video without chroma | The frames have neutral chroma |
| Wrong data inside a picture | As for VP9 |

Of the 242 test streams of libaom 206 match in every sample through both interfaces, including those with film grain. The other 36 are smaller than 128 pixels and are refused. Damaged copies of all VP9 and AV1 streams leave the device alive. The notes on [VP9](../wmedia_bench/research/video/dec/vp9.md) and [AV1](../wmedia_bench/research/video/dec/av1.md) tell what the driver does not.

Only an RTX 3060 with driver 610.88 has been tried for all formats. AMD and Intel GPUs have not.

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

`request_idr` and `set_bitrate` mean the same as in the software encoder: they take effect at the next accepted picture, and a bitrate above the configured maximum is an error. Pictures that wait for B pictures or the lookahead come out before a requested IDR and do not depend on it. With lookahead its packet came up to `lookahead + anchor_distance + 1` pictures later in our tests. `reconfigure` changes several settings, the picture size or the frame rate at once. `PictureOptions` holds everything that applies to a single picture.

### Threads

An `Encoder` can move to another thread at any time, also with pictures in flight, and end there. So can `Nvenc`, the settings, pictures and the decoders. Only one thread can use an encoder at a time: it is `Send`, and sharing it between threads is not supported.

With Direct3D 11 the driver may use the application's device while it reads a packet. `Nvenc::open` therefore switches the multithread protection of the device on. NVIDIA warns that calling DXGI functions such as `AcquireNextFrame` for desktop capture on one thread and reading packets on another can still be slow or undefined, and recommends three settings against it, which this encoder uses. In a short test at 1280×720 on one device, encoding was three to four times slower while `AcquireNextFrame` waited with a timeout of 16 ms. With a timeout of 0, or a device of its own for the capture, it was as fast as without capture.

Several encoders can run on threads of their own, also with one Direct3D 12 device. Everything that opens an adapter with Direct3D 12 in one process gets the same device. On an RTX 3060 with driver 610.88 the process crashed inside the driver, or the device was lost, when two sessions called `nvEncRegisterResource` on that device at the same time. NVIDIA's header names no such limit. The encoder therefore registers Direct3D 12 textures and output buffers one after another in the whole process. A texture is registered when the encoder first sees it, and again if it has forgotten it among many others. Pictures in textures that it knows do not wait for the lock. Direct3D 11 did not show the problem. The lock does not cover other code: an application that also registers Direct3D 12 resources through `nvenc::functions` or another library must keep those calls apart from these encoders.

### No fallback

Nothing here switches to another encoder or changes a setting. These are separate values of `Error`: no driver, driver too old, no encoder on the GPU, a setting that needs a newer interface version, a setting the GPU lacks, a contradiction between settings, no free session, and a failure while encoding. The application decides what to do.

The driver has the last word. Some limits have no capability to ask for, and the driver then refuses the encoder with its own message. An RTX 3060 refuses slices limited by bytes in this way, and accepts P pictures that are not references without producing any.

### Interface versions

One build supports three versions. `Nvenc::open` takes the newest one the driver has, and `Nvenc::open_with` a chosen one.

While a session opens, the driver accepts only one version in the whole process. This crate therefore opens sessions one at a time, also those inside the hardware encoder of Media Foundation. It cannot do that for other libraries in the process that use NVENC.

| Version | First Windows driver | Adds for H.264 |
|---|---|---|
| 12.2 | 551.76 | |
| 13.0 | 570.0 | Temporal filter, 10-bit and 4:2:2 coding on GPUs that have them |
| 13.1 | 610.0 | Hierarchical B references, QP limits before the QP map, reference distance |

A setting that is newer than the open version returns `Error::NeedsNewerApi` with the driver it needs. Whether the GPU has a feature is a separate check.

### Input

- Host memory in all formats the GPU lists, as `wmedia_core` frames. `AnyFrame::from_planes` wraps existing memory.
- `plane_order` of `H264Config` says how yuv420p frames reach the driver, as Y, V, U (`Yv12`, the default) or Y, U, V (`Iyuv`). The frames and the coded colors are the same, and both copy the same amount of memory. Choose `Iyuv` only without lookahead: on an RTX 3060 with driver 610.88 the combination lost the Direct3D device with `0x887A0006`, mostly at small sizes. NVIDIA's documentation names no such limit, and no other GPU has been tried. `Yv12` and the other formats did not show it.
- Direct3D 11 and Direct3D 12 textures without a copy, in the formats of the next table. For Direct3D 12 the caller passes the fence and the value that signal the end of its drawing.
- [Decoded frames](#decoding) of the same device without a copy.

The driver takes fewer formats as textures than from host memory, and fewer with Direct3D 12:

| Input format | Texture format | Direct3D 11 | Direct3D 12 |
|---|---|---|---|
| `Nv12` | `NV12` | Yes | Yes |
| `P010` | `P010` | Not tried | Not tried |
| `Ayuv` | `AYUV` | Yes | Yes |
| `Bgra` | `B8G8R8A8_UNORM` | Yes | Yes |
| `Rgba` | `R8G8B8A8_UNORM`, `R8G8B8A8_UNORM_SRGB` | Yes | No |
| `Rgb10A2` | `R10G10B10A2_UNORM` | Yes, coded with 8 bits | No |

`Capabilities::textures` returns this list for one version of Direct3D, limited to what the GPU lists, so an application can choose the format before it creates textures. Draw RGB into `B8G8R8A8_UNORM`, which works with both. Copying an RGBA texture into a BGRA one does not swap red and blue. `P010` is only listed if the GPU codes 10-bit H.264.

Creating a Direct3D 12 encoder for any other format returns `Error::TextureFormat`. `send` returns a texture with another format as `SubmitError::Unsupported`, also typeless ones and `B8G8R8A8_UNORM_SRGB`, which the driver refuses with both versions. The table comes from tests on an RTX 3060 with driver 610.88, because the driver has no query for textures. It lists RGBA for Direct3D 12 as well, creates an encoder for it and then refuses to register the texture. The library does not try formats out at run time: in one of our tests the driver refused a `P010` texture and the whole Direct3D 12 device was lost, which the application shares.

The encoder reads a texture in place. `Encoder::uses` tells when it can be written again. Decoded frames need no such care.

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
| Deprecated and reserved fields | They have no effect |

### Tests

The structure layouts are compared with those that MSVC computes from NVIDIA's header. The structures of DXVA are compared in the same way. The tests on the GPU need an NVIDIA GPU and FFmpeg:

```sh
cargo test -p wmedia_hw --all-features --release --lib -- --ignored --test-threads 2
```

The tests of the encoder have run on an RTX 3060 with driver 610.88, forcing each of the three interface versions. No older driver and no other GPU has been tried. That GPU has no 10-bit or 4:2:2 H.264, no monochrome coding, no hierarchical B references and no block statistics, so these settings are only checked for a correct refusal, or not at all.

The benchmark [compares speed and delay](../wmedia_bench/README.md#follow-the-encoders) with FFmpeg.

## Media Foundation

`mf` uses the codecs that are installed in Windows, so a program needs no H.264 or AAC implementation of its own. This does not settle whether it needs a patent license. Make [your own assessment](../../README.md#license-and-intellectual-property).

| Feature | Type | Codec |
|---|---|---|
| `h264_mf_dec` | `mf::H264Decoder` | Decoder of Windows on the processor |
| `h264_mf_enc` | `mf::H264Encoder` | Encoder of Windows on the processor, and those of the GPU vendors |
| `aac_mf_dec` | `mf::AacDecoder` | AAC-LC and HE-AAC |
| `aac_mf_enc` | `mf::AacEncoder` | AAC-LC |

They implement the same traits as the software codecs of wmedia and take and return the same packets, frames and blocks in host memory.

```rust,no_run
# #[cfg(all(windows, target_pointer_width = "64"))]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use wmedia_core::{TimeBase, Video};
use wmedia_hw::mf::{CodecKind, H264Config, H264Encoder, RateControl, probe};

let codecs = probe()?;
for codec in &codecs {
    println!("{:?} {} {}", codec.kind, codec.name, if codec.hardware { "GPU" } else { "CPU" });
}
// The application or its user chooses.
let codec = codecs.iter().find(|c| c.kind == CodecKind::H264Encoder && c.hardware).ok_or("none")?;
let mut config = H264Config::new(RateControl::Cbr { bitrate: 6_000_000, vbv_size: None });
config.keyframe_interval = 120;
let size = Video::new(1920, 1080).unwrap();
let time_base = TimeBase::new(1, 60).unwrap();
let encoder = H264Encoder::new(codec, config, size, time_base, time_base)?;
# Ok(())
# }
# #[cfg(not(all(windows, target_pointer_width = "64")))]
# fn main() {}
```

- **Choice.** `probe` lists the installed codecs and tells which run on a GPU. Every codec opens only with an entry of this list. Nothing switches to another codec, neither here nor between these and the software codecs of wmedia.
- **Windows N.** These editions have no Media Foundation without the optional Media Feature Pack. The libraries are loaded at run time, so a program starts there too, and `probe` returns `Error::Missing`.
- **Waiting.** The encoders of the GPU vendors work in the background and wake the waker. The other codecs do their work inside `send` and `receive`.
- **Only host memory.** Textures as input of a hardware encoder are not supported. Use [`nvenc`](#nvenc) or [`dxva`](#decoding) to keep pictures on the GPU.

### H.264 decoder

It decodes progressive 8-bit video with 4:2:0 chroma from 48×48 to 4096×2304 pixels, starts at the same pictures as the software decoder and refuses other streams by name. All 101 supported ITU-T streams match in every sample and in the order of their pictures.

- `H264DecoderConfig::low_latency` is on by default and returns each frame as soon as the display order allows. Without it Windows kept about 40 frames in our tests and was about three times as fast.
- Windows hides lost pictures without telling. The decoder follows `frame_num` and marks the frames after a loss as damaged. Wrong data inside a slice is only marked if Windows reports it.
- After a jump to a picture that is not an IDR picture, frames that lie before it in display order are missing. The software decoder returns them as damaged.

### H.264 encoder

`H264Config` has the profile, rate control, keyframe interval, up to two B pictures, low latency, effort and color tags. A setting that the chosen encoder does not have is an error. Only the software encoder of Windows and the one of an RTX 3060 have been tried.

- **Changing the bitrate.** `set_bitrate` works only with `RateControl::Cbr`. With both other bitrate modes both encoders accepted a new value and ignored it, so the library returns an error.
- **Quality** has a scale of its own in each encoder. Compare them by their results.
- **Low latency** is on by default. Otherwise the software encoder keeps 17 to 19 pictures. With low latency it cuts each picture into several slices.
- **B pictures** need the software encoder here. NVIDIA's has no such setting and refuses them.
- **Color tags.** The encoders write none, so the library adds them to the parameter sets of the stream.
- **Size.** Both dimensions must be even. NVIDIA's encoder refuses very small pictures and more than 4096 pixels in width.

### AAC

- The **decoder** takes mono to 5.1. It refuses channel layouts from a program config element, which some files with uncommon layouts use, and more than six channels. It returns a block one packet late, so call `finish` at the end.
- HE-AAC in mono can come out with two equal channels. `PcmBlock::media` tells the layout of each block.
- It hides most damaged packets without telling. Only an empty packet and a failure of Windows return `Error::Damaged`.
- The sound matches ours within the limits of the standard on the supported ISO streams, except for six HE-AAC streams with 32 to 42 dB of SNR.
- The **encoder** takes mono and stereo at 44.1 or 48 kHz with 96, 128, 160 or 192 kbit/s. For 5.1 the rates are 576, 768, 960 and 1152 kbit/s. Any other rate is an error. `PRIMING` is the number of samples before the input, as with our encoder.

To play files with the decoder of Windows, pass it to [`FileDecoder::with_decoder`](../wmedia_audio_file/README.md#other-decoders).

The benchmark compares the codecs with FFmpeg. See the notes on [H.264](../wmedia_bench/research/video/enc/windows/media_foundation.md) and [AAC](../wmedia_bench/research/audio/dec/aac.md#the-decoder-of-windows).

The tests need the codecs of Windows:

```sh
cargo test -p wmedia_hw --all-features --release --lib -- --ignored mf:: --test-threads 2
```

## Notices

`nvenc::sys` is generated from `nvEncodeAPI.h` in [nv-codec-headers](https://github.com/FFmpeg/nv-codec-headers) under the MIT license by [nvenc_bindings.py](tools/nvenc_bindings.py). Keep [LICENSE-nv-codec-headers](LICENSE-nv-codec-headers) with source and binary distributions.
